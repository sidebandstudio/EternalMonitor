//! One connection to the sound server, through the libpulse that pactl itself
//! uses, opened at run time so that the build needs nothing more.
//!
//! What changes the server goes through such a connection, never through a
//! pactl process: a killed helper leaves no process behind that could still
//! load or switch something after its route was given back. A give-back asks
//! everything over one connection, which a restarted server drops, so a
//! module number read from one server is never sent to the next.
use super::{
    restore::{server_name, Server},
    AudioResult,
};
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// For each request, as long as `timeout 2s pactl` used to wait.
const ANSWER_WITHIN: Duration = Duration::from_secs(2);

const NOAUTOSPAWN: c_int = 1;
const CONTEXT_READY: c_int = 4;
const CONTEXT_FAILED: c_int = 5;
const CONTEXT_TERMINATED: c_int = 6;
const OPERATION_RUNNING: c_int = 0;
const INVALID_INDEX: u32 = u32::MAX;

/// The start of `pa_module_info`.
#[repr(C)]
struct ModuleInfo {
    index: u32,
    name: *const c_char,
    argument: *const c_char,
}

// Fields before the one read only hold its place.
#[allow(dead_code)]
#[repr(C)]
struct SampleSpec {
    format: c_int,
    rate: u32,
    channels: u8,
}

/// The start of `pa_server_info`.
#[allow(dead_code)]
#[repr(C)]
struct ServerInfo {
    user_name: *const c_char,
    host_name: *const c_char,
    server_version: *const c_char,
    server_name: *const c_char,
    sample_spec: SampleSpec,
    default_sink_name: *const c_char,
}

/// The start of `pa_sink_info`.
#[repr(C)]
struct SinkInfo {
    name: *const c_char,
}

type Raw = *mut c_void;
type ModuleCb = extern "C" fn(Raw, *const ModuleInfo, c_int, Raw);
type ServerCb = extern "C" fn(Raw, *const ServerInfo, Raw);
type SinkCb = extern "C" fn(Raw, *const SinkInfo, c_int, Raw);
type SuccessCb = extern "C" fn(Raw, c_int, Raw);
type IndexCb = extern "C" fn(Raw, u32, Raw);

/// The functions of libpulse this uses, as `pulse/*.h` declares them.
struct Lib {
    mainloop_new: unsafe extern "C" fn() -> Raw,
    mainloop_get_api: unsafe extern "C" fn(Raw) -> Raw,
    mainloop_iterate: unsafe extern "C" fn(Raw, c_int, *mut c_int) -> c_int,
    mainloop_free: unsafe extern "C" fn(Raw),
    context_new: unsafe extern "C" fn(Raw, *const c_char) -> Raw,
    context_connect: unsafe extern "C" fn(Raw, *const c_char, c_int, *const c_void) -> c_int,
    context_get_state: unsafe extern "C" fn(Raw) -> c_int,
    context_get_server: unsafe extern "C" fn(Raw) -> *const c_char,
    context_disconnect: unsafe extern "C" fn(Raw),
    context_unref: unsafe extern "C" fn(Raw),
    get_server_info: unsafe extern "C" fn(Raw, ServerCb, Raw) -> Raw,
    get_module_info_list: unsafe extern "C" fn(Raw, ModuleCb, Raw) -> Raw,
    get_sink_info_list: unsafe extern "C" fn(Raw, SinkCb, Raw) -> Raw,
    load_module: unsafe extern "C" fn(Raw, *const c_char, *const c_char, IndexCb, Raw) -> Raw,
    unload_module: unsafe extern "C" fn(Raw, u32, SuccessCb, Raw) -> Raw,
    set_default_sink: unsafe extern "C" fn(Raw, *const c_char, SuccessCb, Raw) -> Raw,
    operation_get_state: unsafe extern "C" fn(Raw) -> c_int,
    operation_cancel: unsafe extern "C" fn(Raw),
    operation_unref: unsafe extern "C" fn(Raw),
}

/// # Safety
/// `T` must be the type of the function `name` names.
unsafe fn symbol<T>(library: Raw, name: &CStr) -> Option<T> {
    // SAFETY: a handle dlopen gave, and a NUL-terminated name.
    let found = unsafe { libc::dlsym(library, name.as_ptr()) };
    // SAFETY: a function pointer is pointer sized, and the caller names its
    // type.
    (!found.is_null()).then(|| unsafe { std::mem::transmute_copy::<Raw, T>(&found) })
}

fn lib() -> Option<&'static Lib> {
    static LIB: OnceLock<Option<Lib>> = OnceLock::new();
    LIB.get_or_init(|| {
        // SAFETY: each symbol gets the type its header declares. The library
        // stays loaded for the rest of the process.
        unsafe {
            let library =
                libc::dlopen(c"libpulse.so.0".as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL);
            if library.is_null() {
                return None;
            }
            Some(Lib {
                mainloop_new: symbol(library, c"pa_mainloop_new")?,
                mainloop_get_api: symbol(library, c"pa_mainloop_get_api")?,
                mainloop_iterate: symbol(library, c"pa_mainloop_iterate")?,
                mainloop_free: symbol(library, c"pa_mainloop_free")?,
                context_new: symbol(library, c"pa_context_new")?,
                context_connect: symbol(library, c"pa_context_connect")?,
                context_get_state: symbol(library, c"pa_context_get_state")?,
                context_get_server: symbol(library, c"pa_context_get_server")?,
                context_disconnect: symbol(library, c"pa_context_disconnect")?,
                context_unref: symbol(library, c"pa_context_unref")?,
                get_server_info: symbol(library, c"pa_context_get_server_info")?,
                get_module_info_list: symbol(library, c"pa_context_get_module_info_list")?,
                get_sink_info_list: symbol(library, c"pa_context_get_sink_info_list")?,
                load_module: symbol(library, c"pa_context_load_module")?,
                unload_module: symbol(library, c"pa_context_unload_module")?,
                set_default_sink: symbol(library, c"pa_context_set_default_sink")?,
                operation_get_state: symbol(library, c"pa_operation_get_state")?,
                operation_cancel: symbol(library, c"pa_operation_cancel")?,
                operation_unref: symbol(library, c"pa_operation_unref")?,
            })
        }
    })
    .as_ref()
}

fn text(value: *const c_char) -> Option<String> {
    (!value.is_null()).then(|| {
        // SAFETY: libpulse gives NUL-terminated strings, valid in its callback.
        unsafe { CStr::from_ptr(value) }
            .to_string_lossy()
            .into_owned()
    })
}

/// What a list request has given so far.
#[derive(Default)]
struct List {
    items: Vec<String>,
    /// `Some(true)` once all came, `Some(false)` if the server refused.
    end: Option<bool>,
}

impl List {
    fn add(&mut self, eol: c_int, item: impl FnOnce() -> Option<String>) {
        if eol != 0 {
            self.end = Some(eol > 0);
        } else if let Some(item) = item() {
            self.items.push(item);
        }
    }

    fn all(self) -> AudioResult<Vec<String>> {
        match self.end {
            Some(true) => Ok(self.items),
            _ => Err("The audio server did not list everything".into()),
        }
    }
}

// The callbacks below run only inside `Pulse::operate`, which waits for the
// request whose `data` they fill and cancels it before giving up.

extern "C" fn on_module(_: Raw, info: *const ModuleInfo, eol: c_int, data: Raw) {
    // SAFETY: see above; `info` is valid during the call.
    let (list, info) = unsafe { (&mut *data.cast::<List>(), info.as_ref()) };
    list.add(eol, || {
        let info = info?;
        // As `pactl list short modules` prints it.
        Some(format!(
            "{}\t{}\t{}\t-",
            info.index,
            text(info.name).unwrap_or_default(),
            text(info.argument).unwrap_or_default()
        ))
    });
}

extern "C" fn on_sink(_: Raw, info: *const SinkInfo, eol: c_int, data: Raw) {
    // SAFETY: see above; `info` is valid during the call.
    let (list, info) = unsafe { (&mut *data.cast::<List>(), info.as_ref()) };
    list.add(eol, || text(info?.name));
}

extern "C" fn on_server(_: Raw, info: *const ServerInfo, data: Raw) {
    // SAFETY: see above; `info` is valid during the call.
    let (answer, info) = unsafe { (&mut *data.cast::<Option<Option<String>>>(), info.as_ref()) };
    *answer = info.map(|info| text(info.default_sink_name));
}

extern "C" fn on_success(_: Raw, success: c_int, data: Raw) {
    // SAFETY: see above.
    unsafe { *data.cast::<Option<bool>>() = Some(success != 0) };
}

extern "C" fn on_index(_: Raw, index: u32, data: Raw) {
    // SAFETY: see above.
    unsafe { *data.cast::<Option<u32>>() = Some(index) };
}

pub(super) struct Pulse {
    lib: &'static Lib,
    mainloop: Raw,
    context: Raw,
}

impl Pulse {
    pub fn connect() -> AudioResult<Self> {
        let lib = lib().ok_or("libpulse.so.0, which pactl uses too, is missing")?;
        // SAFETY: libpulse's own constructors. `Drop` frees what they made,
        // the context before its main loop.
        unsafe {
            let mainloop = (lib.mainloop_new)();
            if mainloop.is_null() {
                return Err("Could not start talking to the audio server".into());
            }
            let context =
                (lib.context_new)((lib.mainloop_get_api)(mainloop), c"EternalMonitor".as_ptr());
            if context.is_null() {
                (lib.mainloop_free)(mainloop);
                return Err("Could not start talking to the audio server".into());
            }
            let pulse = Self {
                lib,
                mainloop,
                context,
            };
            // Whatever PULSE_SERVER and client.conf say, as for pactl. Never
            // start a server: a desktop without one plays nothing anyway.
            if (lib.context_connect)(context, std::ptr::null(), NOAUTOSPAWN, std::ptr::null()) < 0 {
                return Err("No audio server".into());
            }
            pulse.wait(Instant::now() + ANSWER_WITHIN, || {
                (lib.context_get_state)(context) == CONTEXT_READY
            })?;
            Ok(pulse)
        }
    }

    /// Runs the connection until `done`, the connection fails, or `until`.
    fn wait(&self, until: Instant, mut done: impl FnMut() -> bool) -> AudioResult<()> {
        loop {
            if done() {
                return Ok(());
            }
            // SAFETY: this connection's own context and main loop.
            let state = unsafe { (self.lib.context_get_state)(self.context) };
            if matches!(state, CONTEXT_FAILED | CONTEXT_TERMINATED) {
                return Err("Lost the audio server".into());
            }
            if Instant::now() >= until {
                return Err("The audio server did not answer".into());
            }
            // SAFETY: as above. Without blocking, so that `until` holds.
            let dispatched =
                unsafe { (self.lib.mainloop_iterate)(self.mainloop, 0, std::ptr::null_mut()) };
            if dispatched < 0 {
                return Err("Lost the audio server".into());
            }
            if dispatched == 0 {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
    }

    /// Waits for a request to be answered. Its callback is never called
    /// once this has returned.
    fn operate(&self, operation: Raw) -> AudioResult<()> {
        if operation.is_null() {
            return Err("The audio server refused the request".into());
        }
        let lib = self.lib;
        // SAFETY: a request of this connection, which this alone holds.
        let answered = self.wait(Instant::now() + ANSWER_WITHIN, || unsafe {
            (lib.operation_get_state)(operation) != OPERATION_RUNNING
        });
        // SAFETY: as above.
        unsafe {
            if answered.is_err() {
                (lib.operation_cancel)(operation);
            }
            (lib.operation_unref)(operation);
        }
        answered
    }

    fn list(&self, ask: impl FnOnce(Raw) -> Raw) -> AudioResult<Vec<String>> {
        let mut list = List::default();
        self.operate(ask((&raw mut list).cast()))?;
        list.all()
    }

    fn succeed(&self, what: &str, ask: impl FnOnce(Raw) -> Raw) -> AudioResult<()> {
        let mut success = None;
        self.operate(ask((&raw mut success).cast()))?;
        match success {
            Some(true) => Ok(()),
            _ => Err(format!("Audio server refused {what}").into()),
        }
    }

    /// The module's number, or `None` if the server refused it. An error
    /// means that no answer came, so the server may still load it later.
    pub fn load_module(&self, name: &str, argument: &str) -> AudioResult<Option<u32>> {
        let (name, argument) = (CString::new(name)?, CString::new(argument)?);
        let mut index = None;
        // SAFETY: this connection's context; `index` outlives the request.
        self.operate(unsafe {
            (self.lib.load_module)(
                self.context,
                name.as_ptr(),
                argument.as_ptr(),
                on_index,
                (&raw mut index).cast(),
            )
        })?;
        // A request cancelled as the connection failed is never answered.
        let index = index.ok_or("The audio server did not answer load-module")?;
        Ok((index != INVALID_INDEX).then_some(index))
    }
}

impl Drop for Pulse {
    fn drop(&mut self) {
        // SAFETY: what `connect` made, freed once.
        unsafe {
            (self.lib.context_disconnect)(self.context);
            (self.lib.context_unref)(self.context);
            (self.lib.mainloop_free)(self.mainloop);
        }
    }
}

impl Server for Pulse {
    fn name(&self) -> AudioResult<String> {
        // SAFETY: this connection's context; the string is copied at once.
        text(unsafe { (self.lib.context_get_server)(self.context) })
            .map(|name| server_name(&name))
            .ok_or_else(|| "The audio server has no name".into())
    }

    fn modules(&self) -> AudioResult<String> {
        // SAFETY: this connection's context; the list outlives the request.
        let modules = self.list(|data| unsafe {
            (self.lib.get_module_info_list)(self.context, on_module, data)
        })?;
        Ok(modules.join("\n"))
    }

    fn default_sink(&self) -> AudioResult<Option<String>> {
        let mut answer: Option<Option<String>> = None;
        // SAFETY: this connection's context; `answer` outlives the request.
        self.operate(unsafe {
            (self.lib.get_server_info)(self.context, on_server, (&raw mut answer).cast())
        })?;
        let sink = answer.ok_or("The audio server did not answer")?;
        Ok(sink.filter(|s| !s.is_empty() && !s.starts_with(['-', '@'])))
    }

    fn has_sink(&self, sink: &str) -> AudioResult<bool> {
        // SAFETY: this connection's context; the list outlives the request.
        let sinks = self
            .list(|data| unsafe { (self.lib.get_sink_info_list)(self.context, on_sink, data) })?;
        Ok(sinks.iter().any(|name| name == sink))
    }

    fn set_default(&self, sink: &str) -> AudioResult<()> {
        let sink = CString::new(sink)?;
        // SAFETY: this connection's context; the answer outlives the request.
        self.succeed("set-default-sink", |data| unsafe {
            (self.lib.set_default_sink)(self.context, sink.as_ptr(), on_success, data)
        })
    }

    fn unload(&self, module: u32) -> AudioResult<()> {
        // SAFETY: this connection's context; the answer outlives the request.
        self.succeed("unload-module", |data| unsafe {
            (self.lib.unload_module)(self.context, module, on_success, data)
        })
    }
}
