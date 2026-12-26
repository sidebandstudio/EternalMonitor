//! What Windows knows of the iPad on the cable, and how its interface is
//! opened. Reads the registry and changes nothing in it.

use std::ffi::c_void;
use std::io;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant, SystemTime};

use tracing::{info, warn};
use windows::core::{w, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_Get_DevNode_PropertyW, CM_Get_Device_IDW, CM_Get_Device_Interface_ListW,
    CM_Get_Device_Interface_List_SizeW, CM_Get_Device_Interface_PropertyW, CM_Get_Parent,
    CM_Locate_DevNodeW, CM_GET_DEVICE_INTERFACE_LIST_PRESENT, CM_LOCATE_DEVNODE_NORMAL, CR_SUCCESS,
};
use windows::Win32::Devices::Properties::{
    DEVPKEY_Device_InstanceId, DEVPKEY_Device_LastArrivalDate, DEVPKEY_Device_LocationPaths,
    DEVPROPTYPE,
};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_IO_PENDING, FILETIME, GENERIC_READ, GENERIC_WRITE, HANDLE,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_OVERLAPPED, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_LOCAL_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::System::Registry::{
    RegGetValueW, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RRF_RT_REG_MULTI_SZ,
};
use windows::Win32::System::RemoteDesktop::{
    WTSFreeMemory, WTSQuerySessionInformationW, WTSSessionInfo, WTSINFOW,
    WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION,
};
use windows::Win32::System::Threading::CreateEventW;
use windows::Win32::System::IO::{CancelIoEx, DeviceIoControl, GetOverlappedResult, OVERLAPPED};

use super::interface::{Codes, Driver, Interface};
use super::mux::Pipe;
use super::way::Plugged;
use super::{store, undocumented, Install, OpenPipe, Pc};
use crate::transport::apple_usb::{self, apple_mobile_product, IPAD_PRODUCT};

/// Apple's service is up this long after somebody has signed in, if Windows
/// starts it.
const SERVICE_STARTS: Duration = Duration::from_secs(30);

fn error(error: windows::core::Error) -> io::Error {
    // The Win32 code, so the log says "Access is denied. (os error 5)".
    let code = error.code().0 as u32;
    if code >> 16 == 0x8007 {
        io::Error::from_raw_os_error((code & 0xffff) as i32)
    } else {
        io::Error::other(error.to_string())
    }
}

fn split(list: &[u16]) -> Vec<String> {
    let parts = list.split(|&unit| unit == 0);
    parts
        .filter(|part| !part.is_empty())
        .map(String::from_utf16_lossy)
        .collect()
}

/// The paths of the interfaces apps are reached through, one for each
/// iPhone or iPad that shows it.
fn interfaces() -> Vec<String> {
    let flags = CM_GET_DEVICE_INTERFACE_LIST_PRESENT;
    let guid = &undocumented::INTERFACE;
    let mut size = 0;
    unsafe {
        let found = CM_Get_Device_Interface_List_SizeW(&mut size, guid, PCWSTR::null(), flags);
        if found != CR_SUCCESS || size <= 1 {
            return Vec::new();
        }
        // It may grow before the read.
        let mut list = vec![0; size as usize + 1024];
        let found = CM_Get_Device_Interface_ListW(guid, PCWSTR::null(), &mut list, flags);
        if found != CR_SUCCESS {
            return Vec::new();
        }
        split(&list)
    }
}

fn node(id: &str) -> Option<u32> {
    let (mut node, id) = (0, HSTRING::from(id));
    let found =
        unsafe { CM_Locate_DevNodeW(&mut node, PCWSTR(id.as_ptr()), CM_LOCATE_DEVNODE_NORMAL) };
    (found == CR_SUCCESS).then_some(node)
}

/// The iPad an interface belongs to, by its name in Windows.
fn owner(interface: &str) -> Option<String> {
    let path = HSTRING::from(interface);
    let (mut kind, mut text, mut size) = (DEVPROPTYPE::default(), [0u16; 256], 512);
    let mut parent = 0;
    unsafe {
        let asked = CM_Get_Device_Interface_PropertyW(
            &path,
            &DEVPKEY_Device_InstanceId,
            &mut kind,
            Some(text.as_mut_ptr().cast()),
            &mut size,
            0,
        );
        if asked != CR_SUCCESS {
            return None;
        }
        let part = node(split(&text).first()?)?;
        if CM_Get_Parent(&mut parent, part, 0) != CR_SUCCESS {
            return None;
        }
        let mut id = [0u16; 256];
        (CM_Get_Device_IDW(parent, &mut id, 0) == CR_SUCCESS)
            .then(|| split(&id).into_iter().next())
            .flatten()
    }
}

/// Since the iPad arrived.
fn arrived(id: &str) -> Option<Duration> {
    let (mut kind, mut time) = (DEVPROPTYPE::default(), FILETIME::default());
    let mut size = std::mem::size_of::<FILETIME>() as u32;
    let asked = unsafe {
        CM_Get_DevNode_PropertyW(
            node(id)?,
            &DEVPKEY_Device_LastArrivalDate,
            &mut kind,
            Some(std::ptr::from_mut(&mut time).cast()),
            &mut size,
            0,
        )
    };
    if asked != CR_SUCCESS {
        return None;
    }
    // In units of 100 ns since 1601.
    let ticks = u64::from(time.dwHighDateTime) << 32 | u64::from(time.dwLowDateTime);
    let since_1970 = ticks.checked_sub(116_444_736_000_000_000)?;
    let at = SystemTime::UNIX_EPOCH + Duration::from_nanos(since_1970.checked_mul(100)?);
    SystemTime::now().duration_since(at).ok()
}

/// The socket an iPad is in, as a way through the PC's hubs.
fn socket(id: &str) -> Option<String> {
    let (mut kind, mut text) = (DEVPROPTYPE::default(), [0u16; 1024]);
    let mut size = std::mem::size_of_val(&text) as u32;
    let asked = unsafe {
        CM_Get_DevNode_PropertyW(
            node(id)?,
            &DEVPKEY_Device_LocationPaths,
            &mut kind,
            Some(text.as_mut_ptr().cast()),
            &mut size,
            0,
        )
    };
    let path = (asked == CR_SUCCESS).then(|| split(&text).into_iter().next());
    path.flatten()
}

/// Whether Apple's driver looks after the iPad: on a new PC Windows gets it
/// from the internet first.
fn has_driver(id: &str) -> bool {
    let key = HSTRING::from(format!(r"SYSTEM\CurrentControlSet\Enum\{id}"));
    let mut value = [0u16; 512];
    let mut size = std::mem::size_of_val(&value) as u32;
    let read = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            &key,
            w!("LowerFilters"),
            RRF_RT_REG_MULTI_SZ,
            None,
            Some(value.as_mut_ptr().cast::<c_void>()),
            Some(&mut size),
        )
    };
    let is_it = |filter: &String| filter.eq_ignore_ascii_case(undocumented::FILTER);
    read.is_ok() && split(&value).iter().any(is_it)
}

/// Since the user signed in to Windows.
fn signed_in_for() -> Option<Duration> {
    let (mut info, mut size) = (PWSTR::null(), 0);
    unsafe {
        WTSQuerySessionInformationW(
            WTS_CURRENT_SERVER_HANDLE,
            WTS_CURRENT_SESSION,
            WTSSessionInfo,
            &mut info,
            &mut size,
        )
        .ok()?;
        let whole = size as usize >= std::mem::size_of::<WTSINFOW>();
        let times = whole.then(|| {
            let info = info.0.cast::<WTSINFOW>().read_unaligned();
            (info.LogonTime, info.CurrentTime)
        });
        WTSFreeMemory(info.0.cast());
        let (signed_in, now) = times.filter(|(signed_in, _)| *signed_in > 0)?;
        // In units of 100 ns.
        let ticks = u64::try_from(now.checked_sub(signed_in)?).ok()?;
        Some(Duration::from_nanos(ticks.checked_mul(100)?))
    }
}

/// Whether Windows starts Apple's service at every sign-in: Apple Devices has
/// been opened once, and its user left that on.
fn apple_starts_with_windows() -> bool {
    let key = HSTRING::from(undocumented::STARTS_WITH_WINDOWS);
    let (mut state, mut size) = (0u32, 4);
    let read = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &key,
            w!("State"),
            RRF_RT_REG_DWORD,
            None,
            Some(std::ptr::from_mut(&mut state).cast()),
            Some(&mut size),
        )
    };
    // On, by the user or by whoever looks after this PC.
    read.is_ok() && [2, 4].contains(&state)
}

/// The event Apple's driver looks for. Windows removes it with its last
/// holder.
struct ReadyEvent(HANDLE);
// A handle belongs to the process, not to a thread.
unsafe impl Send for ReadyEvent {}

impl ReadyEvent {
    fn hold() -> io::Result<Self> {
        let event = unsafe { CreateEventW(None, true, false, undocumented::READY_EVENT) };
        event.map(Self).map_err(error)
    }
}

impl Drop for ReadyEvent {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

#[derive(Default)]
pub struct ThisPc {
    event: Option<ReadyEvent>,
    /// Keeps asking for Apple's service until it is dropped.
    service: Option<mpsc::Sender<()>>,
    /// Until when Apple's service may come up by itself, once looked up.
    comes_until: Option<Option<Instant>>,
}

impl Pc for ThisPc {
    fn plugged(&mut self) -> Vec<Plugged> {
        let ids: Vec<(u16, String)> = apple_usb::present_usb_ids()
            .into_iter()
            .filter_map(|id| Some((apple_mobile_product(&id)?, id)))
            .collect();
        if ids.is_empty() {
            return Vec::new();
        }
        let mut ports: Vec<(String, String)> = (interfaces().into_iter())
            .filter_map(|path| Some((owner(&path)?, path)))
            .collect();
        ids.iter()
            .map(|(product, id)| {
                let port = ports.iter().position(|(of, _)| of.eq_ignore_ascii_case(id));
                Plugged {
                    key: super::key(id.rsplit('\\').next().unwrap_or_default()),
                    iphone: *product != IPAD_PRODUCT,
                    driver: has_driver(id),
                    port: port.map(|at| ports.swap_remove(at).1),
                    arrived: arrived(id),
                    socket: socket(id),
                    ..Plugged::default()
                }
            })
            .collect()
    }

    fn hold(&mut self) -> io::Result<()> {
        self.event = Some(ReadyEvent::hold()?);
        Ok(())
    }

    fn let_go(&mut self) {
        self.event = None;
    }

    fn open(&self) -> OpenPipe {
        Arc::new(|path| Ok(Arc::new(open(path)?) as Arc<dyn Pipe>))
    }

    fn start_service(&mut self) {
        // Starting it takes a while, and it may end when nobody asks for it
        // any more.
        let (hold, held) = mpsc::channel::<()>();
        self.service = Some(hold);
        std::thread::spawn(move || unsafe {
            if CoInitializeEx(None, COINIT_MULTITHREADED).is_err() {
                return;
            }
            let class = &undocumented::SERVICE;
            match CoCreateInstance::<_, windows::core::IUnknown>(class, None, CLSCTX_LOCAL_SERVER) {
                Ok(service) => {
                    info!("Apple's service was asked to start");
                    let _ = held.recv();
                    drop(service);
                }
                Err(error) => warn!(%error, "Apple's service doesn't start"),
            }
            CoUninitialize();
        });
    }

    fn leave_service(&mut self) {
        self.service = None;
    }

    fn open_app(&mut self) {
        apple_usb::open_apple_devices();
    }

    fn apple_devices(&mut self) -> bool {
        apple_usb::apple_devices_installed()
    }

    fn ask_for_settings(&mut self) {
        crate::updates::settings_wanted();
    }

    fn service_comes(&mut self) -> bool {
        let until = *self.comes_until.get_or_insert_with(|| {
            let left = SERVICE_STARTS.checked_sub(signed_in_for()?)?;
            apple_starts_with_windows().then(|| Instant::now() + left)
        });
        until.is_some_and(|until| Instant::now() < until)
    }

    fn install(&mut self, install: Install) {
        store::start(install);
    }
}

/// An open device, for requests from several threads at once.
struct Device(HANDLE);
unsafe impl Send for Device {}
unsafe impl Sync for Device {}

impl Drop for Device {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// A request on its way. Windows has the addresses of both until it is done.
struct Request {
    overlapped: Box<OVERLAPPED>,
    buffer: Vec<u8>,
}
unsafe impl Send for Request {}

impl Drop for Request {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.overlapped.hEvent) };
    }
}

impl Device {
    fn open(path: &str) -> io::Result<Self> {
        let handle = unsafe {
            CreateFileW(
                &HSTRING::from(path),
                (GENERIC_READ | GENERIC_WRITE).0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                None,
            )
        };
        handle.map(Self).map_err(error)
    }

    fn ask(&self, code: u32, buffer: Vec<u8>) -> io::Result<Vec<u8>> {
        let len = buffer.len();
        Ok(self.end(self.begin(code, buffer, len)?)?.0)
    }
}

impl Driver for Device {
    type Request = Request;

    fn begin(&self, code: u32, buffer: Vec<u8>, len: usize) -> io::Result<Request> {
        debug_assert!(len <= buffer.len());
        let event = unsafe { CreateEventW(None, true, false, None) }.map_err(error)?;
        let overlapped = OVERLAPPED {
            hEvent: event,
            ..Default::default()
        };
        let mut request = Request {
            overlapped: Box::new(overlapped),
            buffer,
        };
        let data: *mut c_void = request.buffer.as_mut_ptr().cast();
        let started = unsafe {
            DeviceIoControl(
                self.0,
                code,
                Some(data.cast_const()),
                len as u32,
                Some(data),
                len as u32,
                None,
                Some(&mut *request.overlapped),
            )
        };
        match started {
            Err(failed) if failed.code() != ERROR_IO_PENDING.to_hresult() => Err(error(failed)),
            _ => Ok(request),
        }
    }

    fn end(&self, mut request: Request) -> io::Result<(Vec<u8>, usize)> {
        let mut done = 0;
        let result = unsafe { GetOverlappedResult(self.0, &*request.overlapped, &mut done, true) };
        result.map_err(error)?;
        Ok((std::mem::take(&mut request.buffer), done as usize))
    }

    fn cancel(&self, request: Option<&Request>) {
        let request = request.map(|request| std::ptr::from_ref(&*request.overlapped));
        let _ = unsafe { CancelIoEx(self.0, request) };
    }
}

/// Opens the interface apps are reached through, by its path.
fn open(path: &str) -> io::Result<Interface<Device>> {
    let device = Device::open(&format!("{path}{}", undocumented::PIPES))?;
    let (code, len) = undocumented::SET_UP;
    device.ask(code, vec![0; len])?;
    let (reads, writes) = undocumented::pipes(|code, about| {
        about.copy_from_slice(&device.ask(code, about.to_vec())?);
        Ok(())
    })?;
    let codes = Codes {
        read: reads.read(),
        write: writes.write(),
        abort: [reads.abort(), writes.abort()],
        packet: writes.packet,
    };
    Ok(Interface::new(device, codes))
}

#[cfg(test)]
mod tests {
    use windows::Win32::Foundation::ERROR_OPERATION_ABORTED;
    use windows::Win32::System::SystemInformation::GetTickCount64;

    use super::*;

    /// Windows' own requests: one that would wait for somebody else to open
    /// the same file, which nobody does.
    #[test]
    fn a_request_that_begins_after_the_closing_ends_at_once() {
        const WAITS: u32 = 0x90000;
        let file = std::env::temp_dir().join(format!("eternal-cable-{}", std::process::id()));
        std::fs::write(&file, b"x").unwrap();
        let codes = Codes {
            read: WAITS,
            write: WAITS,
            abort: [0, 0],
            packet: 512,
        };
        let ends = |pipe: &Interface<Device>| {
            let error = pipe.written().unwrap_err();
            let ended = ERROR_OPERATION_ABORTED.0 as i32;
            assert_eq!(error.raw_os_error(), Some(ended), "{error}");
        };
        let pipe = Interface::new(Device::open(file.to_str().unwrap()).unwrap(), codes);
        pipe.write(Vec::new()).unwrap();
        pipe.close();
        ends(&pipe);
        pipe.write(Vec::new()).unwrap();
        ends(&pipe);
        drop(pipe);
        std::fs::remove_file(file).unwrap();
    }

    /// Nobody signed in before Windows started.
    #[test]
    fn the_time_since_the_sign_in_is_in_the_right_unit() {
        let running = Duration::from_millis(unsafe { GetTickCount64() });
        println!("signed in for {:?}", signed_in_for());
        if let Some(signed_in) = signed_in_for() {
            assert!(signed_in <= running + Duration::from_secs(60));
        }
        ThisPc::default().service_comes();
    }
}
