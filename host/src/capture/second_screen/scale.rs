//! Windows' scale of the second screen: set after its mode for a text size
//! at the iPad's own pixels (`crate::sharp_text`), and put back to what it
//! was before the app's first change, before the display is turned off or
//! when an iPad doesn't need one. All iPads look like the same monitor to
//! Windows, so it keeps one scale for them all.
//!
//! A scale someone sets in Windows' display settings meanwhile stays, and is
//! that iPad's from then on.
//!
//! Windows doesn't say who set a scale. So the app notes its own on disk
//! before it sets it, and puts back only a display that still has exactly
//! that one. The note outlives an app that is ended by force: the next run
//! finds it as soon as it has the display on.

#[cfg(any(windows, test, debug_assertions))]
use std::path::PathBuf;

#[cfg(any(windows, test, debug_assertions))]
use serde::{Deserialize, Serialize};

use super::*;
#[cfg(any(windows, test, debug_assertions))]
use crate::capture::Scale;
use crate::capture::Wanted;
use crate::display_scale::Scales;
use crate::vdd_settings::TextSize;

/// How often [`watch`] looks while the display is on.
#[cfg(any(windows, test, debug_assertions))]
pub(super) const LOOK_EVERY: Duration = Duration::from_secs(1);
/// How long Windows may take for a scale, or to say which it has.
#[cfg(any(windows, test, debug_assertions))]
const TAKES: Duration = Duration::from_millis(500);

/// What Bigger text was on the Duo's outer screen in earlier versions, which
/// had half as many pixels each way for it.
#[cfg(any(windows, test, debug_assertions))]
const BIGGER_BEFORE: u32 = 200;

/// The scale as last seen, at the display's `size` then.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Live {
    pub size: (u32, u32),
    pub now: u32,
    /// The three text sizes at that size.
    pub three: Option<[u32; 3]>,
}

impl Live {
    pub(crate) fn of(size: (u32, u32), scales: &Scales) -> Self {
        Self {
            size,
            now: scales.now,
            three: scales.text_sizes(size),
        }
    }

    /// The text size it looks like: anything below Normal has more room.
    pub fn text(&self) -> TextSize {
        match self.three {
            Some([_, normal, bigger]) if self.now >= normal => {
                let up = f64::from(self.now) / f64::from(normal);
                if up * up < f64::from(bigger) / f64::from(normal) {
                    TextSize::Normal
                } else {
                    TextSize::Bigger
                }
            }
            _ => TextSize::MoreRoom,
        }
    }
}

/// In the app data folder: [`Own`], while the display has the app's scale.
#[cfg(any(windows, test))]
pub(super) const RECORD: &str = "vdd-scale.json";

/// The app's own scale, in steps along Windows' scales.
#[cfg(any(windows, test, debug_assertions))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Own {
    /// What the display had before the app's first change.
    before: i32,
    /// What the app set last.
    set: i32,
}

#[derive(Debug, Default)]
pub(crate) struct Held {
    /// With the display it was set on. None: in an earlier run, or that
    /// display went away.
    #[cfg(any(windows, test, debug_assertions))]
    own: Option<(Option<String>, Own)>,
    #[cfg(any(windows, test, debug_assertions))]
    record: Option<PathBuf>,
    /// What the display was last brought to, and its scale then.
    settled: Option<(Wanted, u32)>,
    /// Another scale, seen once.
    #[cfg(any(windows, test, debug_assertions))]
    seen: Option<u32>,
}

/// From now on, with what an earlier run left in `dir`.
#[cfg(any(windows, test))]
pub(super) fn open(shared: &SharedControl, dir: &std::path::Path) {
    let path = dir.join(RECORD);
    let left = std::fs::read_to_string(&path).ok();
    let left = left.and_then(|text| serde_json::from_str(&text).ok());
    let mut live = shared.vdd_live.lock();
    live.held.own = left.map(|own| (None, own));
    live.held.record = Some(path);
}

/// Notes the app's own scale, or that it has none, before Windows is asked
/// for it: ended in between, the app finds another scale than its own, and
/// leaves it.
#[cfg(any(windows, test, debug_assertions))]
fn note(shared: &SharedControl, own: Option<(String, Own)>) {
    let mut live = shared.vdd_live.lock();
    live.held.own = own.clone().map(|(display, own)| (Some(display), own));
    let record = live.held.record.clone();
    drop(live);
    let Some(path) = record else {
        return;
    };
    let written = match own {
        Some((_, own)) => serde_json::to_string(&own)
            .map_err(std::io::Error::other)
            .and_then(|text| crate::vdd_settings::write_record(&path, &text)),
        None => match std::fs::remove_file(&path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        },
    };
    if let Err(error) = written {
        warn!(%error, "Could not note the second screen's scale");
    }
}

/// Whether the display still has the scale the app set.
#[cfg(any(windows, test, debug_assertions))]
fn is_ours(scales: &Scales, own: Own) -> bool {
    scales.step_now() == Some(scales.nearest(own.set))
}

/// Windows' scales of `name`, looked up again as the virtual display's own
/// name: Windows can give it to one of the PC's monitors at any change of
/// the desktop, which may even have the same scale, and a screen shown on
/// two displays shares its scale. None then, as when Windows can't say.
#[cfg(any(windows, test, debug_assertions))]
fn scales_of(driver: &impl Driver, name: &str) -> Option<Scales> {
    super::own_output(driver, &driver.outputs(), name)?;
    driver.scales(name).map(|(_, scales)| scales)
}

/// The display is on again, or for the first time in this run: a scale left
/// on it is the app's own or someone's.
#[cfg(any(windows, test, debug_assertions))]
fn recognise(shared: &SharedControl, name: &str, scales: &Scales) {
    let own = shared.vdd_live.lock().held.own.clone();
    let Some((_, own)) = own.filter(|(on, _)| on.as_deref() != Some(name)) else {
        return;
    };
    let ours = is_ours(scales, own);
    info!(
        ?own,
        scale = scales.now,
        ours,
        "Second screen scale from before"
    );
    if ours {
        shared.vdd_live.lock().held.own = Some((Some(name.to_string()), own));
    } else {
        note(shared, None);
    }
}

/// Whether the display was last brought to the scale wanted now, or can't
/// be.
pub(crate) fn stands(shared: &SharedControl) -> bool {
    let settled = shared.vdd_live.lock().held.settled;
    let Some((settled, _)) = settled else {
        return true;
    };
    let wanted = crate::capture::wanted_with_scale(shared);
    wanted.is_none_or(|wanted| wanted.scale == settled.scale)
}

/// The mode of `output` is set, for `wanted`: now its scale. False when
/// Windows can't do that text size here, and the smaller sizes have to.
#[cfg(any(windows, test, debug_assertions))]
pub(super) fn apply(
    shared: &SharedControl,
    driver: &impl Driver,
    output: &OutputInfo,
    wanted: Option<Wanted>,
    was_away: bool,
) -> bool {
    if !shared.sharp_text.is_on() {
        return true;
    }
    shared.sharp_text.begin();
    shared.sharp_text.stands(None);
    let name = &output.device_name;
    let size = (output.width, output.height);
    // Windows can refuse anything while the PC is locked.
    let away = || was_away || shared.second_screen.lock().desktop_away();
    // A mode Windows refused, or changed back.
    let there = wanted.filter(|wanted| (wanted.mode.width, wanted.mode.height) == size);
    let scale = there.map_or(Scale::Leave, |wanted| wanted.scale);
    let read = || {
        let scales = driver.scales(name).filter(|(at, _)| *at == size);
        scales.map(|(_, scales)| scales)
    };
    let mut scales = read();
    let until = driver.now() + TAKES;
    while scales.is_none() && scale != Scale::Leave && driver.now() < until {
        driver.sleep(Duration::from_millis(50));
        scales = read();
    }
    if let Some(scales) = &scales {
        recognise(shared, name, scales);
    }
    if scale == Scale::Leave {
        put_back(shared, driver);
        scales = read();
    }
    let percent = match scale {
        Scale::Leave => None,
        Scale::Text(_) | Scale::DuoBigger => {
            let Some(scales) = &scales else {
                let away = away();
                warn!(?size, away, "Windows doesn't say which scales it has");
                shared.sharp_text.refused(size, away);
                return false;
            };
            let Some(three) = scales.text_sizes(size) else {
                warn!(?size, ?scales, "Windows has no scales for the text sizes");
                shared.sharp_text.too_few(size);
                return false;
            };
            match scale {
                Scale::Text(text) => Some(three[text as usize]),
                _ => scales.most(BIGGER_BEFORE).max(Some(three[2])),
            }
        }
        Scale::Percent(percent) => {
            if scales.is_none() && away() {
                shared.sharp_text.refused(size, true);
            }
            scales.as_ref().and_then(|scales| scales.most(percent))
        }
    };
    let mut now = scales;
    if let (Some(percent), Some(scales)) = (percent, now.clone()) {
        now = set(shared, driver, name, size, &scales, percent);
        let set = now.as_ref().is_some_and(|scales| scales.now == percent);
        info!(
            ?size,
            before = scales.now,
            scale = percent,
            recommended = scales.recommended,
            set,
            "Second screen scale"
        );
        if set {
            shared.sharp_text.taken(size);
        } else if scale.is_text() {
            // It may still come: nobody else set one in this moment.
            let own = shared.vdd_live.lock().held.own.clone();
            if let Some((_, own)) = own {
                if !bring_back(shared, driver, name, own) {
                    let now = scales_of(driver, name).and_then(|now| now.step_now());
                    let set = now.unwrap_or(own.set);
                    note(shared, Some((name.to_string(), Own { set, ..own })));
                }
            }
            shared.sharp_text.refused(size, away());
            return false;
        } else if away() {
            shared.sharp_text.refused(size, true);
        }
    }
    shared.sharp_text.stands(scale.is_text().then_some(size));
    let mut live = shared.vdd_live.lock();
    live.scale = now.as_ref().map(|scales| Live::of(size, scales));
    live.held.settled = there.zip(now.map(|scales| scales.now));
    live.held.seen = None;
    true
}

/// Sets `percent`, unless it is there already. The scales as they are then.
#[cfg(any(windows, test, debug_assertions))]
fn set(
    shared: &SharedControl,
    driver: &impl Driver,
    name: &str,
    size: (u32, u32),
    before: &Scales,
    percent: u32,
) -> Option<Scales> {
    if before.now == percent {
        return Some(before.clone());
    }
    let (step, found) = (before.step(percent)?, before.step_now()?);
    let now = || {
        super::own_output(driver, &driver.outputs(), name)?;
        let read = driver.scales(name).filter(|(at, _)| *at == size);
        read.map(|(_, scales)| scales)
    };
    if now().as_ref() != Some(before) {
        return None;
    }
    let earlier = shared.vdd_live.lock().held.own.clone();
    let before = earlier.as_ref().map_or(found, |(_, own)| own.before);
    let own = Own { before, set: step };
    note(shared, Some((name.to_string(), own)));
    if !driver.set_scale(name, step) {
        // The display still has what was noted for it.
        note(shared, earlier.map(|(_, own)| (name.to_string(), own)));
        return now();
    }
    let until = driver.now() + TAKES;
    loop {
        let now = now();
        if now.as_ref().is_some_and(|scales| scales.now == percent) || driver.now() >= until {
            return now;
        }
        driver.sleep(Duration::from_millis(50));
    }
}

/// Whether the display `name` has the scale from before the app's first
/// change again. The note stays until it does, and until the name is seen
/// as the virtual display's own before and after Windows is asked.
#[cfg(any(windows, test, debug_assertions))]
fn bring_back(shared: &SharedControl, driver: &impl Driver, name: &str, own: Own) -> bool {
    if super::own_output(driver, &driver.outputs(), name).is_none()
        || !driver.set_scale(name, own.before)
    {
        return false;
    }
    let is_back = || {
        let now = scales_of(driver, name);
        now.is_some_and(|now| now.step_now() == Some(now.nearest(own.before)))
    };
    let until = driver.now() + TAKES;
    while !is_back() {
        if driver.now() >= until {
            return false;
        }
        driver.sleep(Duration::from_millis(50));
    }
    note(shared, None);
    true
}

/// The scale Windows had before the app's first change, unless someone set
/// another since. Kept for the next time when the display can't take it.
#[cfg(any(windows, test, debug_assertions))]
pub(super) fn put_back(shared: &SharedControl, driver: &impl Driver) {
    let own = {
        let mut live = shared.vdd_live.lock();
        live.held.settled = None;
        live.held.own.clone()
    };
    let Some((Some(name), own)) = own else {
        return;
    };
    // Unknown where the name isn't the virtual display's alone now: kept for
    // when the display is found again (`recognise`).
    let ours = scales_of(driver, &name).map(|now| is_ours(&now, own));
    let done = ours == Some(true) && bring_back(shared, driver, &name, own);
    info!(
        step = own.before,
        ?ours,
        done,
        "Put the second screen's scale back"
    );
    if ours == Some(false) {
        note(shared, None);
    } else if !done {
        shared.vdd_live.lock().held.own = Some((None, own));
    }
}

/// Every [`LOOK_EVERY`] while the display is on. A scale set in Windows'
/// display settings is kept for the iPad. The display is settled again when
/// the text sizes no longer fit this PC as they did, or fit again.
#[cfg(any(windows, test, debug_assertions))]
pub(super) fn watch(shared: &SharedControl, driver: &impl Driver) {
    if !shared.sharp_text.is_on() || !streaming_on_it(shared) {
        return;
    }
    if shared.second_screen.lock().desktop_away() {
        shared.sharp_text.stands(None);
        return;
    }
    if shared.sharp_text.desktop_is_back() {
        info!("The desktop is back — trying the second screen's scale again");
        settle_again(shared);
        return;
    }
    let settled = shared.vdd_live.lock().held.settled;
    let name = shared.vdd_output.lock().clone();
    let (Some((settled, percent)), Some(name)) = (settled, name) else {
        return;
    };
    let size = (settled.mode.width, settled.mode.height);
    // Another size, set in Windows or by a game: its own scale, not ours, and
    // no size to give up for Smoother.
    let scales = driver.scales(&name).filter(|(at, _)| *at == size);
    let text = settled.scale.is_text() && scales.is_some();
    shared.sharp_text.stands(text.then_some(size));
    let Some((_, scales)) = scales else {
        return;
    };
    let mut by_hand = false;
    {
        let mut live = shared.vdd_live.lock();
        live.scale = Some(Live::of(size, &scales));
        // Seen twice: not on its way.
        let seen = live.held.seen.take();
        if scales.now != percent {
            by_hand = settled.scale != Scale::Leave && seen == Some(scales.now);
            live.held.seen = (!by_hand).then_some(scales.now);
        }
    }
    if by_hand {
        note(shared, None);
        keep(shared, size, &scales);
    }
    let Some(wanted) = crate::capture::wanted_with_scale(shared) else {
        return;
    };
    let mut again = by_hand || wanted != settled;
    if !again {
        let (fps, planned) = (shared.effective_fps(), shared.planned_fps());
        again = shared.sharp_text.look(fps, planned, driver.now());
    }
    if again {
        settle_again(shared);
    }
}

/// The scale set in Windows' display settings is the connected iPad's now.
#[cfg(any(windows, test, debug_assertions))]
fn keep(shared: &SharedControl, size: (u32, u32), scales: &Scales) {
    let Some((device, modes)) = crate::capture::connected_vdd_modes(shared) else {
        return;
    };
    let mut memory = shared.vdd_resolutions.lock();
    if memory.keep_scale(device, &modes, scales.now, scales.text_sizes(size)) {
        memory.save();
        info!(
            scale = scales.now,
            "Second screen scale set in Windows, kept for this iPad"
        );
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};

    use super::*;
    use crate::vdd_snapshot::ActivePath;

    /// Windows' names for the screens, which it can give out anew.
    const ONE: &str = r"\\.\DISPLAY1";
    const TWO: &str = r"\\.\DISPLAY2";
    const THREE: &str = r"\\.\DISPLAY3";
    /// Windows had step 1, the app set step 2.
    const NOTED: Own = Own { before: 1, set: 2 };

    struct Display {
        name: &'static str,
        virtual_display: bool,
        step: i32,
    }

    /// Windows with the PC's monitor, the primary, and the virtual display
    /// beside it.
    struct Desktop {
        displays: RefCell<Vec<Display>>,
        /// The virtual display's screen is shown on another display too.
        copied: Cell<bool>,
        takes_scales: Cell<bool>,
        /// Windows names the screens again when it takes a scale.
        renames: Cell<bool>,
        /// Each scale asked for, and whether the virtual display had the name.
        asked: RefCell<Vec<(bool, i32)>>,
        start: Instant,
        elapsed: Cell<Duration>,
    }

    impl Desktop {
        /// The PC's monitor at `step`, the virtual display at the app's.
        fn new(step: i32) -> Self {
            let display = |name, virtual_display, step| Display {
                name,
                virtual_display,
                step,
            };
            Self {
                displays: RefCell::new(vec![display(ONE, false, step), display(TWO, true, 2)]),
                copied: Cell::new(false),
                takes_scales: Cell::new(true),
                renames: Cell::new(false),
                asked: RefCell::new(Vec::new()),
                start: Instant::now(),
                elapsed: Cell::new(Duration::ZERO),
            }
        }

        /// The PC's monitor has the virtual display's name now.
        fn rename(&self) {
            let mut displays = self.displays.borrow_mut();
            (displays[0].name, displays[1].name) = (TWO, THREE);
        }

        fn step(&self, virtual_display: bool) -> i32 {
            let displays = self.displays.borrow();
            let display = displays
                .iter()
                .find(|d| d.virtual_display == virtual_display);
            display.unwrap().step
        }
    }

    impl Driver for Desktop {
        fn outputs(&self) -> Vec<OutputInfo> {
            let displays = self.displays.borrow();
            let output = |(at, display): (usize, &Display)| OutputInfo {
                adapter_index: 0,
                output_index: at as u32,
                device_name: display.name.to_string(),
                width: 2266,
                height: 1488,
                left: at as i32 * 3000,
                top: 0,
                is_primary: at == 0,
                adapter_name: "Test GPU".to_string(),
                adapter_id: (0, 1),
            };
            displays.iter().enumerate().map(output).collect()
        }

        fn active_paths(&self) -> Option<Vec<ActivePath>> {
            let outputs = self.outputs();
            let displays = self.displays.borrow();
            let mut paths: Vec<_> = outputs
                .iter()
                .zip(displays.iter())
                .map(|(output, display)| ActivePath {
                    source: output.device_name.clone(),
                    virtual_display: display.virtual_display,
                    position: (output.left, output.top),
                })
                .collect();
            if self.copied.get() {
                let copy = paths[1].clone();
                paths.push(ActivePath {
                    position: (9000, 0),
                    ..copy
                });
            }
            Some(paths)
        }

        fn scales(&self, name: &str) -> Option<((u32, u32), Scales)> {
            let displays = self.displays.borrow();
            let display = displays.iter().find(|d| d.name == name)?;
            Some(((2266, 1488), Scales::from_steps(0, display.step, 4)?))
        }

        fn set_scale(&self, name: &str, step: i32) -> bool {
            let mut displays = self.displays.borrow_mut();
            let Some(display) = displays.iter_mut().find(|d| d.name == name) else {
                return false;
            };
            let virtual_display = display.virtual_display;
            self.asked.borrow_mut().push((virtual_display, step));
            if !self.takes_scales.get() {
                return false;
            }
            display.step = step;
            drop(displays);
            if self.renames.get() {
                self.rename();
            }
            true
        }

        fn prepare(&self, _outputs: &[OutputInfo]) {}

        fn set_enabled(&self, _enabled: bool) -> bool {
            true
        }

        fn now(&self) -> Instant {
            self.start + self.elapsed.get()
        }

        fn sleep(&self, duration: Duration) {
            self.elapsed.set(self.elapsed.get() + duration);
        }
    }

    /// The app noted its scale on the virtual display, named `TWO` then.
    fn noted() -> SharedControl {
        let shared = SharedControl::new(0, 8_000_000);
        shared.vdd_live.lock().held.own = Some((Some(TWO.to_string()), NOTED));
        shared
    }

    fn own(shared: &SharedControl) -> Option<(Option<String>, Own)> {
        shared.vdd_live.lock().held.own.clone()
    }

    #[test]
    fn the_virtual_display_has_its_scale_back() {
        let (shared, windows) = (noted(), Desktop::new(2));
        put_back(&shared, &windows);
        assert_eq!(*windows.asked.borrow(), [(true, 1)]);
        assert_eq!((windows.step(true), windows.step(false)), (1, 2));
        assert_eq!(own(&shared), None);
    }

    #[test]
    fn a_name_reassigned_before_the_first_scale_change_is_left_alone() {
        let shared = SharedControl::new(0, 8_000_000);
        let windows = Desktop::new(2);
        let (size, scales) = windows.scales(TWO).unwrap();
        windows.rename();
        assert!(set(&shared, &windows, TWO, size, &scales, 125).is_none());
        assert!(windows.asked.borrow().is_empty());
        assert_eq!(own(&shared), None);
    }

    /// Windows gave the noted name to the PC's monitor, at the app's step
    /// too: its scale is the monitor's own, and the note waits for the
    /// virtual display under its new name.
    #[test]
    fn a_monitor_given_the_name_keeps_its_scale_at_the_same_step() {
        let (shared, windows) = (noted(), Desktop::new(2));
        windows.rename();
        put_back(&shared, &windows);
        assert!(!bring_back(&shared, &windows, TWO, NOTED));
        assert!(windows.asked.borrow().is_empty());
        assert_eq!(own(&shared), Some((None, NOTED)));

        let (_, scales) = windows.scales(THREE).unwrap();
        recognise(&shared, THREE, &scales);
        put_back(&shared, &windows);
        assert_eq!(*windows.asked.borrow(), [(true, 1)]);
        assert_eq!((windows.step(true), windows.step(false)), (1, 2));
        assert_eq!(own(&shared), None);
    }

    /// The virtual display's screen is shown on another display too.
    #[test]
    fn a_copied_screen_keeps_its_scale() {
        let (shared, windows) = (noted(), Desktop::new(0));
        windows.copied.set(true);
        put_back(&shared, &windows);
        assert!(!bring_back(&shared, &windows, TWO, NOTED));
        assert!(windows.asked.borrow().is_empty());
        assert_eq!(own(&shared), Some((None, NOTED)));
    }

    /// Windows refuses the scale from before, or takes it and names the
    /// screens again: the note stays until the display is seen with it.
    #[test]
    fn the_note_stays_until_the_display_is_seen_with_its_scale() {
        for renames in [false, true] {
            let (shared, windows) = (noted(), Desktop::new(0));
            windows.takes_scales.set(renames);
            windows.renames.set(renames);
            put_back(&shared, &windows);
            assert_eq!(*windows.asked.borrow(), [(true, 1)], "{renames}");
            assert_eq!(windows.step(false), 0, "{renames}");
            assert_eq!(own(&shared), Some((None, NOTED)), "{renames}");

            let name = if renames { THREE } else { TWO };
            let (_, scales) = windows.scales(name).unwrap();
            recognise(&shared, name, &scales);
            put_back(&shared, &windows);
            let asked: &[_] = if renames {
                &[(true, 1)]
            } else {
                &[(true, 1); 2]
            };
            assert_eq!(*windows.asked.borrow(), asked, "{renames}");
            assert_eq!(own(&shared), Some((None, NOTED)).filter(|_| !renames));
        }
    }
}
