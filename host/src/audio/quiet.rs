//! Keeps this Mac silent while its sound plays on the device.
//!
//! macOS hands ScreenCaptureKit the sound before the output's volume, so
//! muting the output leaves the device's sound alone and needs no
//! permission. A mute outlives the app that asked for it, though. So another
//! process does it: a second copy of this program that mutes the output,
//! waits for its standard input to end, and takes the mute back. The input
//! ends when the app lets go of it and also when the app crashes or is
//! killed, so the Mac never stays silent.

use std::ffi::c_void;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

const HELPER_ARG: &str = "--keep-this-mac-quiet";
/// The helper's last line once the Mac plays again.
const DONE: &str = "done";
/// How often the helper looks for another output.
const LOOK_EVERY: Duration = Duration::from_millis(500);
/// How long the app waits for the Mac to play again. It takes milliseconds.
const DONE_WITHIN: Duration = Duration::from_secs(1);
/// Headphones that left while they were muted are unmuted when they are
/// back, if that is within this time after the app let go.
const AWAIT_OUTPUT: Duration = Duration::from_secs(3600);
/// macOS answers a change before the output has made it. How long one gets
/// to show it: twice when it is silenced and once when it plays again, all
/// inside [`DONE_WITHIN`].
const SETTLES: Duration = Duration::from_millis(250);

/// What was changed on an output that played.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Silenced {
    /// It took a mute, though it may not have shown it.
    mute: bool,
    /// The volume it had, if that was set to nothing.
    volume: Option<f32>,
}

trait Outputs {
    /// The output macOS plays on.
    fn current(&self) -> Option<String>;
    fn is_there(&self, output: &str) -> bool;
    /// `None` for an output without a mute.
    fn mute(&self, output: &str) -> Option<bool>;
    /// `None` for an output without a volume, such as many HDMI screens.
    fn volume(&self, output: &str) -> Option<f32>;
    /// False if the output can't be set.
    fn set_mute(&self, output: &str, mute: bool) -> bool;
    fn set_volume(&self, output: &str, volume: f32) -> bool;

    fn is_silent(&self, output: &str) -> bool {
        self.mute(output) == Some(true) || self.volume(output) == Some(0.0)
    }

    /// `None` for an output that can't be silenced.
    fn silence(&self, output: &str, settles: Duration) -> Option<Silenced> {
        let mute = self.set_mute(output, true);
        if mute && soon(settles, || self.mute(output) == Some(true)) {
            return Some(Silenced { mute, volume: None });
        }
        let volume = self.volume(output).filter(|_| self.set_volume(output, 0.0));
        if volume.is_some() {
            soon(settles, || self.volume(output) == Some(0.0));
        }
        (mute || volume.is_some()).then_some(Silenced { mute, volume })
    }

    /// Only an output that wasn't muted is ever silenced, so a mute is taken
    /// back even if it never showed: it may still come.
    fn restore(&self, output: &str, silenced: Silenced, settles: Duration) {
        if silenced.mute {
            self.set_mute(output, false);
        }
        if let Some(before) = silenced.volume {
            // Another volume is the user's.
            if [Some(0.0), Some(before)].contains(&self.volume(output)) {
                self.set_volume(output, before);
            }
        }
        soon(settles, || !self.is_silent(output));
    }
}

/// Whether `shows` within `limit`.
fn soon(limit: Duration, shows: impl Fn() -> bool) -> bool {
    let started = Instant::now();
    loop {
        if shows() {
            return true;
        }
        if started.elapsed() >= limit {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Silences the current output, and only that. An output the user turned up
/// again, or had silent before, is the user's.
struct Silencer<O> {
    outputs: O,
    current: Option<String>,
    ours: Vec<(String, Silenced)>,
    settles: Duration,
}

impl<O: Outputs> Silencer<O> {
    fn new(outputs: O, settles: Duration) -> Self {
        Self {
            outputs,
            current: None,
            ours: Vec::new(),
            settles,
        }
    }

    /// What it did, for the log.
    fn look(&mut self) -> Option<String> {
        let current = self.outputs.current();
        self.give_back(current.as_deref());
        if current == self.current {
            return None;
        }
        self.current = current;
        let output = self.current.clone()?;
        if !self.outputs.is_there(&output) {
            return None;
        }
        if self.outputs.is_silent(&output) {
            return Some("this Mac's output is silent already".into());
        }
        let Some(silenced) = self.outputs.silence(&output, self.settles) else {
            return Some("this Mac's output has no volume and plays too".into());
        };
        let shows = self.outputs.is_silent(&output);
        self.ours.push((output, silenced));
        Some(if shows {
            format!("this Mac is silent: {silenced:?}")
        } else {
            format!("this Mac's output doesn't show that it is silent: {silenced:?}")
        })
    }

    /// Lets every output but `except` play again. One that isn't there is
    /// kept for later.
    fn give_back(&mut self, except: Option<&str>) {
        let (outputs, settles) = (&self.outputs, self.settles);
        self.ours.retain(|(output, silenced)| {
            if Some(output.as_str()) == except || !outputs.is_there(output) {
                return true;
            }
            outputs.restore(output, *silenced, settles);
            false
        });
    }
}

/// Keeps the output silent until `input` ends, then lets it play again.
fn keep_quiet<O: Outputs>(
    outputs: O,
    mut input: impl Read + Send + 'static,
    mut say: impl FnMut(&str),
    every: Duration,
    await_output: Duration,
    settles: Duration,
) {
    let (open, ended) = mpsc::channel::<()>();
    std::thread::spawn(move || {
        let _open = open;
        let mut bytes = [0; 16];
        while matches!(input.read(&mut bytes), Ok(read) if read > 0) {}
    });
    let mut silencer = Silencer::new(outputs, settles);
    loop {
        if let Some(what) = silencer.look() {
            say(&what);
        }
        if ended.recv_timeout(every) == Err(RecvTimeoutError::Disconnected) {
            break;
        }
    }
    silencer.give_back(None);
    say(DONE);
    let until = Instant::now() + await_output;
    while !silencer.ours.is_empty() && Instant::now() < until {
        std::thread::sleep(every);
        silencer.give_back(None);
    }
}

/// Runs the helper and exits if this process was started as one. Before
/// anything else in `main`: it has no window, settings or log.
pub fn run_if_requested() {
    if !std::env::args_os().skip(1).eq([HELPER_ARG]) {
        return;
    }
    // Ctrl+C in a terminal and a logout reach this process too. It ends with
    // its input, once the Mac plays again.
    for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        // SAFETY: ignoring a signal installs no handler.
        unsafe { libc::signal(signal, libc::SIG_IGN) };
    }
    let mut out = std::io::stdout();
    // The app may be gone by the last line.
    let say = move |line: &str| {
        let _ = writeln!(out, "{line}").and_then(|()| out.flush());
    };
    let input = std::io::stdin();
    keep_quiet(CoreAudio, input, say, LOOK_EVERY, AWAIT_OUTPUT, SETTLES);
    std::process::exit(0);
}

/// This Mac is silent until this is dropped.
pub struct Quiet {
    input: Option<std::process::ChildStdin>,
    done: mpsc::Receiver<()>,
}

impl Quiet {
    pub fn start() -> std::io::Result<Self> {
        let mut child = Command::new(std::env::current_exe()?)
            .arg(HELPER_ARG)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let input = child.stdin.take();
        let output = child.stdout.take();
        let (tell, done) = mpsc::channel();
        std::thread::spawn(move || {
            for line in output
                .into_iter()
                .flat_map(|output| BufReader::new(output).lines().map_while(Result::ok))
            {
                if line == DONE {
                    let _ = tell.send(());
                } else {
                    tracing::info!("Sound on the device: {line}");
                }
            }
            let _ = child.wait();
        });
        Ok(Self { input, done })
    }
}

impl Drop for Quiet {
    fn drop(&mut self) {
        self.input = None;
        // The next one must not find this one's mute and take it for the
        // user's.
        if self.done.recv_timeout(DONE_WITHIN).is_err() {
            tracing::warn!("This Mac didn't say in time that it plays again");
        }
    }
}

// ── CoreAudio ───────────────────────────────────────────────────────────────

#[repr(C)]
struct Address {
    selector: u32,
    scope: u32,
    element: u32,
}

const SYSTEM: u32 = 1;
const GLOBAL: u32 = u32::from_be_bytes(*b"glob");
const OUTPUT: u32 = u32::from_be_bytes(*b"outp");
const DEFAULT_OUTPUT: u32 = u32::from_be_bytes(*b"dOut");
const DEVICES: u32 = u32::from_be_bytes(*b"dev#");
const UID: u32 = u32::from_be_bytes(*b"uid ");
const MUTE: u32 = u32::from_be_bytes(*b"mute");
/// `kAudioHardwareServiceDeviceProperty_VirtualMainVolume`: one volume, also
/// for outputs that only have one per channel.
const VOLUME: u32 = u32::from_be_bytes(*b"vmvc");

#[link(name = "CoreAudio", kind = "framework")]
extern "C" {
    fn AudioObjectGetPropertyDataSize(
        object: u32,
        address: *const Address,
        qualifier_size: u32,
        qualifier: *const c_void,
        size: *mut u32,
    ) -> i32;
    fn AudioObjectGetPropertyData(
        object: u32,
        address: *const Address,
        qualifier_size: u32,
        qualifier: *const c_void,
        size: *mut u32,
        data: *mut c_void,
    ) -> i32;
    fn AudioObjectSetPropertyData(
        object: u32,
        address: *const Address,
        qualifier_size: u32,
        qualifier: *const c_void,
        size: u32,
        data: *const c_void,
    ) -> i32;
}

// Its main volume belongs to this framework.
#[link(name = "AudioToolbox", kind = "framework")]
extern "C" {}

/// One property of `object`. `T` must be what CoreAudio keeps there.
unsafe fn get<T: Default>(object: u32, selector: u32, scope: u32) -> Option<T> {
    let address = Address {
        selector,
        scope,
        element: 0,
    };
    let mut value = T::default();
    let mut size = size_of::<T>() as u32;
    let status = AudioObjectGetPropertyData(
        object,
        &address,
        0,
        std::ptr::null(),
        &mut size,
        (&mut value as *mut T).cast(),
    );
    (status == 0 && size as usize == size_of::<T>()).then_some(value)
}

/// As [`get`]; false if the output can't be set.
unsafe fn set<T>(object: u32, selector: u32, value: T) -> bool {
    let address = Address {
        selector,
        scope: OUTPUT,
        element: 0,
    };
    AudioObjectSetPropertyData(
        object,
        &address,
        0,
        std::ptr::null(),
        size_of::<T>() as u32,
        (&value as *const T).cast(),
    ) == 0
}

struct CoreAudio;

impl CoreAudio {
    fn devices() -> Vec<u32> {
        let address = Address {
            selector: DEVICES,
            scope: GLOBAL,
            element: 0,
        };
        let mut size = 0;
        // SAFETY: the list is read into a buffer of the size CoreAudio named.
        unsafe {
            if AudioObjectGetPropertyDataSize(SYSTEM, &address, 0, std::ptr::null(), &mut size) != 0
            {
                return Vec::new();
            }
            let mut devices = vec![0u32; size as usize / 4];
            size = devices.len() as u32 * 4;
            if AudioObjectGetPropertyData(
                SYSTEM,
                &address,
                0,
                std::ptr::null(),
                &mut size,
                devices.as_mut_ptr().cast(),
            ) != 0
            {
                return Vec::new();
            }
            devices.truncate(size as usize / 4);
            devices
        }
    }

    /// A device's name for good: its number changes when it comes back.
    fn uid(device: u32) -> Option<String> {
        use objc2_core_foundation::{CFRetained, CFString};
        // SAFETY: a CFString the caller owns.
        unsafe {
            let uid = get::<usize>(device, UID, GLOBAL)? as *mut CFString;
            let uid = CFRetained::from_raw(std::ptr::NonNull::new(uid)?);
            Some(uid.to_string())
        }
    }

    fn find(output: &str) -> Option<u32> {
        Self::devices()
            .into_iter()
            .find(|device| Self::uid(*device).as_deref() == Some(output))
    }
}

impl Outputs for CoreAudio {
    fn current(&self) -> Option<String> {
        // SAFETY: a device number.
        let device = unsafe { get::<u32>(SYSTEM, DEFAULT_OUTPUT, GLOBAL) }?;
        (device != 0).then(|| Self::uid(device))?
    }

    fn is_there(&self, output: &str) -> bool {
        Self::find(output).is_some()
    }

    fn mute(&self, output: &str) -> Option<bool> {
        // SAFETY: a mute is a u32.
        unsafe { get::<u32>(Self::find(output)?, MUTE, OUTPUT) }.map(|mute| mute != 0)
    }

    fn volume(&self, output: &str) -> Option<f32> {
        // SAFETY: a volume is an f32.
        unsafe { get(Self::find(output)?, VOLUME, OUTPUT) }
    }

    fn set_mute(&self, output: &str, mute: bool) -> bool {
        // SAFETY: as in `mute`.
        Self::find(output).is_some_and(|device| unsafe { set(device, MUTE, u32::from(mute)) })
    }

    fn set_volume(&self, output: &str, volume: f32) -> bool {
        // SAFETY: as in `volume`.
        Self::find(output).is_some_and(|device| unsafe { set(device, VOLUME, volume) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{HashMap, VecDeque};
    use std::os::unix::net::UnixStream;
    use std::sync::Arc;

    #[derive(Clone, Copy, PartialEq, Debug)]
    struct Output {
        muted: bool,
        volume: f32,
        has_mute: bool,
        has_volume: bool,
    }

    const SPEAKERS: Output = Output {
        muted: false,
        volume: 0.5,
        has_mute: true,
        has_volume: true,
    };

    /// Made-up outputs: these tests never touch this Mac's.
    #[derive(Default)]
    struct Desk {
        current: Option<String>,
        outputs: HashMap<String, Output>,
        /// A mute shows only once it was looked for this often.
        mute_after: usize,
        late: VecDeque<bool>,
        looks: usize,
    }

    #[derive(Clone, Default)]
    struct Fake(Arc<parking_lot::Mutex<Desk>>);

    impl Fake {
        fn with(outputs: &[(&str, Output)]) -> Self {
            let fake = Self::default();
            fake.0.lock().current = Some(outputs[0].0.into());
            for (name, output) in outputs {
                fake.0.lock().outputs.insert((*name).into(), *output);
            }
            fake
        }
        fn play_on(&self, name: &str) {
            self.0.lock().current = Some(name.into());
        }
        fn get(&self, name: &str) -> Output {
            self.0.lock().outputs[name]
        }
        fn change(&self, name: &str, change: impl FnOnce(&mut Output)) {
            change(self.0.lock().outputs.get_mut(name).unwrap());
        }
    }

    impl Outputs for Fake {
        fn current(&self) -> Option<String> {
            self.0.lock().current.clone()
        }
        fn is_there(&self, output: &str) -> bool {
            self.0.lock().outputs.contains_key(output)
        }
        fn mute(&self, name: &str) -> Option<bool> {
            let mut desk = self.0.lock();
            if !desk.late.is_empty() {
                desk.looks += 1;
                if desk.looks > desk.mute_after {
                    desk.looks = 0;
                    let mute = desk.late.pop_front().unwrap();
                    desk.outputs.get_mut(name)?.muted = mute;
                }
            }
            let output = desk.outputs.get(name)?;
            output.has_mute.then_some(output.muted)
        }
        fn volume(&self, output: &str) -> Option<f32> {
            let output = *self.0.lock().outputs.get(output)?;
            output.has_volume.then_some(output.volume)
        }
        fn set_mute(&self, name: &str, mute: bool) -> bool {
            let mut desk = self.0.lock();
            let late = desk.mute_after > 0;
            let output = desk.outputs.get_mut(name).unwrap();
            if !output.has_mute {
                return false;
            }
            if late {
                desk.late.push_back(mute);
            } else {
                output.muted = mute;
            }
            true
        }
        fn set_volume(&self, name: &str, volume: f32) -> bool {
            self.change(name, |output| output.volume = volume);
            self.get(name).has_volume
        }
    }

    /// Longer than any test takes.
    const LONG: Duration = Duration::from_secs(60);

    /// An output that shows its mute a moment later is only muted, and one
    /// the device leaves at once isn't taken for turned up by the user.
    #[test]
    fn an_output_that_answers_late_plays_again() {
        let desk = Fake::with(&[("headphones", SPEAKERS)]);
        desk.0.lock().mute_after = 3;
        let mut silencer = Silencer::new(desk.clone(), LONG);
        assert!(silencer.look().unwrap().starts_with("this Mac is silent"));
        let muted = Output {
            muted: true,
            ..SPEAKERS
        };
        assert_eq!(desk.get("headphones"), muted);
        silencer.give_back(None);
        assert_eq!(desk.get("headphones"), SPEAKERS);
    }

    /// Its mute comes after the wait, or never: the volume does it. Both are
    /// taken back, also from an output without a volume.
    #[test]
    fn a_mute_that_comes_after_the_wait_or_never_leaves_nothing_behind() {
        let no_volume = Output {
            has_volume: false,
            ..SPEAKERS
        };
        for before in [SPEAKERS, no_volume] {
            // Whether it has come when the device leaves, and afterwards.
            for (comes, comes_later) in [(true, true), (false, true), (false, false)] {
                let desk = Fake::with(&[("airplay", before)]);
                desk.0.lock().mute_after = usize::MAX;
                let mut silencer = Silencer::new(desk.clone(), Duration::ZERO);
                let what = silencer.look().unwrap();
                assert_eq!(what.starts_with("this Mac is"), before.has_volume, "{what}");
                assert_eq!(desk.get("airplay").volume == 0.0, before.has_volume);
                let land = || {
                    let late = std::mem::take(&mut desk.0.lock().late);
                    for mute in late {
                        desk.change("airplay", |output| output.muted = mute);
                    }
                };
                if comes {
                    land();
                    assert!(desk.get("airplay").muted);
                }
                silencer.give_back(None);
                if comes_later {
                    land();
                }
                assert_eq!(desk.get("airplay"), before, "{comes} {comes_later}");
            }
        }
    }

    #[test]
    fn the_output_is_silent_only_for_as_long_as_it_should_be() {
        let desk = Fake::with(&[("speakers", SPEAKERS)]);
        let mut silencer = Silencer::new(desk.clone(), LONG);
        assert!(silencer.look().is_some());
        assert!(desk.get("speakers").muted);
        assert_eq!(silencer.look(), None);
        silencer.give_back(None);
        assert_eq!(desk.get("speakers"), SPEAKERS);
    }

    #[test]
    fn an_output_with_only_a_volume_gets_the_same_one_back() {
        let plain = Output {
            has_mute: false,
            ..SPEAKERS
        };
        let desk = Fake::with(&[("dac", plain)]);
        let mut silencer = Silencer::new(desk.clone(), LONG);
        silencer.look();
        assert_eq!(desk.get("dac").volume, 0.0);
        silencer.give_back(None);
        assert_eq!(desk.get("dac"), plain);
    }

    #[test]
    fn what_the_user_did_stays() {
        let muted = Output {
            muted: true,
            ..SPEAKERS
        };
        let desk = Fake::with(&[("muted before", muted), ("turned up", SPEAKERS)]);
        let mut silencer = Silencer::new(desk.clone(), LONG);
        silencer.look();
        desk.play_on("turned up");
        silencer.look();
        assert!(desk.get("turned up").muted);
        // A volume key takes the mute away: it isn't set again.
        desk.change("turned up", |output| {
            output.muted = false;
            output.volume = 0.7;
        });
        silencer.look();
        assert!(!desk.get("turned up").muted);
        silencer.give_back(None);
        assert_eq!(desk.get("muted before"), muted);
        assert_eq!(desk.get("turned up").volume, 0.7);
    }

    #[test]
    fn another_output_is_silenced_and_the_first_one_plays_again() {
        let desk = Fake::with(&[("speakers", SPEAKERS), ("headphones", SPEAKERS)]);
        let mut silencer = Silencer::new(desk.clone(), LONG);
        silencer.look();
        desk.play_on("headphones");
        silencer.look();
        assert_eq!(desk.get("speakers"), SPEAKERS);
        assert!(desk.get("headphones").muted);
    }

    #[test]
    fn an_output_without_a_volume_is_left_alone() {
        let hdmi = Output {
            has_mute: false,
            has_volume: false,
            ..SPEAKERS
        };
        let desk = Fake::with(&[("hdmi", hdmi)]);
        let mut silencer = Silencer::new(desk.clone(), LONG);
        assert!(silencer.look().unwrap().contains("plays too"));
        silencer.give_back(None);
        assert_eq!(desk.get("hdmi"), hdmi);
    }

    /// The input's end is all the helper gets to see of a crash.
    #[test]
    fn the_mac_plays_again_when_the_app_is_gone() {
        let desk = Fake::with(&[("headphones", SPEAKERS), ("speakers", SPEAKERS)]);
        let (app, input) = UnixStream::pair().unwrap();
        let (say, said) = mpsc::channel();
        let helper = std::thread::spawn({
            let desk = desk.clone();
            move || {
                let say = move |line: &str| say.send(line.to_string()).unwrap();
                let tick = Duration::from_millis(1);
                keep_quiet(desk, input, say, tick, LONG, LONG);
            }
        });
        assert!(said.recv().unwrap().contains("silent"));
        assert!(desk.get("headphones").muted);
        // Headphones that are gone get their sound back when they return.
        let gone = {
            let mut desk = desk.0.lock();
            desk.current = Some("speakers".into());
            desk.outputs.remove("headphones").unwrap()
        };
        assert!(said.recv().unwrap().contains("silent"));
        drop(app);
        assert_eq!(said.recv().unwrap(), DONE);
        assert_eq!(desk.get("speakers"), SPEAKERS);
        desk.0.lock().outputs.insert("headphones".into(), gone);
        helper.join().unwrap();
        assert_eq!(desk.get("headphones"), SPEAKERS);
    }

    /// Only reads this Mac's outputs.
    #[test]
    fn this_macs_outputs_can_be_read() {
        let Some(output) = CoreAudio.current() else {
            return;
        };
        assert!(CoreAudio.is_there(&output));
        assert!(!CoreAudio.is_there("no such output"));
        assert_eq!(CoreAudio.mute("no such output"), None);
        assert_eq!(CoreAudio.volume("no such output"), None);
    }
}
