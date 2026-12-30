//! Keeps the refresh rates of the PC's own monitors while the second screen
//! comes on and restores the primary rate when it goes off.
//!
//! Windows saves one arrangement for each set of screens. For the PC's with
//! the second screen it may pick 60 Hz for a monitor that runs faster
//! without it. So the rates are read before the second screen is turned on,
//! and a monitor that comes back slower or faster gets its own again.
//!
//! Only the refresh rate ever changes, and only on a monitor that kept its
//! size. A change is checked by Windows, applied, and read back, as a move
//! is (`arrangement`): Windows saves it only once the read shows the rate
//! and everything else as it was.
//!
//! Once for each monitor and set of screens: Windows then has the rate
//! saved, so another one there later is somebody's choice in Windows, and
//! stays. A new rate without the second screen starts over.
//!
//! A game or a film player can run a monitor at another rate for now, which
//! Windows doesn't save. We never persist such a rate.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;
use tracing::{info, warn};

use crate::vdd_settings::RecordSaver;

/// How long the monitors have to be as they should after a change, and how
/// often they are looked at meanwhile: one can be missing for a moment.
const SETTLES: Duration = Duration::from_millis(1500);
const LOOK_EVERY: Duration = Duration::from_millis(100);

/// In the app data folder: the rates given to the PC's monitors.
pub const RATE_RECORD: &str = "monitor-rates.json";

/// One monitor on the desktop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Monitor {
    /// Windows' path for it. It is never logged.
    pub id: String,
    /// Windows' name for the screen it shows, like `\\.\DISPLAY2`.
    pub device: String,
    /// The second screen on the iPad, else one of the PC's own.
    pub ipad: bool,
    pub place: (i32, i32),
    pub size: (u32, u32),
    pub hz: u32,
    /// The rate Windows has saved for it. `None` when it can't say.
    pub saved: Option<u32>,
}

impl Monitor {
    /// It runs at another rate than its own, for now.
    fn passing(&self) -> bool {
        self.saved
            .is_some_and(|saved| saved > 1 && !same(saved, self.hz))
    }
}

/// What a change of rate needs from Windows.
pub trait Monitors {
    /// The monitors on the desktop now. `None` when Windows can't say.
    fn read(&mut self) -> Option<Vec<Monitor>>;
    /// Whether Windows would run `monitor` at `hz`. Changes nothing.
    fn check(&mut self, monitor: &Monitor, hz: u32) -> Result<(), i32>;
    /// Run `monitor` at `hz`, for now or, with `keep`, as what Windows saves
    /// for these screens.
    fn apply(&mut self, monitor: &Monitor, hz: u32, keep: bool) -> Result<(), i32>;
    fn sleep(&mut self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

/// Windows reads 59.94 Hz as 59 or as 60.
fn same(a: u32, b: u32) -> bool {
    a.abs_diff(b) <= 1
}

/// The rates given to the PC's monitors, for each set of screens Windows
/// saves an arrangement for: by the monitors' paths, then by the monitor.
type Given = BTreeMap<String, BTreeMap<String, u32>>;

#[derive(Debug, Default)]
pub struct Rates(Mutex<State>);

#[derive(Debug, Default)]
struct State {
    given: Given,
    path: Option<PathBuf>,
    saver: Arc<RecordSaver>,
}

impl Rates {
    /// Read the record from the app data folder `dir`.
    pub fn open(&self, dir: &Path) {
        let path = dir.join(RATE_RECORD);
        let mut state = self.0.lock();
        state.given = std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        state.path = Some(path);
    }

    fn given(&self, set: &str, monitor: &str) -> Option<u32> {
        self.0.lock().given.get(set)?.get(monitor).copied()
    }

    fn note(&self, set: &str, monitor: &str, hz: u32) {
        let mut state = self.0.lock();
        let rates = state.given.entry(set.to_string()).or_default();
        if rates.insert(monitor.to_string(), hz) == Some(hz) {
            return;
        }
        if let (Some(path), Ok(text)) = (&state.path, serde_json::to_string(&state.given)) {
            state.saver.queue(path.clone(), text);
        }
    }

    /// Whether the record is on disk, waiting up to `wait`.
    pub(crate) fn flush(&self, wait: Duration) -> bool {
        let saver = self.0.lock().saver.clone();
        saver.flush(wait)
    }
}

/// The second screen came on: give each of the PC's monitors the rate it had
/// in `before`, read without the second screen.
pub fn put_back<M: Monitors>(monitors: &mut M, rates: &Rates, before: &[Monitor]) {
    let Some(mut now) = monitors.read() else {
        return;
    };
    let mut set: Vec<&str> = now.iter().map(|monitor| monitor.id.as_str()).collect();
    set.sort_unstable();
    let set = set.join(" ");
    let own = |monitor: &&Monitor| !monitor.ipad && !monitor.passing();
    for Monitor { id, size, hz, .. } in before.iter().filter(own) {
        let found = now.iter().find(|m| m.id == *id && m.size == *size);
        let Some(monitor) = found.cloned() else {
            continue;
        };
        // Two monitors that show one screen share its settings, and 0 or 1
        // stands for a rate Windows doesn't name.
        let alone = now.iter().filter(|m| m.device == monitor.device).count() == 1;
        if !alone || *hz <= 1 {
            continue;
        }
        if !same(monitor.hz, *hz) {
            let (device, from) = (&monitor.device, monitor.hz);
            if rates.given(&set, id).is_some_and(|given| same(given, *hz)) {
                info!(
                    %device,
                    hz = from,
                    tried = hz,
                    "Leaving a monitor at the refresh rate it has with these screens: it was \
                     given its own here once"
                );
                continue;
            }
            match change(monitors, &now, &monitor, *hz, true) {
                Ok((after, saved)) => {
                    info!(%device, from, to = hz, saved, "Gave a monitor its refresh rate back");
                    now = after;
                    // Not saved, it starts at the other rate next time.
                    if !saved {
                        continue;
                    }
                }
                Err(error) => {
                    warn!(%device, from, to = hz, ?error, "Could not give a monitor its refresh rate back");
                    if matches!(error, NotChanged::Refused(_) | NotChanged::Moved) {
                        continue;
                    }
                    // The monitor went dark for it. Not at every start.
                }
            }
        }
        rates.note(&set, id, *hz);
    }
}

/// The primary must have a known rate and its own unshared screen. The
/// device name can change when Windows enumerates the screens again.
#[cfg(any(windows, test))]
fn primary(screens: &[Monitor]) -> Option<(&Monitor, u32)> {
    let mut at_origin = screens.iter().filter(|m| m.place == (0, 0));
    let m = at_origin.next()?;
    let saved = m.saved?;
    (!m.ipad
        && at_origin.next().is_none()
        && !m.id.is_empty()
        && !m.device.is_empty()
        && screens
            .iter()
            .filter(|other| other.device == m.device)
            .count()
            == 1
        && m.hz > 1
        && saved > 1)
        .then_some((m, saved))
}

/// Only the iPad may have come or gone. Use monitor paths, not enumeration
/// order, and leave a rearranged or resized desktop alone.
#[cfg(any(windows, test))]
fn same_pc(before: &[Monitor], screens: &[Monitor]) -> bool {
    screens.iter().filter(|m| !m.ipad).count() == before.len()
        && before.iter().all(|old| {
            !old.ipad
                && !old.id.is_empty()
                && before.iter().filter(|m| m.id == old.id).count() == 1
                && screens.iter().filter(|m| m.id == old.id).count() == 1
                && screens.iter().any(|m| {
                    !m.ipad && m.id == old.id && m.place == old.place && m.size == old.size
                })
        })
}

/// A successful Disable can return before Windows loads the old desktop's
/// slower profile. Check once it has settled, still on the same driver turn.
/// A temporary rate is eligible only if Windows saved it with the iPad and
/// then went back to the exact old profile. Never save that rate ourselves.
#[cfg(any(windows, test))]
pub(crate) fn after_disable<M: Monitors>(
    monitors: &mut M,
    before: &[Monitor],
    extended: &[Monitor],
    mut reconnecting: impl FnMut() -> bool,
) {
    let (Some((old, saved)), Some((active, _))) = (primary(before), primary(extended)) else {
        return;
    };
    if extended.len() != before.len() + 1
        || !same_pc(before, extended)
        || active.passing()
        || !same(active.hz, old.hz)
        || (old.passing() && saved > old.hz)
    {
        return;
    }

    // The driver turn serializes all display changes. Yield it promptly
    // when another Enable needs the display we just took away.
    let mut left = SETTLES;
    while !left.is_zero() {
        if reconnecting() {
            return;
        }
        let delay = left.min(LOOK_EVERY);
        monitors.sleep(delay);
        left -= delay;
    }
    if reconnecting() {
        return;
    }
    let Some(now) = monitors.read() else { return };
    let Some((current, _)) = primary(&now) else {
        return;
    };
    if now.len() != before.len()
        || !same_pc(before, &now)
        || current.passing()
        || current.hz >= old.hz
        || same(current.hz, old.hz)
        || (old.passing() && !same(saved, current.hz))
    {
        return;
    }
    // A profile or a device name still in flux isn't safe to change.
    monitors.sleep(LOOK_EVERY);
    if monitors.read().as_deref() != Some(&now) || reconnecting() {
        return;
    }
    let (device, from, to) = (&current.device, current.hz, old.hz);
    match change(monitors, &now, current, to, !old.passing()) {
        Ok((_, saved)) => {
            info!(%device, from, to, saved, "Restored the primary refresh rate after Disable")
        }
        Err(error) => {
            warn!(%device, from, to, ?error, "Could not restore the primary refresh rate after Disable")
        }
    }
}

/// Why a monitor's rate did not change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NotChanged {
    /// Windows refused, with this code. Nothing changed.
    Refused(i32),
    /// The monitors were no longer as read, or Windows' name for the monitor
    /// was not its own alone. Nothing was asked.
    Moved,
    /// The monitors were not as they should be after it, so the rate from
    /// before was put back.
    PutBack,
    /// As [`Self::PutBack`], and Windows refused the old rate too.
    Stuck(i32),
    /// As [`Self::PutBack`], but the monitor could not be found by its path
    /// on a screen of its own, or has another size or rate since: someone
    /// else's, left as it is.
    LeftAlone,
}

/// The PC's monitor with the path `id` in `monitors`, on a screen of its
/// own. Windows can give its name for a screen to another monitor at any
/// change, so a change goes to the name of the latest read.
fn found<'a>(monitors: &'a [Monitor], id: &str) -> Option<&'a Monitor> {
    let named = |device: &str| monitors.iter().filter(|m| m.device == device).count();
    let mut with_id = monitors.iter().filter(|m| m.id == id);
    let own = |m: &&Monitor| !m.ipad && !m.id.is_empty() && !m.device.is_empty();
    let monitor = with_id.next().filter(own)?;
    (with_id.next().is_none() && named(monitor.device.as_str()) == 1).then_some(monitor)
}

/// Run `monitor`, one of `now`, at `hz`. The monitors as they are afterwards,
/// and whether Windows saved the rate.
fn change<M: Monitors>(
    monitors: &mut M,
    now: &[Monitor],
    monitor: &Monitor,
    hz: u32,
    keep: bool,
) -> Result<(Vec<Monitor>, bool), NotChanged> {
    let fresh = monitors
        .read()
        .filter(|fresh| alike(fresh, now))
        .ok_or(NotChanged::Moved)?;
    let target = found(&fresh, &monitor.id).ok_or(NotChanged::Moved)?;
    monitors.check(target, hz).map_err(NotChanged::Refused)?;
    // Validation may have waited for a driver. Resolve the monitor again
    // before changing anything, even if the name still exists.
    let fresh = monitors
        .read()
        .filter(|after| alike(after, &fresh))
        .ok_or(NotChanged::Moved)?;
    let target = found(&fresh, &monitor.id).ok_or(NotChanged::Moved)?;
    monitors
        .apply(target, hz, false)
        .map_err(NotChanged::Refused)?;
    let mut wanted = fresh.clone();
    for changed in wanted.iter_mut().filter(|m| m.id == monitor.id) {
        changed.hz = hz;
    }
    let mut left = SETTLES;
    let last = loop {
        match monitors.read() {
            Some(after) if alike(&after, &wanted) => {
                let saved = keep
                    && found(&after, &monitor.id)
                        .is_some_and(|now| monitors.apply(now, hz, true).is_ok());
                return Ok((after, saved));
            }
            after if left.is_zero() => break after,
            _ => {}
        }
        monitors.sleep(LOOK_EVERY);
        left = left.saturating_sub(LOOK_EVERY);
    };
    // Only the rate given, on the monitor of that path as Windows names it now.
    let last = last.as_deref().and_then(|last| found(last, &monitor.id));
    match last.filter(|now| now.size == target.size) {
        Some(now) if same(now.hz, hz) => {
            monitors
                .apply(now, target.hz, false)
                .map_err(NotChanged::Stuck)?;
            Err(NotChanged::PutBack)
        }
        Some(now) if same(now.hz, target.hz) => Err(NotChanged::PutBack),
        _ => Err(NotChanged::LeftAlone),
    }
}

/// The same monitors, each at its place, size and rate.
fn alike(a: &[Monitor], b: &[Monitor]) -> bool {
    let matches = |a: &Monitor, b: &Monitor| {
        (&a.id, a.place, a.size) == (&b.id, b.place, b.size) && same(a.hz, b.hz)
    };
    a.len() == b.len() && a.iter().all(|a| b.iter().any(|b| matches(a, b)))
}

#[cfg(windows)]
pub(crate) use windows_impl::Windows;

/// The monitors on the desktop now.
#[cfg(windows)]
pub(crate) fn read_now() -> Option<Vec<Monitor>> {
    Windows.read()
}

#[cfg(windows)]
mod windows_impl {
    use super::Monitor;
    use windows::core::PCWSTR;
    use windows::Win32::Devices::Display::QDC_ONLY_ACTIVE_PATHS;
    use windows::Win32::Graphics::Gdi::{
        ChangeDisplaySettingsExW, EnumDisplaySettingsW, CDS_TEST, CDS_TYPE, CDS_UPDATEREGISTRY,
        DEVMODEW, DISP_CHANGE_SUCCESSFUL, DM_DISPLAYFREQUENCY, ENUM_CURRENT_SETTINGS,
        ENUM_DISPLAY_SETTINGS_MODE, ENUM_REGISTRY_SETTINGS,
    };

    pub(crate) struct Windows;

    fn wide(device: &str) -> Vec<u16> {
        device.encode_utf16().chain(Some(0)).collect()
    }

    fn read(device: &str, which: ENUM_DISPLAY_SETTINGS_MODE) -> Option<DEVMODEW> {
        let mut mode = DEVMODEW {
            dmSize: std::mem::size_of::<DEVMODEW>() as u16,
            ..Default::default()
        };
        let name = wide(device);
        unsafe { EnumDisplaySettingsW(PCWSTR(name.as_ptr()), which, &mut mode) }
            .as_bool()
            .then_some(mode)
    }

    /// The mode it has, with `hz` as the only field to change.
    fn set(device: &str, hz: u32, flags: CDS_TYPE) -> Result<(), i32> {
        let mut mode = read(device, ENUM_CURRENT_SETTINGS).ok_or(-1)?;
        mode.dmDisplayFrequency = hz;
        mode.dmFields = DM_DISPLAYFREQUENCY;
        let name = wide(device);
        match unsafe {
            ChangeDisplaySettingsExW(PCWSTR(name.as_ptr()), Some(&mode), None, flags, None)
        } {
            DISP_CHANGE_SUCCESSFUL => Ok(()),
            code => Err(code.0),
        }
    }

    impl super::Monitors for Windows {
        fn read(&mut self) -> Option<Vec<Monitor>> {
            let (paths, _) = crate::vdd_snapshot::display_config(QDC_ONLY_ACTIVE_PATHS)?;
            let mut monitors = Vec::new();
            for path in &paths {
                let id = crate::vdd_snapshot::monitor_path(path);
                let device = crate::gpu_preference::source_name(path)?;
                let mode = read(&device, ENUM_CURRENT_SETTINGS)?;
                let saved = read(&device, ENUM_REGISTRY_SETTINGS);
                let place = unsafe { mode.Anonymous1.Anonymous2.dmPosition };
                monitors.push(Monitor {
                    ipad: crate::vdd_snapshot::is_vdd_monitor(&id),
                    id,
                    device,
                    place: (place.x, place.y),
                    size: (mode.dmPelsWidth, mode.dmPelsHeight),
                    hz: mode.dmDisplayFrequency,
                    saved: saved.map(|saved| saved.dmDisplayFrequency),
                });
            }
            Some(monitors)
        }

        fn check(&mut self, monitor: &Monitor, hz: u32) -> Result<(), i32> {
            set(&monitor.device, hz, CDS_TEST)
        }

        fn apply(&mut self, monitor: &Monitor, hz: u32, keep: bool) -> Result<(), i32> {
            let flags = if crate::vdd::save_display_change(keep) {
                CDS_UPDATEREGISTRY
            } else {
                CDS_TYPE(0)
            };
            set(&monitor.device, hz, flags)
        }
    }

    /// Reads this PC's monitors and asks Windows about the rate each has.
    /// Changes nothing.
    #[test]
    #[ignore = "reads this PC's monitors; run explicitly, signed in"]
    fn this_pcs_monitors_can_be_read() {
        use super::Monitors;
        let monitors = Windows.read().expect("the monitors");
        assert!(!monitors.is_empty());
        for monitor in monitors {
            assert_eq!(Windows.check(&monitor, monitor.hz), Ok(()), "{monitor:?}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEFT: &str = "left";
    const RIGHT: &str = "right";

    fn monitor(id: &str, x: i32, size: (u32, u32), hz: u32) -> Monitor {
        Monitor {
            id: id.into(),
            device: id.into(),
            ipad: id.starts_with("ipad"),
            place: (x, 0),
            size,
            hz,
            saved: Some(hz),
        }
    }

    /// Windows with two monitors, the right one able to run at 500 Hz. It
    /// saves the rates for each set of screens, and starts a new set at
    /// 60 Hz.
    struct Desktop {
        now: Vec<Monitor>,
        saved: BTreeMap<Vec<String>, Vec<Monitor>>,
        highest: u32,
        /// Every change asked for, and whether it was to be kept.
        changes: Vec<(String, u32, bool)>,
        during_check: fn(&mut Vec<Monitor>),
        /// What else Windows does with a change.
        side_effect: fn(&mut Vec<Monitor>),
        keeps: bool,
        /// How many of the next reads after a change fail.
        blind: u32,
        waited: Duration,
        late_profile: Option<u32>,
        next_profile: Option<u32>,
    }

    impl Desktop {
        fn new() -> Self {
            let now = vec![
                monitor(LEFT, 0, (3440, 1440), 240),
                monitor(RIGHT, 3440, (1920, 1080), 500),
            ];
            let mut desktop = Self {
                now,
                saved: BTreeMap::new(),
                highest: 500,
                changes: Vec::new(),
                during_check: |_| {},
                side_effect: |_| {},
                keeps: true,
                blind: 0,
                waited: Duration::ZERO,
                late_profile: None,
                next_profile: None,
            };
            desktop.save();
            desktop
        }

        fn set(&self) -> Vec<String> {
            self.now.iter().map(|m| m.id.clone()).collect()
        }

        fn save(&mut self) {
            self.saved.insert(self.set(), self.now.clone());
        }

        /// The second screen comes on, as the app sees it through: the rates
        /// it read before, and the changes it asked for.
        fn turn_on(&mut self, rates: &Rates, ipad: &str) -> Vec<(String, u32, bool)> {
            self.changes.clear();
            let before = self.read().unwrap();
            self.now.push(monitor(ipad, 5360, (1668, 2420), 60));
            match self.saved.get(&self.set()) {
                Some(saved) => self.now = saved.clone(),
                None => {
                    for monitor in self.now.iter_mut().filter(|m| m.id == RIGHT) {
                        monitor.hz = 60;
                    }
                    self.save();
                }
            }
            put_back(self, rates, &before);
            self.changes.clone()
        }

        fn turn_off(&mut self) {
            self.now.retain(|monitor| !monitor.ipad);
            if let Some(saved) = self.saved.get(&self.set()) {
                self.now = saved.clone();
            }
        }

        /// Somebody picks a rate in Windows' settings.
        fn pick(&mut self, id: &str, hz: u32) {
            for monitor in self.now.iter_mut().filter(|m| m.id == id) {
                monitor.hz = hz;
            }
            self.save();
        }

        fn hz(&self, id: &str) -> u32 {
            self.now.iter().find(|m| m.id == id).unwrap().hz
        }
    }

    impl Monitors for Desktop {
        fn read(&mut self) -> Option<Vec<Monitor>> {
            if !self.changes.is_empty() && self.blind > 0 {
                self.blind -= 1;
                return None;
            }
            let saved = self.saved.get(&self.set());
            let mut now = self.now.clone();
            for monitor in &mut now {
                let saved = saved.and_then(|saved| saved.iter().find(|m| m.id == monitor.id));
                monitor.saved = saved.map(|saved| saved.hz);
            }
            Some(now)
        }

        fn sleep(&mut self, duration: Duration) {
            self.waited += duration;
            let profile = if self.waited < SETTLES {
                None
            } else if self.late_profile.is_some() {
                self.late_profile.take()
            } else {
                self.next_profile.take()
            };
            if let Some(hz) = profile {
                self.pick(LEFT, hz);
            }
        }

        fn check(&mut self, _monitor: &Monitor, hz: u32) -> Result<(), i32> {
            (self.during_check)(&mut self.now);
            if hz <= self.highest {
                Ok(())
            } else {
                Err(-2)
            }
        }

        /// Windows goes by the name: the change is the monitor's that has
        /// it now, whatever the app took it for.
        fn apply(&mut self, monitor: &Monitor, hz: u32, keep: bool) -> Result<(), i32> {
            let named = self.now.iter().filter(|m| m.device == monitor.device);
            let named: Vec<&str> = named.map(|m| m.id.as_str()).collect();
            self.changes.push((named.join("+"), hz, keep));
            if keep && !self.keeps {
                return Err(-3);
            }
            for now in self.now.iter_mut().filter(|m| m.device == monitor.device) {
                now.hz = hz;
            }
            (self.side_effect)(&mut self.now);
            if keep {
                self.save();
            }
            Ok(())
        }
    }

    /// Start with the primary at `hz`, as either its own rate or a
    /// temporary one. Windows loads the slower profile late on Disable.
    fn cycle(hz: u32, saved: u32) -> (Desktop, Vec<Monitor>, Vec<Monitor>) {
        let mut windows = Desktop::new();
        windows.pick(LEFT, saved);
        windows.now[0].hz = hz;
        let before = windows.read().unwrap();
        windows.turn_on(&Rates::default(), "ipad");
        let extended = windows.read().unwrap();
        windows.turn_off();
        windows.pick(LEFT, hz);
        windows.waited = Duration::ZERO;
        windows.late_profile = Some(59);
        windows.changes.clear();
        (windows, before, extended)
    }

    #[test]
    fn a_late_drop_after_disable_is_repaired_at_the_monitors_own_rate() {
        for hz in [75, 144, 240] {
            let (mut windows, before, mut extended) = cycle(hz, hz);
            extended.reverse();
            windows.now[0].device = "renumbered".into();
            assert_eq!(windows.hz(LEFT), hz);
            after_disable(&mut windows, &before, &extended, || false);
            assert_eq!(
                windows.changes,
                [(LEFT.into(), hz, false), (LEFT.into(), hz, true)]
            );
            assert_eq!(windows.read().unwrap()[0].saved, Some(hz));
            assert_eq!(windows.hz(LEFT), hz);
            assert_eq!(windows.hz(RIGHT), 500);
        }
    }

    #[test]
    fn reconnect_preempts_the_wait_and_the_last_check_before_a_rate_change() {
        for delay in [
            Duration::ZERO,
            LOOK_EVERY * 3,
            SETTLES,
            SETTLES + LOOK_EVERY,
        ] {
            let (mut windows, before, extended) = cycle(144, 144);
            let mut elapsed = Duration::ZERO;
            after_disable(&mut windows, &before, &extended, || {
                let pending = elapsed >= delay;
                elapsed += LOOK_EVERY;
                pending
            });
            assert_eq!(windows.waited, delay);
            assert!(windows.changes.is_empty());
        }
    }

    #[test]
    fn a_temporary_high_rate_is_restored_but_never_saved() {
        let (mut windows, before, extended) = cycle(165, 60);
        after_disable(&mut windows, &before, &extended, || false);
        assert_eq!(windows.changes, [(LEFT.into(), 165, false)]);
        let now = windows.read().unwrap();
        assert_eq!((now[0].hz, now[0].saved), (165, Some(59)));
    }

    #[test]
    fn an_unconfirmed_or_changed_rate_is_left_alone_on_disable() {
        for (hz, saved, active, profile, returned) in [
            (144, 144, 120, Some(120), 60), // picked while extended
            (144, 144, 144, Some(60), 60),  // temporary while extended
            (144, 144, 144, None, 60),
            (144, 144, 144, Some(144), 165), // higher
            (144, 144, 144, Some(144), 143), // rounding
            (144, 60, 144, Some(144), 75),   // different profile
            (50, 120, 50, Some(50), 24),     // temporary lower rate
            (144, 144, 144, Some(144), 1),   // unknown rate
        ] {
            let (mut windows, before, mut extended) = cycle(hz, saved);
            extended[0].hz = active;
            extended[0].saved = profile;
            windows.late_profile = Some(returned);
            after_disable(&mut windows, &before, &extended, || false);
            assert!(windows.changes.is_empty());
        }
    }

    #[test]
    fn disable_requires_the_same_desktop_and_an_unshared_primary() {
        let changes = |modify: fn(&mut Desktop, &mut Vec<Monitor>, &mut Vec<Monitor>)| {
            let (mut windows, mut before, mut extended) = cycle(144, 144);
            modify(&mut windows, &mut before, &mut extended);
            after_disable(&mut windows, &before, &extended, || false);
            windows.changes
        };
        assert_eq!(changes(|_, b, _| b[0].saved = None), []);
        assert_eq!(
            changes(|w, b, e| {
                w.now[1].id = LEFT.into();
                b[1].id = LEFT.into();
                e[1].id = LEFT.into();
            }),
            []
        );
        assert_eq!(changes(|_, _, e| e.retain(|m| !m.ipad)), []);
        assert_eq!(changes(|_, _, e| e[1].device = LEFT.into()), []);
        assert_eq!(changes(|w, _, _| w.now[0].id = "another".into()), []);
        assert_eq!(changes(|w, _, _| w.now[0].size.0 /= 2), []);
        assert_eq!(changes(|w, _, _| w.now[1].place.0 += 1), []);
        assert_eq!(changes(|w, _, _| w.now[1].place = (0, 0)), []);
        assert_eq!(changes(|w, _, _| w.now.retain(|m| m.id == LEFT)), []);
        assert_eq!(changes(|w, _, e| w.now = e.clone()), []);
    }

    #[test]
    fn disable_leaves_a_changing_profile_or_temporary_mode_alone() {
        let (mut windows, before, extended) = cycle(144, 144);
        windows.next_profile = Some(120);
        after_disable(&mut windows, &before, &extended, || false);
        assert_eq!(windows.hz(LEFT), 120);
        assert!(windows.changes.is_empty());

        windows.now[0].hz = 50;
        after_disable(&mut windows, &before, &extended, || false);
        assert_eq!(windows.hz(LEFT), 50);
        assert!(windows.changes.is_empty());
    }

    #[test]
    fn disable_checks_support_and_undoes_unexpected_changes() {
        let (mut windows, before, extended) = cycle(144, 144);
        windows.highest = 120;
        after_disable(&mut windows, &before, &extended, || false);
        assert!(windows.changes.is_empty());
        windows.highest = 240;
        windows.side_effect = |now| now[1].place.1 ^= 1;
        after_disable(&mut windows, &before, &extended, || false);
        assert_eq!(
            windows.changes,
            [(LEFT.into(), 144, false), (LEFT.into(), 59, false)]
        );
        assert_eq!(windows.hz(LEFT), 59);
    }

    /// Windows' names for the screens, which it can give out anew.
    const ONE: &str = r"\\.\DISPLAY1";
    const TWO: &str = r"\\.\DISPLAY2";

    /// [`Desktop::new`], its monitors named as Windows names them.
    fn named() -> Desktop {
        let mut windows = Desktop::new();
        windows.now[0].device = ONE.into();
        windows.now[1].device = TWO.into();
        windows.save();
        windows
    }

    /// Windows enumerates the screens again: the two monitors swap names.
    fn swap(now: &mut [Monitor]) {
        if let [left, right, ..] = now {
            if left.device == ONE {
                std::mem::swap(&mut left.device, &mut right.device);
            }
        }
    }

    /// The monitor's name went to the other one with the temporary rate:
    /// Windows saves the rate for the monitor it was given to, and the
    /// other keeps its own.
    #[test]
    fn a_rate_is_saved_on_the_monitor_by_its_path_when_the_names_change() {
        let (mut windows, rates) = (named(), Rates::default());
        windows.side_effect = |now| swap(now);
        assert_eq!(windows.turn_on(&rates, "ipad"), given(500));
        assert_eq!((windows.hz(LEFT), windows.hz(RIGHT)), (240, 500));
        let saved = windows.saved[&windows.set()].iter().map(|m| m.hz);
        assert_eq!(saved.collect::<Vec<_>>(), [240, 500, 60]);

        let (mut windows, before, extended) = cycle(144, 144);
        windows.now[0].device = ONE.into();
        windows.now[1].device = TWO.into();
        windows.side_effect = |now| swap(now);
        after_disable(&mut windows, &before, &extended, || false);
        assert_eq!(
            windows.changes,
            [(LEFT.into(), 144, false), (LEFT.into(), 144, true)]
        );
        assert_eq!((windows.hz(LEFT), windows.hz(RIGHT)), (144, 500));
        assert_eq!(windows.read().unwrap()[0].saved, Some(144));
    }

    /// The names change and another screen moves with the rate: the rate
    /// from before goes back to the monitor that had the change.
    #[test]
    fn a_rate_is_put_back_on_the_monitor_by_its_path_when_the_names_change() {
        let (mut windows, rates) = (named(), Rates::default());
        windows.side_effect = |now| {
            swap(now);
            now[2].place.0 += 1;
        };
        let undone = [(RIGHT.into(), 500, false), (RIGHT.into(), 60, false)];
        assert_eq!(windows.turn_on(&rates, "ipad"), undone);
        assert_eq!((windows.hz(LEFT), windows.hz(RIGHT)), (240, 60));
    }

    /// Nothing is put back on a monitor that shares its screen with another
    /// since, or that someone gave another rate meanwhile.
    #[test]
    fn a_rate_is_put_back_only_where_the_monitor_still_has_it_alone() {
        let changes = |side_effect: fn(&mut Vec<Monitor>)| {
            let (mut windows, rates) = (named(), Rates::default());
            windows.side_effect = side_effect;
            let changes = windows.turn_on(&rates, "ipad");
            (changes, windows.hz(LEFT), windows.hz(RIGHT))
        };
        let first = vec![(RIGHT.to_string(), 500, false)];
        // The left one shows the right one's screen now.
        let copy = changes(|now| {
            now[0].device = now[1].device.clone();
            now[0].place = now[1].place;
        });
        assert_eq!(copy, (first.clone(), 240, 500));
        let picked = changes(|now| {
            now[1].hz = 144;
            now[2].place.0 += 1;
        });
        assert_eq!(picked, (first.clone(), 240, 144));
        let resized = changes(|now| {
            now[1].size = (1280, 720);
        });
        assert_eq!(resized, (first, 240, 500));
    }

    /// The monitors change between the read and the change: Windows' names
    /// from the latest read, and nothing on screens that came or went.
    #[test]
    fn a_change_goes_by_the_monitors_as_they_are_just_before_it() {
        let mut windows = named();
        let now = windows.read().unwrap();
        swap(&mut windows.now);
        let changed = change(&mut windows, &now, &now[1], 144, true);
        assert_eq!(changed.map(|(_, saved)| saved), Ok(true));
        assert_eq!(
            windows.changes,
            [(RIGHT.into(), 144, false), (RIGHT.into(), 144, true)]
        );
        assert_eq!((windows.hz(LEFT), windows.hz(RIGHT)), (240, 144));

        for unplug in [false, true] {
            let mut windows = named();
            let now = windows.read().unwrap();
            if unplug {
                windows.now.retain(|m| m.id == RIGHT);
            } else {
                windows.now.push(monitor("third", -1920, (1920, 1080), 60));
            }
            let changed = change(&mut windows, &now, &now[1], 144, true);
            assert_eq!(changed.err(), Some(NotChanged::Moved));
            assert_eq!(windows.changes, []);
        }
        // Two monitors that show one screen now.
        let mut windows = named();
        let now = windows.read().unwrap();
        windows.now[0].device = TWO.into();
        let changed = change(&mut windows, &now, &now[1], 144, true);
        assert_eq!(changed.err(), Some(NotChanged::Moved));
        assert_eq!(windows.changes, []);
    }

    #[test]
    fn a_name_or_rate_changed_during_validation_is_read_before_the_write() {
        let mut windows = named();
        let now = windows.read().unwrap();
        windows.during_check = |screens| swap(screens);
        assert!(change(&mut windows, &now, &now[1], 144, true).is_ok());
        assert_eq!(windows.changes, given(144));
        assert_eq!(windows.hz(LEFT), 240);

        let mut windows = named();
        let now = windows.read().unwrap();
        windows.during_check = |screens| screens[1].hz = 120;
        let changed = change(&mut windows, &now, &now[1], 144, true);
        assert_eq!(changed.err(), Some(NotChanged::Moved));
        assert!(windows.changes.is_empty());
        assert_eq!(windows.hz(RIGHT), 120);
    }

    fn given(hz: u32) -> Vec<(String, u32, bool)> {
        vec![(RIGHT.into(), hz, false), (RIGHT.into(), hz, true)]
    }

    #[test]
    fn the_rates_an_earlier_version_gave_are_remembered() {
        let old = "tests/fixtures/old/0.4.0-beta.235/changed";
        let rates = Rates::default();
        rates.open(&Path::new(env!("CARGO_MANIFEST_DIR")).join(old));
        let both = "sample screen one+sample screen two";
        assert_eq!(rates.given(both, "sample screen one"), Some(144));
        assert_eq!(rates.given(both, "sample screen two"), Some(75));
    }

    /// Windows runs the monitor at 60 Hz with the second screen. It gets its
    /// 500 back, nothing else changes, and from then on Windows has it.
    #[test]
    fn a_monitor_keeps_its_rate_with_the_second_screen_on() {
        let (mut windows, rates) = (Desktop::new(), Rates::default());
        assert_eq!(windows.turn_on(&rates, "ipad"), given(500));
        assert_eq!((windows.hz(LEFT), windows.hz(RIGHT)), (240, 500));
        windows.turn_off();
        assert_eq!(windows.hz(RIGHT), 500);
        assert_eq!(
            windows.turn_on(&rates, "ipad"),
            [],
            "no screen blinks again"
        );
        assert_eq!(windows.hz(RIGHT), 500);
    }

    /// A rate picked in Windows while the second screen is on stays, for the
    /// next times and the next runs of the app too.
    #[test]
    fn a_rate_picked_with_the_second_screen_on_stays() {
        let dir = std::env::temp_dir().join(format!("eternal-rates-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut windows = Desktop::new();
        let rates = Rates::default();
        rates.open(&dir);
        windows.turn_on(&rates, "ipad");
        windows.pick(RIGHT, 120);
        windows.turn_off();
        assert_eq!(windows.hz(RIGHT), 500, "alone, it has its own");
        assert_eq!(windows.turn_on(&rates, "ipad"), []);
        assert_eq!(windows.hz(RIGHT), 120);
        windows.turn_off();

        assert!(rates.flush(Duration::from_secs(10)));
        let next_run = Rates::default();
        next_run.open(&dir);
        assert_eq!(windows.turn_on(&next_run, "ipad"), []);
        assert_eq!(windows.hz(RIGHT), 120);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// So does one picked where Windows had kept the rate by itself.
    #[test]
    fn a_rate_picked_where_nothing_had_to_be_put_back_stays() {
        let (mut windows, rates) = (Desktop::new(), Rates::default());
        windows.turn_on(&rates, "ipad");
        assert_eq!(windows.hz(LEFT), 240);
        windows.pick(LEFT, 60);
        windows.turn_off();
        assert_eq!(windows.turn_on(&rates, "ipad"), []);
        assert_eq!(windows.hz(LEFT), 60);
    }

    /// A new rate without the second screen is a new choice, and another set
    /// of screens has an arrangement of its own.
    #[test]
    fn a_new_rate_or_another_set_of_screens_starts_over() {
        let (mut windows, rates) = (Desktop::new(), Rates::default());
        windows.turn_on(&rates, "ipad");
        windows.turn_off();
        windows.pick(RIGHT, 240);
        assert_eq!(windows.turn_on(&rates, "ipad"), given(240));
        windows.turn_off();
        assert_eq!(windows.turn_on(&rates, "ipad on another port"), given(240));
    }

    /// Only the rate, and only where the rest is as before: a monitor with
    /// another size, one that shares its screen, and one that is new are
    /// left alone, and so is a difference in rounding.
    #[test]
    fn monitors_that_are_not_as_before_are_left_alone() {
        let changes = |change: fn(&mut Monitor)| {
            let mut windows = Desktop::new();
            let before = windows.now.clone();
            windows.now[1].hz = 60;
            change(&mut windows.now[1]);
            windows.now.push(monitor("ipad", 5360, (1668, 2420), 60));
            put_back(&mut windows, &Rates::default(), &before);
            windows.changes
        };
        assert_eq!(changes(|_| {}), given(500));
        assert_eq!(changes(|monitor| monitor.size = (1280, 720)), []);
        assert_eq!(changes(|monitor| monitor.device = LEFT.into()), []);
        assert_eq!(changes(|monitor| monitor.id = "new".into()), []);
        assert_eq!(changes(|monitor| monitor.hz = 499), []);

        // Windows named no rate for it before.
        for hz in [0, 1] {
            let mut windows = Desktop::new();
            let mut before = windows.now.clone();
            before[1].hz = hz;
            before[1].saved = Some(hz);
            windows.now[1].hz = 60;
            put_back(&mut windows, &Rates::default(), &before);
            assert_eq!(windows.changes, []);
        }
    }

    /// Windows won't run it at that rate with the second screen on: nothing
    /// changes, and the next start asks again.
    #[test]
    fn a_rate_windows_refuses_changes_nothing() {
        let (mut windows, rates) = (Desktop::new(), Rates::default());
        windows.highest = 144;
        assert_eq!(windows.turn_on(&rates, "ipad"), []);
        assert_eq!(windows.hz(RIGHT), 60);
        windows.turn_off();
        windows.highest = 500;
        assert_eq!(windows.turn_on(&rates, "ipad"), given(500));
    }

    /// The change moved another screen: the rate from before is put back,
    /// and the screen doesn't blink for it at every start.
    #[test]
    fn a_change_that_does_more_than_the_rate_is_undone() {
        let (mut windows, rates) = (Desktop::new(), Rates::default());
        windows.side_effect = |now| {
            if now[1].hz == 500 {
                now[0].size = (1920, 1080);
            }
        };
        let undone = [(RIGHT.into(), 500, false), (RIGHT.into(), 60, false)];
        assert_eq!(windows.turn_on(&rates, "ipad"), undone);
        assert_eq!(windows.hz(RIGHT), 60);
        windows.turn_off();
        assert_eq!(windows.turn_on(&rates, "ipad"), []);
    }

    /// Another monitor wakes while the rate changes: it stays on, and
    /// nothing is saved for screens the rates weren't read for.
    #[test]
    fn a_monitor_that_wakes_during_the_change_stays_on() {
        let (mut windows, rates) = (Desktop::new(), Rates::default());
        windows.side_effect = |now| {
            if now.len() == 3 {
                now.push(monitor("third", -1920, (1920, 1080), 60));
            }
        };
        let undone = [(RIGHT.into(), 500, false), (RIGHT.into(), 60, false)];
        assert_eq!(windows.turn_on(&rates, "ipad"), undone);
        assert!(windows.set().contains(&"third".to_string()));
        assert!(!windows.saved.contains_key(&windows.set()));
    }

    /// A film player runs the monitor at 24 Hz for now when the second
    /// screen comes on: that is not a rate to keep, and the monitor has its
    /// own back once the film is over.
    #[test]
    fn a_rate_that_is_only_there_for_now_is_left_alone() {
        for seen_before in [true, false] {
            let (mut windows, rates) = (Desktop::new(), Rates::default());
            if seen_before {
                windows.turn_on(&rates, "ipad");
                windows.turn_off();
            }
            windows.now[1].hz = 24;
            assert_eq!(windows.turn_on(&rates, "ipad"), []);
            let kept = if seen_before { 500 } else { 60 };
            assert_eq!(windows.saved[&windows.set()][1].hz, kept);
            windows.turn_off();
            let given = if seen_before { vec![] } else { given(500) };
            assert_eq!(windows.turn_on(&rates, "ipad"), given);
            assert_eq!(windows.hz(RIGHT), 500);
        }
        // Windows can't say, or names no rate: as if it were its own.
        for saved in [None, Some(0), Some(1), Some(499)] {
            let monitor = Monitor {
                saved,
                ..monitor(RIGHT, 0, (1920, 1080), 500)
            };
            assert!(!monitor.passing(), "{saved:?}");
        }
    }

    /// A monitor can be missing for a moment after its change of rate.
    #[test]
    fn a_monitor_has_a_moment_to_come_back() {
        let (mut windows, rates) = (Desktop::new(), Rates::default());
        windows.blind = 10;
        assert_eq!(windows.turn_on(&rates, "ipad"), given(500));
        assert_eq!(windows.hz(RIGHT), 500);
        // Never back: without a read, no name is known to be its own.
        let (mut windows, rates) = (Desktop::new(), Rates::default());
        windows.blind = 100;
        assert_eq!(
            windows.turn_on(&rates, "ipad"),
            [(RIGHT.into(), 500, false)]
        );
        assert_eq!(windows.hz(LEFT), 240);
    }

    /// Not saved, it starts at 60 Hz again, and gets its rate again.
    #[test]
    fn a_rate_windows_does_not_save_is_put_back_each_time() {
        let (mut windows, rates) = (Desktop::new(), Rates::default());
        windows.keeps = false;
        for _ in 0..2 {
            assert_eq!(windows.turn_on(&rates, "ipad"), given(500));
            assert_eq!(windows.hz(RIGHT), 500);
            windows.turn_off();
        }
    }
}
