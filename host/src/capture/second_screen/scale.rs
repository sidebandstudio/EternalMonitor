//! Windows' scale of the second screen: set after its mode for a text size
//! at the iPad's own pixels (`crate::sharp_text`), and put back to what it
//! was before the app's first change, before the display is turned off or
//! when an iPad doesn't need one. All iPads look like the same monitor to
//! Windows, so it keeps one scale for them all.
//!
//! A scale someone sets in Windows' display settings meanwhile stays, and is
//! that iPad's from then on.

use super::*;
use crate::capture::{Scale, Wanted};
use crate::display_scale::Scales;
use crate::vdd_settings::TextSize;

/// How often [`watch`] looks while the display is on.
#[cfg(any(windows, test, debug_assertions))]
pub(super) const LOOK_EVERY: Duration = Duration::from_secs(1);
/// How long Windows may take for a scale.
#[cfg(any(windows, test, debug_assertions))]
const TAKES: Duration = Duration::from_millis(500);

/// The scale as last seen, at the display's `size` then.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Live {
    pub size: (u32, u32),
    pub now: u32,
    /// The three text sizes at that size.
    pub three: Option<[u32; 3]>,
}

impl Live {
    fn of(size: (u32, u32), scales: &Scales) -> Self {
        Self {
            size,
            now: scales.now,
            three: scales.text_sizes(size),
        }
    }

    pub fn text(&self) -> Option<TextSize> {
        let at = self.three?.iter().position(|scale| *scale == self.now)?;
        Some(TextSize::ALL[at])
    }
}

#[derive(Debug, Default)]
pub(crate) struct Held {
    /// The display and the step along Windows' scales it had before the
    /// app's first change.
    found: Option<(String, i32)>,
    /// What the display was last brought to, and its scale then.
    settled: Option<(Wanted, u32)>,
    /// Another scale, seen once.
    seen: Option<u32>,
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
) -> bool {
    if !shared.sharp_text.is_on() {
        return true;
    }
    shared.sharp_text.begin();
    let name = &output.device_name;
    let size = (output.width, output.height);
    // A mode Windows refused, or changed back.
    let there = wanted.filter(|wanted| (wanted.mode.width, wanted.mode.height) == size);
    let scale = there.map_or(Scale::Leave, |wanted| wanted.scale);
    if scale == Scale::Leave {
        put_back(shared, driver);
    }
    let scales = driver
        .scales(name)
        .filter(|(at, _)| *at == size)
        .map(|(_, scales)| scales);
    let percent = match scale {
        Scale::Leave => None,
        Scale::Text(text) => {
            let three = scales.as_ref().and_then(|scales| scales.text_sizes(size));
            let Some(three) = three else {
                warn!(?size, ?scales, "Windows has no scales for the text sizes");
                shared.sharp_text.refused(size);
                return false;
            };
            Some(three[text as usize])
        }
        Scale::Percent(percent) => scales.as_ref().and_then(|scales| scales.most(percent)),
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
        if !set && matches!(scale, Scale::Text(_)) {
            shared.sharp_text.refused(size);
            return false;
        }
    }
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
        let read = driver.scales(name).filter(|(at, _)| *at == size);
        read.map(|(_, scales)| scales)
    };
    let mut live = shared.vdd_live.lock();
    if live.held.found.as_ref().is_none_or(|(on, _)| on != name) {
        live.held.found = Some((name.to_string(), found));
    }
    drop(live);
    if !driver.set_scale(name, step) {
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

/// The scale Windows had before the app's first change.
#[cfg(any(windows, test, debug_assertions))]
pub(super) fn put_back(shared: &SharedControl, driver: &impl Driver) {
    let found = {
        let mut live = shared.vdd_live.lock();
        live.held.settled = None;
        live.held.found.take()
    };
    if let Some((name, step)) = found {
        let done = driver.set_scale(&name, step);
        info!(step, done, "Put the second screen's scale back");
    }
}

/// Every [`LOOK_EVERY`] while the display is on. A scale set in Windows'
/// display settings is kept for the iPad. The display is settled again when
/// the text sizes no longer fit this PC as they did, or fit again.
#[cfg(any(windows, test, debug_assertions))]
pub(super) fn watch(shared: &SharedControl, driver: &impl Driver) {
    if !shared.sharp_text.is_on()
        || !streaming_on_it(shared)
        || shared.second_screen.lock().desktop_away()
    {
        return;
    }
    let settled = shared.vdd_live.lock().held.settled;
    let name = shared.vdd_output.lock().clone();
    let (Some((settled, percent)), Some(name)) = (settled, name) else {
        return;
    };
    let size = (settled.mode.width, settled.mode.height);
    // Another size, set in Windows or by a game: its own scale, not ours.
    let Some((_, scales)) = driver.scales(&name).filter(|(at, _)| *at == size) else {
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
        if by_hand {
            live.held.found = None;
        }
    }
    if by_hand {
        keep(shared, size, &scales);
    }
    let Some(wanted) = crate::capture::wanted_with_scale(shared) else {
        return;
    };
    let mut again = by_hand || wanted != settled;
    if !again && matches!(wanted.scale, Scale::Text(_)) {
        let (fps, planned) = (shared.effective_fps(), shared.planned_fps());
        again = shared.sharp_text.look(size, fps, planned, driver.now());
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
