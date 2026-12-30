//! A temporary output for device-only sound. A separate process owns it
//! until EOF on a private pipe, so even a host crash releases the output.
//! No speaker is muted and programs pinned to a different device stay there.
use super::AudioResult;
use std::{
    io::{BufRead, BufReader, Write},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

const ROUTE_ARG: &str = "--linux-device-audio";

pub(super) fn pactl(args: &[&str]) -> AudioResult<String> {
    let output = Command::new("timeout")
        .args(["2s", "pactl"])
        .args(args)
        .env("LC_ALL", "C")
        .output()?;
    if !output.status.success() {
        return Err(format!("Audio server refused {}", args[0]).into());
    }
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

pub(super) fn default_sink() -> AudioResult<String> {
    let sink = pactl(&["get-default-sink"])?;
    if sink.is_empty() || sink.starts_with(['-', '@']) {
        return Err("No default audio output".into());
    }
    Ok(sink)
}

// PipeWire removes its fallback sink as the first real output appears.
// During that handoff there may briefly be no published default at all.
// Never retry over a different, valid choice made by the user.
fn wait_for_default(until: Instant) -> AudioResult<String> {
    loop {
        match default_sink() {
            Err(_) if Instant::now() < until => std::thread::sleep(Duration::from_millis(40)),
            result => return result,
        }
    }
}

struct VirtualSink {
    original: String,
    sink: String,
    module: String,
}

impl VirtualSink {
    fn create() -> AudioResult<Self> {
        let original = default_sink()?;
        // Two routes can overlap during reconnect. A PID (or a recycled
        // module number) alone cannot identify a route on this server.
        let sink = format!(
            "eternal_monitor_{}_{:08x}",
            std::process::id(),
            getrandom::u32()?
        );
        let module = pactl(&[
            "load-module",
            "module-null-sink",
            &format!("sink_name={sink}"),
            "rate=48000",
            "channels=2",
            "sink_properties=device.description=EternalMonitor",
        ])?
        .parse::<u32>()?
        .to_string();
        let output = Self {
            original,
            sink,
            module,
        };
        super::wait_for_monitor(&output.sink)?;
        Ok(output)
    }

    fn activate(&self) -> AudioResult<()> {
        let current = wait_for_default(Instant::now() + Duration::from_secs(2))?;
        if current != self.original && current != self.sink {
            return Err("The audio output changed during setup".into());
        }
        pactl(&["set-default-sink", &self.sink])?;
        // PipeWire-Pulse can acknowledge the command before WirePlumber
        // publishes its new default. Do not issue a second command over a
        // choice the user made in that interval.
        let until = Instant::now() + Duration::from_secs(2);
        loop {
            let active = wait_for_default(until)?;
            if active == self.sink {
                return Ok(());
            }
            if active != self.original || Instant::now() >= until {
                return Err("Could not move the audio output".into());
            }
            std::thread::sleep(Duration::from_millis(40));
        }
    }

    fn still_ours(&self) -> bool {
        // A restarted sound server can reuse a module number.
        pactl(&["list", "short", "modules"]).is_ok_and(|list| {
            list.lines().any(|line| {
                let mut columns = line.split_whitespace();
                columns.next() == Some(self.module.as_str())
                    && columns.next() == Some("module-null-sink")
                    && columns.any(|word| word.strip_prefix("sink_name=") == Some(&self.sink))
            })
        })
    }
}

impl Drop for VirtualSink {
    fn drop(&mut self) {
        if !self.still_ours() {
            return;
        }
        if default_sink().as_deref().ok() == Some(self.sink.as_str()) {
            let _ = pactl(&["set-default-sink", &self.original]);
        }
        let _ = pactl(&["unload-module", &self.module]);
    }
}

fn serve() -> AudioResult<()> {
    let mut requests = std::io::stdin().lock().lines();
    if requests.next().transpose()?.as_deref() != Some("prepare") {
        return Ok(());
    }
    let output = VirtualSink::create()?;
    let mut replies = std::io::stdout().lock();
    writeln!(replies, "{}", output.sink)?;
    replies.flush()?;
    if requests.next().transpose()?.as_deref() == Some("play") {
        output.activate()?;
        writeln!(replies, "ready")?;
        replies.flush()?;
        let _ = requests.next();
    }
    Ok(())
}

pub fn run_router_if_requested() {
    if std::env::args_os().nth(1).as_deref() != Some(std::ffi::OsStr::new(ROUTE_ARG)) {
        return;
    }
    // Only the lifetime of the parent pipe should decide when to clean up.
    for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        // SAFETY: installs the standard ignored disposition, no callback.
        unsafe {
            libc::signal(signal, libc::SIG_IGN);
        }
    }
    let result = serve();
    if let Err(error) = &result {
        // The private pipe lets the parent report which operation failed
        // even when the desktop launcher has no standard error stream.
        let _ = writeln!(
            std::io::stdout(),
            "error {}",
            error
                .to_string()
                .lines()
                .next()
                .unwrap_or("Audio helper failed")
        );
    }
    std::process::exit(i32::from(result.is_err()));
}

pub(super) struct Route {
    child: Child,
    pub sink: String,
}

impl Route {
    pub fn start() -> AudioResult<Self> {
        let exe = std::env::current_exe()?;
        #[cfg(test)]
        let exe = std::env::var_os("ETERNAL_TEST_AUDIO_HOST")
            .map(std::path::PathBuf::from)
            .unwrap_or(exe);
        let child = Command::new(exe)
            .arg(ROUTE_ARG)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut route = Self {
            child,
            sink: String::new(),
        };
        route.sink = route.send("prepare")?;
        let prefix = format!("eternal_monitor_{}_", route.child.id());
        if !route.sink.strip_prefix(&prefix).is_some_and(|nonce| {
            nonce.len() == 8 && nonce.bytes().all(|byte| byte.is_ascii_hexdigit())
        }) {
            return Err("Unexpected virtual sink".into());
        }
        Ok(route)
    }

    fn send(&mut self, command: &str) -> AudioResult<String> {
        writeln!(
            self.child.stdin.as_mut().ok_or("Audio helper exited")?,
            "{command}"
        )?;
        let mut line = String::new();
        BufReader::new(self.child.stdout.as_mut().ok_or("Audio helper exited")?)
            .read_line(&mut line)?;
        let reply = line.trim_end();
        if let Some(error) = reply.strip_prefix("error ") {
            return Err(error.to_owned().into());
        }
        if reply.is_empty() {
            return Err("Audio helper exited without a reply".into());
        }
        Ok(reply.to_owned())
    }

    pub fn activate(&mut self) -> AudioResult<()> {
        if self.send("play")? != "ready" {
            return Err("Could not redirect audio".into());
        }
        Ok(())
    }
}

impl Drop for Route {
    fn drop(&mut self) {
        self.child.stdin.take();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "scripts/test-linux-media.sh provides a private sound server and host"]
    fn device_only_sound_survives_the_move_and_releases_the_output() {
        use gstreamer_app::{gst, prelude::*};
        assert_eq!(std::env::var("ETERNAL_TEST_AUDIO").as_deref(), Ok("null"));
        assert!(std::env::var_os("ETERNAL_TEST_AUDIO_HOST").is_some());
        assert_eq!(default_sink().unwrap(), "auto_null");
        let speaker = VirtualSink::create().unwrap();
        assert!(speaker.still_ours());
        speaker.activate().unwrap();
        let mut route = Route::start().unwrap();
        let mut capture = super::super::Capture::open(&route.sink).unwrap();
        let signal =
            gst::parse::launch("audiotestsrc is-live=true ! audioconvert ! pulsesink").unwrap();
        signal.set_state(gst::State::Playing).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        let result = route.activate();
        let heard = (0..120).any(|_| {
            capture
                .read()
                .unwrap()
                .is_some_and(|b| b.samples.iter().any(|v| v.abs() > 0.02))
        });
        signal.set_state(gst::State::Null).unwrap();
        result.unwrap();
        assert!(heard);
        let name = route.sink.clone();
        drop(capture);
        drop(route);
        assert_eq!(default_sink().unwrap(), speaker.sink);
        assert!(super::super::monitor(&name).is_err());
        let mut route = Route::start().unwrap();
        route.activate().unwrap();
        let another = VirtualSink::create().unwrap();
        assert_ne!(speaker.sink, another.sink);
        another.activate().unwrap();
        drop(route);
        assert_eq!(default_sink().unwrap(), another.sink);
        drop(another);
        drop(speaker);
        super::super::wait_for_monitor("auto_null").unwrap();
        assert_eq!(default_sink().unwrap(), "auto_null");
    }
}
