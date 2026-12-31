//! A temporary output for device-only sound. A separate process owns it
//! until EOF on a private pipe, so even a host crash releases the output.
//! It notes the route on the disk first (see `restore`), so when it dies
//! itself the host gives the output back, and when both die at once the
//! next start does. It changes the server only over its own connection (see
//! `pulse`), so nothing it started outlives it. No speaker is muted and
//! programs pinned to a different device stay there.
use super::{
    pulse::Pulse,
    restore::{self, Note, Notes, Owner, Server as _},
    AudioResult,
};
use std::{
    io::{BufRead, BufReader, Write},
    os::unix::process::CommandExt,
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

/// An output the server has loaded, given back as it drops.
struct VirtualSink {
    note: Note,
    notes: Notes,
    server: Pulse,
}

impl VirtualSink {
    fn create(notes: Notes) -> AudioResult<Self> {
        let server = Pulse::connect()?;
        let original = server.default_sink()?.ok_or("No default audio output")?;
        // A route that a run ended at once left as the default goes away
        // as it is given back. Never return the PC to it.
        if restore::is_route_sink(&original) {
            return Err("The PC's audio output is still being given back".into());
        }
        let mut note = Note {
            // Two routes can overlap during reconnect. A PID (or a recycled
            // module number) alone cannot identify a route on this server.
            sink: format!(
                "eternal_monitor_{}_{:08x}",
                std::process::id(),
                getrandom::u32()?
            ),
            original,
            server: server.name()?,
            owner: Owner::this_process().ok_or("Cannot identify the audio helper")?,
            loaded: false,
            moved: false,
            written: 0,
        };
        // Requested, before the output exists, so that nothing it does goes
        // unnoted.
        notes.write(&mut note)?;
        let loaded = server.load_module(
            "module-null-sink",
            &format!(
                "sink_name={} rate=48000 channels=2 sink_properties=device.description=EternalMonitor",
                note.sink
            ),
        );
        match loaded {
            Ok(Some(_)) => {}
            Ok(None) => {
                // Refused: nothing was loaded, and nothing will be.
                notes.remove(&note.sink);
                return Err("Audio server refused load-module".into());
            }
            // Unresolved: the server may still load it. The note stays for
            // whoever outlives this helper to give back once it is there.
            Err(error) => return Err(error),
        }
        let mut output = Self {
            note,
            notes,
            server,
        };
        output.note.loaded = true;
        output.notes.write(&mut output.note)?;
        super::wait_for_monitor(&output.note.sink)?;
        Ok(output)
    }

    fn activate(&mut self) -> AudioResult<()> {
        restore::make_default(&self.server, &self.notes, &mut self.note, Pulse::connect)
    }
}

impl Drop for VirtualSink {
    fn drop(&mut self) {
        // A brief hiccup of the server is waited out. Past that, the host
        // or the next start gives the output back from the note. A
        // connection of its own for each try: the server may have restarted.
        let until = Instant::now() + Duration::from_secs(5);
        loop {
            match Pulse::connect().and_then(|server| restore::release(&server, &self.note)) {
                Ok(()) => return self.notes.remove(&self.note.sink),
                Err(_) if Instant::now() < until => std::thread::sleep(Duration::from_millis(200)),
                Err(_) => return,
            }
        }
    }
}

fn serve() -> AudioResult<()> {
    let mut requests = std::io::stdin().lock().lines();
    if requests.next().transpose()?.as_deref() != Some("prepare") {
        return Ok(());
    }
    let mut output = VirtualSink::create(Notes::here()?)?;
    let mut replies = std::io::stdout().lock();
    writeln!(replies, "{}", output.note.sink)?;
    replies.flush()?;
    if requests.next().transpose()?.as_deref() == Some("play") {
        let reply = match output.activate() {
            Ok(()) => "ready".to_owned(),
            Err(error) => error_reply(&*error),
        };
        writeln!(replies, "{reply}")?;
        replies.flush()?;
        // Given back only at EOF, even when the switch failed: the host
        // captures another output first, so it never reads this one as it
        // goes away.
        let _ = requests.next();
    }
    Ok(())
}

/// The private pipe lets the parent report which operation failed even when
/// the desktop launcher has no standard error stream.
fn error_reply(error: &dyn std::error::Error) -> String {
    let error = error.to_string();
    format!(
        "error {}",
        error.lines().next().unwrap_or("Audio helper failed")
    )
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
        let _ = writeln!(std::io::stdout(), "{}", error_reply(&**error));
    }
    std::process::exit(i32::from(result.is_err()));
}

pub(super) struct Route {
    child: Child,
    pub sink: String,
}

impl Route {
    pub fn start() -> AudioResult<Self> {
        // This very program, also once an update has replaced its file.
        let exe = std::path::PathBuf::from("/proc/self/exe");
        #[cfg(test)]
        let exe = std::env::var_os("ETERNAL_TEST_AUDIO_HOST")
            .map(std::path::PathBuf::from)
            .unwrap_or(exe);
        let mut command = Command::new(exe);
        if let Some(name) = std::env::args_os().next() {
            command.arg0(name);
        }
        let child = command
            .arg(ROUTE_ARG)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut route = Self {
            child,
            sink: String::new(),
        };
        route.sink = route.send("prepare")?;
        if !route.is_ours(&route.sink) || !restore::is_route_sink(&route.sink) {
            return Err("Unexpected virtual sink".into());
        }
        Ok(route)
    }

    /// The output is this helper's, by the number in its name.
    fn is_ours(&self, sink: &str) -> bool {
        sink.starts_with(&format!("eternal_monitor_{}_", self.child.id()))
    }

    /// The output the PC played on before the route, as its helper noted.
    pub fn original(&self) -> Option<String> {
        Notes::here()
            .ok()?
            .all()
            .into_iter()
            .find(|note| note.sink == self.sink)
            .map(|note| note.original)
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

    /// The helper has ended, though the host still holds the route.
    pub fn exited(&mut self) -> bool {
        !matches!(self.child.try_wait(), Ok(None))
    }
}

impl Drop for Route {
    fn drop(&mut self) {
        self.child.stdin.take();
        let _ = self.child.wait();
        // A helper that died first left its output and the default as they
        // were. With it, its connection has gone, so nothing it asked for can
        // still come. Usually there is no note left and nothing to ask.
        if let Ok(notes) = Notes::here() {
            restore::give_back(&notes);
            // A load the server never answered, or a server that is down
            // or restarting, is tried again for a while.
            if notes.all().iter().any(|note| self.is_ours(&note.sink)) {
                restore::give_back_outputs();
            }
        }
    }
}

/// On the private sound server of scripts/test-linux-media.sh, which plays
/// on `test_speaker` and runs the built host as the helper.
#[cfg(test)]
pub(super) mod tests {
    use super::super::{monitor, wait_for_monitor, Capture};
    use super::*;
    use gstreamer_app::{gst, prelude::*};

    pub const SPEAKER: &str = "test_speaker";

    pub fn on_test_speaker() {
        assert_eq!(std::env::var("ETERNAL_TEST_AUDIO").as_deref(), Ok("route"));
        assert!(std::env::var_os("ETERNAL_TEST_AUDIO_HOST").is_some());
        plays_on(SPEAKER);
        assert!(notes().is_empty(), "an earlier test left a route");
    }

    pub fn notes() -> Vec<Note> {
        Notes::here().unwrap().all()
    }

    pub fn soon(what: &str, done: impl FnMut() -> bool) {
        soon_within(what, Duration::from_secs(5), done);
    }

    pub fn soon_within(what: &str, limit: Duration, mut done: impl FnMut() -> bool) {
        let until = Instant::now() + limit;
        while !done() {
            assert!(Instant::now() < until, "{what}");
            std::thread::sleep(Duration::from_millis(40));
        }
    }

    /// The server publishes `sink` as the default. WirePlumber may do that a
    /// little after a switch was acknowledged.
    pub fn plays_on(sink: &str) {
        soon(&format!("the default output becomes {sink}"), || {
            default_sink().is_ok_and(|s| s == sink)
        });
    }

    pub fn set_default(sink: &str) {
        pactl(&["set-default-sink", sink]).unwrap();
        plays_on(sink);
    }

    /// A program playing a tone wherever the default output is.
    pub struct Tone(gst::Element);

    impl Tone {
        pub fn play() -> Self {
            gst::init().unwrap();
            // Use the system clock. A new Pulse stream can wait for more
            // samples before its clock starts, leaving the live source
            // waiting on that same clock after its first block.
            let tone = gst::parse::launch(
                "audiotestsrc is-live=true ! audioconvert ! pulsesink provide-clock=false",
            )
            .unwrap();
            tone.set_state(gst::State::Playing).unwrap();
            Self(tone)
        }
    }

    impl Drop for Tone {
        fn drop(&mut self) {
            let _ = self.0.set_state(gst::State::Null);
        }
    }

    fn loud(samples: &[f32]) -> bool {
        samples.iter().any(|v| v.abs() > 0.02)
    }

    /// The tone comes through `output` within a few seconds.
    pub fn hears(output: &mut Capture) -> bool {
        // A read waits up to 40 ms, but an active monitor can already
        // have 10 ms blocks of silence queued while the tone starts.
        // Give the tone the same wall-clock budget on either monitor.
        let until = Instant::now() + Duration::from_millis(3_200);
        while Instant::now() < until {
            if output.read().unwrap().is_some_and(|b| loud(&b.samples)) {
                return true;
            }
        }
        false
    }

    /// `output` gives a second of sound, all of it silent, once what was on
    /// its way has passed.
    pub fn quiet(output: &mut Capture) -> bool {
        let settled = Instant::now() + Duration::from_millis(400);
        while Instant::now() < settled {
            output.read().unwrap();
        }
        let until = Instant::now() + Duration::from_secs(1);
        let mut blocks = 0;
        while Instant::now() < until {
            if let Some(block) = output.read().unwrap() {
                if loud(&block.samples) {
                    return false;
                }
                blocks += 1;
            }
        }
        blocks > 0
    }

    /// An output plugged in for a test, unplugged as it is dropped.
    pub struct Plugged(String);

    impl Plugged {
        pub fn new(name: &str) -> Self {
            let module = pactl(&[
                "load-module",
                "module-null-sink",
                &format!("sink_name={name}"),
                "sink_properties=device.description=Test",
            ])
            .unwrap();
            wait_for_monitor(name).unwrap();
            Self(module)
        }
    }

    impl Drop for Plugged {
        fn drop(&mut self) {
            let _ = pactl(&["unload-module", &self.0]);
        }
    }

    pub fn moved() -> Route {
        let mut route = Route::start().unwrap();
        route.activate().unwrap();
        // The helper waited for the server to publish it.
        assert_eq!(default_sink().unwrap(), route.sink);
        route
    }

    /// The helper of a route, by the number in its output's name.
    pub fn helper_of(sink: &str) -> i32 {
        sink.split('_')
            .nth(2)
            .and_then(|pid| pid.parse().ok())
            .unwrap()
    }

    /// Ends a process at once, with no chance to clean up.
    pub fn kill(pid: i32) {
        // SAFETY: a plain signal to a process this test started.
        assert_eq!(unsafe { libc::kill(pid, libc::SIGKILL) }, 0);
    }

    fn kill_helper(route: &mut Route) {
        kill(route.child.id() as i32);
        soon("the helper ends", || route.exited());
    }

    pub fn loaded(sink: &str) -> bool {
        restore::loaded(&Pulse::connect().unwrap(), sink).unwrap()
    }

    const ANOTHER_HOST: &str = "ETERNAL_TEST_ANOTHER_HOST";

    /// A host in a process of its own, whose route is the default.
    struct AnotherHost {
        process: Child,
        sink: String,
    }

    impl AnotherHost {
        /// Once its route has moved the sound, as `moved` returned there.
        fn start() -> Self {
            // Where the other host writes its route's output once it holds it.
            let ready = std::env::temp_dir().join(format!(
                "eternal-another-host-{}-{:08x}",
                std::process::id(),
                getrandom::u32().unwrap()
            ));
            let process = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "audio::linux::route::tests::another_host_holding_a_route",
                    "--ignored",
                    "--test-threads=1",
                    // The test harness normally reports a panic on stdout,
                    // which this fixture discards. Keep it on stderr.
                    "--nocapture",
                ])
                .env(ANOTHER_HOST, &ready)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .spawn()
                .unwrap();
            let mut host = Self {
                process,
                sink: String::new(),
            };
            soon_within(
                "the other host moves the sound",
                Duration::from_secs(20),
                || {
                    if let Some(status) = host.process.try_wait().unwrap() {
                        panic!("the other host ended before moving the sound ({status})");
                    }
                    match std::fs::read_to_string(&ready) {
                        Ok(sink) if restore::is_route_sink(&sink) => {
                            host.sink = sink;
                            true
                        }
                        _ => false,
                    }
                },
            );
            let _ = std::fs::remove_file(&ready);
            assert_eq!(default_sink().unwrap(), host.sink);
            host
        }

        /// Ends its helper and then the host itself, neither with a chance
        /// to clean up, as when the session ends both.
        fn end(&mut self) {
            let helper = notes().into_iter().find(|n| n.sink == self.sink).unwrap();
            kill(helper_of(&self.sink));
            soon("the other helper ends", || !helper.owner.alive());
            self.process.kill().unwrap();
            self.process.wait().unwrap();
        }
    }

    impl Drop for AnotherHost {
        fn drop(&mut self) {
            let _ = self.process.kill();
            let _ = self.process.wait();
        }
    }

    #[test]
    #[ignore = "the host that AnotherHost starts and ends"]
    fn another_host_holding_a_route() {
        let Some(ready) = std::env::var_os(ANOTHER_HOST) else {
            return;
        };
        let route = moved();
        // Only now may the test end this host: not while its helper is
        // still on its way, which its route would give back as it fails.
        std::fs::write(ready, &route.sink).unwrap();
        loop {
            std::thread::sleep(Duration::from_secs(60));
        }
    }

    #[test]
    #[ignore = "scripts/test-linux-media.sh provides a private sound server and host"]
    fn device_only_sound_reaches_only_the_device_and_comes_back() {
        on_test_speaker();
        let mut speaker = Capture::meter(SPEAKER).unwrap();
        let tone = Tone::play();
        assert!(hears(&mut speaker));
        let mut route = Route::start().unwrap();
        let mut device = Capture::meter(&route.sink).unwrap();
        let noted = notes();
        assert_eq!(noted.len(), 1);
        assert_eq!(noted[0].sink, route.sink);
        assert_eq!(noted[0].original, SPEAKER);
        assert!(!noted[0].moved);
        route.activate().unwrap();
        assert!(notes()[0].moved);
        assert!(hears(&mut device), "a program that played follows");
        assert!(quiet(&mut speaker), "the PC is silent");
        drop(tone);
        // Drain the first player's buffered tone before testing the next.
        assert!(quiet(&mut device), "the first program stopped");
        let tone = Tone::play();
        assert!(hears(&mut device), "a new program plays on the device");
        assert!(quiet(&mut speaker));
        let name = route.sink.clone();
        drop(device);
        drop(route);
        plays_on(SPEAKER);
        assert!(monitor(&name).is_err());
        assert!(notes().is_empty());
        assert!(hears(&mut speaker), "the PC plays again");
        drop(tone);
    }

    #[test]
    #[ignore = "scripts/test-linux-media.sh provides a private sound server and host"]
    fn a_dead_helper_gives_the_output_back() {
        on_test_speaker();
        let mut route = moved();
        kill_helper(&mut route);
        // What the helper made stays until the host gives it back.
        assert_eq!(default_sink().unwrap(), route.sink);
        assert!(loaded(&route.sink));
        let name = route.sink.clone();
        drop(route);
        plays_on(SPEAKER);
        assert!(!loaded(&name));
        assert!(notes().is_empty());
    }

    #[test]
    #[ignore = "scripts/test-linux-media.sh runs this in a process of its own"]
    fn routes_of_a_host_and_helper_ended_together_are_given_back_at_the_next_start() {
        on_test_speaker();
        let mut live = Route::start().unwrap();
        let mut ended = AnotherHost::start();
        ended.end();
        let name = ended.sink.clone();
        // Neither had a chance to give anything back.
        assert_eq!(default_sink().unwrap(), name);
        assert!(loaded(&name));
        assert_eq!(notes().len(), 2);
        // The next start, as main runs it.
        restore::give_back_outputs();
        soon("the next start gives back the ended route", || {
            notes().len() == 1
        });
        plays_on(SPEAKER);
        assert!(!loaded(&name));
        // A route whose helper runs is the helper's.
        assert!(loaded(&live.sink));
        assert!(!live.exited());
        assert_eq!(notes()[0].sink, live.sink);
        live.activate().unwrap();
        assert_eq!(default_sink().unwrap(), live.sink);
        drop(live);
        plays_on(SPEAKER);
        assert!(notes().is_empty());
    }

    #[test]
    #[ignore = "scripts/test-linux-media.sh provides a private sound server and host"]
    fn no_output_is_guessed_when_the_speaker_left() {
        on_test_speaker();
        let headphones = Plugged::new("test_headphones");
        set_default("test_headphones");
        let route = moved();
        drop(headphones);
        soon("the headphones are gone", || {
            !Pulse::connect()
                .unwrap()
                .has_sink("test_headphones")
                .unwrap()
        });
        assert_eq!(default_sink().unwrap(), route.sink);
        let name = route.sink.clone();
        drop(route);
        assert!(!loaded(&name));
        assert!(notes().is_empty());
        // Whatever the server picked in its place.
        soon("the server picks an output", || {
            default_sink().is_ok_and(|sink| sink != name)
        });
        set_default(SPEAKER);
    }

    #[test]
    #[ignore = "scripts/test-linux-media.sh provides a private sound server and host"]
    fn a_switch_that_fails_leaves_the_output_until_the_host_lets_go() {
        on_test_speaker();
        let headphones = Plugged::new("test_headphones");
        let mut route = Route::start().unwrap();
        // Picked after the output was made, before the switch.
        set_default("test_headphones");
        assert!(route.activate().is_err());
        // The host may still capture it as it captures another output.
        assert!(loaded(&route.sink));
        assert!(!route.exited());
        assert_eq!(default_sink().unwrap(), "test_headphones");
        let name = route.sink.clone();
        drop(route);
        assert!(!loaded(&name));
        assert!(notes().is_empty());
        assert_eq!(default_sink().unwrap(), "test_headphones");
        set_default(SPEAKER);
        drop(headphones);
    }

    #[test]
    #[ignore = "scripts/test-linux-media.sh provides a private sound server and host"]
    fn a_helper_that_dies_before_the_switch_leaves_the_speaker_alone() {
        on_test_speaker();
        let mut route = Route::start().unwrap();
        kill_helper(&mut route);
        assert!(route.activate().is_err());
        assert_eq!(default_sink().unwrap(), SPEAKER);
        let name = route.sink.clone();
        drop(route);
        assert!(!loaded(&name));
        assert!(notes().is_empty());
        assert_eq!(default_sink().unwrap(), SPEAKER);
    }

    /// Asks scripts/test-linux-media.sh to stop the sound server, and waits
    /// until it has.
    pub fn stop_server() {
        std::fs::write(std::env::var_os("ETERNAL_TEST_STOP_SERVER").unwrap(), "").unwrap();
        soon_within("the sound server stops", Duration::from_secs(10), || {
            Pulse::connect().is_err()
        });
    }

    /// Asks scripts/test-linux-media.sh to start the sound server again.
    pub fn start_server() {
        std::fs::write(std::env::var_os("ETERNAL_TEST_START_SERVER").unwrap(), "").unwrap();
    }

    #[test]
    #[ignore = "scripts/test-linux-media.sh stops and starts the sound server for this"]
    fn a_route_whose_helper_dies_during_a_sound_server_restart_is_given_back_in_the_same_run() {
        on_test_speaker();
        let mut route = moved();
        stop_server();
        kill_helper(&mut route);
        let name = route.sink.clone();
        drop(route);
        assert_eq!(notes().len(), 1, "nothing to give back to yet");
        start_server();
        soon_within(
            "the host tries again until the sound server is back",
            Duration::from_secs(60),
            || notes().is_empty(),
        );
        assert!(!loaded(&name));
        plays_on(SPEAKER);
    }

    #[test]
    #[ignore = "scripts/test-linux-media.sh stops and starts the sound server for this"]
    fn a_route_whose_host_and_helper_end_during_a_sound_server_restart() {
        on_test_speaker();
        let mut ended = AnotherHost::start();
        stop_server();
        ended.end();
        let left = notes();
        assert_eq!(left.len(), 1);
        assert!(left[0].moved && left[0].loaded);
        // The next start, as main runs it, while the sound server is down.
        restore::give_back_outputs();
        std::thread::sleep(Duration::from_millis(1500));
        assert_eq!(notes(), left, "nothing to give back to yet");
        start_server();
        soon_within(
            "the start tries again until the sound server is back",
            Duration::from_secs(60),
            || notes().is_empty(),
        );
        assert!(!loaded(&left[0].sink));
        plays_on(SPEAKER);
    }

    #[test]
    #[ignore = "scripts/test-linux-media.sh restarts the sound server after this"]
    fn a_route_whose_host_and_helper_end_before_the_sound_server_restarts() {
        on_test_speaker();
        AnotherHost::start().end();
        assert_eq!(notes().len(), 1);
    }

    #[test]
    #[ignore = "scripts/test-linux-media.sh stopped the sound server before this"]
    fn the_next_start_gives_back_a_route_lost_in_a_sound_server_restart() {
        assert_eq!(std::env::var("ETERNAL_TEST_AUDIO").as_deref(), Ok("route"));
        // Written once the script is to start the sound server again.
        let start_server = std::env::var_os("ETERNAL_TEST_START_SERVER").unwrap();
        let left = notes();
        assert_eq!(left.len(), 1);
        assert!(left[0].moved);
        assert!(!left[0].owner.alive());
        assert!(Pulse::connect().is_err(), "the sound server is down");
        // The next start, as main runs it, before the sound server is back.
        restore::give_back_outputs();
        std::thread::sleep(Duration::from_millis(1500));
        assert_eq!(notes(), left, "nothing to give back to yet");
        std::fs::write(start_server, "").unwrap();
        soon_within(
            "the start tries again until the sound server is back",
            Duration::from_secs(60),
            || notes().is_empty(),
        );
        assert!(!loaded(&left[0].sink), "a restart unloads every module");
        plays_on(SPEAKER);
    }
}
