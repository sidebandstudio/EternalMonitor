//! Mutter creates a virtual monitor when PipeWire starts consuming a stream.
//! Move only that monitor. A temporary display configuration keeps the
//! user's saved layout intact, including clones, rotation and fractional scale.

use super::{
    layout::{Display, Layout, Panel},
    Error,
};
use crate::{arrangement::Side, input::CaptureGeometry};
use gio::glib::{variant::ToVariant, Variant};
use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
    rc::Rc,
    time::{Duration, Instant},
};

const BUS: &str = "org.gnome.Mutter.DisplayConfig";
const PATH: &str = "/org/gnome/Mutter/DisplayConfig";
const TEMPORARY: u32 = 1;
const LOGICAL: u32 = 2;
// A layout change and the first read after it both wait on the shell's
// compositor thread. An Apply can succeed after a client-side timeout.
// Allow a slow frame here, never replay the operation with a stale serial.
const DISPLAY_CALL_MS: i32 = 5_000;
pub(super) const MODE_CHANGE_LIMIT: Duration = Duration::from_secs(12);
type Properties = HashMap<String, Variant>;
type Spec = (String, String, String, String);
type Mode = (String, i32, i32, f64, f64, Vec<f64>, Properties);
type Monitor = (Spec, Vec<Mode>, Properties);
type Group = (i32, i32, f64, u32, bool, Vec<Spec>, Properties);
type State = (u32, Vec<Monitor>, Vec<Group>, Properties);
type ModeChoice = (String, String, Properties);
type Placement = (i32, i32, f64, u32, bool, Vec<ModeChoice>);

// Up through Mutter 49, updating crtc-mode also queued a second
// configuration on the native backend's idle loop. Mutter 50 replaces
// the mode list and reloads once. Keep the longer guard if the desktop
// cannot identify itself. The ScreenCast API version is 4 on both.
fn expected_changes(version: Option<&str>) -> u8 {
    match version.and_then(|s| s.split('.').next()?.parse::<u32>().ok()) {
        Some(50..) => 1,
        _ => 2,
    }
}

fn shell_version(bus: &gio::DBusConnection) -> Option<String> {
    let result = bus
        .call_sync(
            Some("org.gnome.Shell"),
            "/org/gnome/Shell",
            "org.freedesktop.DBus.Properties",
            "Get",
            Some(&("org.gnome.Shell", "ShellVersion").to_variant()),
            None,
            gio::DBusCallFlags::NO_AUTO_START,
            500,
            gio::Cancellable::NONE,
        )
        .ok()?;
    result.get::<(Variant,)>()?.0.get::<String>()
}

/// Closing the grant during a queued configuration can make Mutter
/// rebuild a view for a retired CRTC. A frame at the new size only proves
/// the first change. Observe the whole update without blocking capture,
/// and keep the grant alive during an immediate quit.
pub(super) struct ModeChange {
    _subscription: gio::SignalSubscription,
    context: gio::glib::MainContext,
    changes: Rc<Cell<u8>>,
    expected: u8,
    started: Instant,
    first_change: Cell<Option<Instant>>,
    previous: Option<Layout>,
}

impl ModeChange {
    pub fn watch(panel: Option<&Display>) -> Result<Self, Error> {
        let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)?;
        let expected = expected_changes(shell_version(&bus).as_deref());
        let context = gio::glib::MainContext::new();
        let changes = Rc::new(Cell::new(0u8));
        let count = changes.clone();
        let subscription = context.with_thread_default(|| {
            bus.subscribe_to_signal(
                Some(BUS),
                Some(BUS),
                Some("MonitorsChanged"),
                Some(PATH),
                None,
                gio::DBusSignalFlags::NONE,
                move |_| count.set(count.get().saturating_add(1)),
            )
        })?;
        Ok(Self {
            _subscription: subscription,
            context,
            changes,
            expected,
            started: Instant::now(),
            first_change: Cell::new(None),
            previous: panel.map(|p| p.layout.clone()),
        })
    }

    pub fn finished(&self) -> bool {
        while !self.confirmed() && self.context.iteration(false) {}
        if self.confirmed() {
            return true;
        }
        // Negotiation can itself take several seconds with software
        // rendering. Bound the idle pass from its first notification.
        if self.changes.get() == 0 {
            return self.started.elapsed() >= MODE_CHANGE_LIMIT;
        }
        let first = self.first_change.get().unwrap_or_else(Instant::now);
        self.first_change.set(Some(first));
        first.elapsed() >= MODE_CHANGE_LIMIT
    }

    pub fn confirmed(&self) -> bool {
        self.changes.get() >= self.expected
    }

    pub fn restore(&self, panel: &mut Display) -> Result<(), Error> {
        let Some(before) = &self.previous else {
            return Ok(());
        };
        // The first picture can precede the final positions. Read the
        // current modes and serial after the last configuration notification.
        let state = state()?;
        panel.layout = layout(&state)?;
        let Some(plan) = placement_after_resize(before, panel)? else {
            return Ok(());
        };
        let params = configuration(&state, &panel.name, &plan)?;
        call("ApplyMonitorsConfig", Some(&params))?;
        panel.layout = read()?;
        if !plan.matches(&panel.layout) {
            return Err("GNOME did not restore the second screen's position".into());
        }
        Ok(())
    }

    pub fn settle(&self) {
        // A refused request may never start a mode change. Once Mutter
        // starts, give its queued pass time to finish before closing.
        let until = Instant::now() + Duration::from_secs(2);
        while !self.finished() && (self.changes.get() != 0 || Instant::now() < until) {
            std::thread::sleep(Duration::from_millis(10));
        }
        #[cfg(test)]
        eprintln!(
            "GNOME resize notifications before close: {} in {:?}",
            self.changes.get(),
            self.started.elapsed()
        );
        tracing::debug!(
            changes = self.changes.get(),
            expected = self.expected,
            "Retiring the GNOME virtual monitor"
        );
    }
}

// A mode change can reset the desktop to a horizontal strip. Preserve
// the iPad's side and offset, but never undo a concurrent rearrangement,
// rotation or hotplug of the other monitors.
fn placement_after_resize(before: &Layout, panel: &Display) -> Result<Option<Layout>, Error> {
    let current = &panel.layout;
    let rect = current
        .screen(&panel.name)
        .ok_or("The second screen was removed")?;
    if current.0.len() != before.0.len() {
        return Ok(None);
    }
    let wanted = before.resized(&panel.name, rect.width, rect.height)?;
    let mut translation = None;
    for screen in &current.0 {
        if screen.name == panel.name {
            continue;
        }
        let Some(old) = wanted.screen(&screen.name) else {
            return Ok(None);
        };
        let now = screen.rect;
        let offset = (now.left - old.left, now.top - old.top);
        if (now.width, now.height) != (old.width, old.height)
            || translation
                .replace(offset)
                .is_some_and(|previous| previous != offset)
        {
            return Ok(None);
        }
    }
    Ok((!current.matches(&wanted)).then_some(wanted))
}

fn call(method: &str, params: Option<&Variant>) -> Result<Variant, Error> {
    call_with_timeout(method, params, DISPLAY_CALL_MS)
}

fn call_with_timeout(
    method: &str,
    params: Option<&Variant>,
    timeout: i32,
) -> Result<Variant, Error> {
    let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)?;
    bus.call_sync(
        Some(BUS),
        PATH,
        BUS,
        method,
        params,
        None,
        gio::DBusCallFlags::NO_AUTO_START,
        timeout,
        gio::Cancellable::NONE,
    )
    .map_err(|e| format!("Mutter {method}: {e}").into())
}

fn state() -> Result<State, Error> {
    state_with_timeout(DISPLAY_CALL_MS)
}

fn state_with_timeout(timeout: i32) -> Result<State, Error> {
    call_with_timeout("GetCurrentState", None, timeout)?
        .get()
        .ok_or_else(|| "Unknown GNOME monitor configuration".into())
}

fn active<'a>(state: &'a State, spec: &Spec) -> Result<&'a Mode, Error> {
    state
        .1
        .iter()
        .find(|m| &m.0 == spec)
        .and_then(|m| {
            m.1.iter()
                .find(|mode| mode.6.get("is-current").and_then(Variant::get) == Some(true))
        })
        .ok_or_else(|| "GNOME monitor has no current mode".into())
}

pub(super) fn refresh_rate(name: &str) -> Result<f64, Error> {
    let state = state()?;
    let (spec, _, _) = state
        .1
        .iter()
        .find(|(spec, _, _)| spec.0 == name)
        .ok_or("Missing monitor")?;
    Ok(active(&state, spec)?.3)
}

fn percent(scale: f64) -> u32 {
    (100. * scale).round() as u32
}

fn per_output(state: &State) -> bool {
    state.3.get("layout-mode").and_then(Variant::get) == Some(LOGICAL)
        && state.3.get("global-scale-required").and_then(Variant::get) != Some(true)
}

fn layout(state: &State) -> Result<Layout, Error> {
    let logical = state.3.get("layout-mode").and_then(Variant::get) == Some(LOGICAL);
    let mut panels = Vec::new();
    for (i, (x, y, scale, rotation, primary, outputs, _)) in state.2.iter().enumerate() {
        let spec = outputs.first().ok_or("Empty GNOME monitor group")?;
        let mode = active(state, spec)?;
        if !scale.is_finite() || *scale <= 0.0 || *x < 0 || *y < 0 || *rotation > 7 {
            return Err("Invalid GNOME monitor position".into());
        }
        let length = |n| (f64::from(n) / if logical { *scale } else { 1.0 }).round() as u32;
        let (mut width, mut height) = (length(mode.1), length(mode.2));
        if rotation % 2 == 1 {
            std::mem::swap(&mut width, &mut height);
        }
        if !(1..=65535).contains(&width)
            || !(1..=65535).contains(&height)
            || *x > 65535
            || *y > 65535
        {
            return Err("Invalid GNOME monitor size".into());
        }
        let scales = (outputs.len() == 1 && spec.2 == "Virtual remote monitor").then(|| {
            let mut offered: Vec<_> = mode
                .5
                .iter()
                .copied()
                .filter(|v| per_output(state) && (1.0..=5.0).contains(v))
                .map(percent)
                .collect();
            offered.sort_unstable();
            offered.dedup();
            crate::display_scale::Scales {
                now: percent(*scale),
                recommended: percent(mode.4),
                offered,
            }
        });
        panels.push(Panel {
            scales,
            name: spec.0.clone(),
            id: i as u32,
            primary: *primary,
            rect: CaptureGeometry {
                left: *x,
                top: *y,
                width,
                height,
            },
        });
    }
    Ok(Layout(panels))
}

pub(super) fn read() -> Result<Layout, Error> {
    layout(&state()?)
}

// The portal can start delivering pictures before DisplayConfig publishes
// the logical monitor. Only reads can be retried. Keep the whole search
// within the usual D-Bus call budget, including the time spent on slow reads.
fn inventory<T>(
    current: impl Fn() -> bool,
    mut read: impl FnMut(i32) -> Result<State, Error>,
    mut ready: impl FnMut(&State) -> Result<Option<T>, Error>,
) -> Result<T, Error> {
    let until = Instant::now() + Duration::from_millis(DISPLAY_CALL_MS as u64);
    let mut last_error = None;
    let mut pause = Duration::from_millis(40);
    while current() {
        let left = until.saturating_duration_since(Instant::now());
        if left < Duration::from_millis(1) {
            return Err(
                last_error.unwrap_or_else(|| "GNOME has not updated its display list".into())
            );
        }
        let answer = read(left.as_millis().min(1500) as i32);
        if !current() {
            break;
        }
        match answer {
            Ok(state) => {
                if let Some(value) = ready(&state)? {
                    return Ok(value);
                }
                last_error = None;
            }
            Err(error) => last_error = Some(error),
        }
        std::thread::sleep(pause.min(until.saturating_duration_since(Instant::now())));
        pause = (pause * 2).min(Duration::from_millis(200));
    }
    Err("Viewer left".into())
}

// Include inactive connectors and every member of a clone group. A
// reactivated output is never evidence of a newly created virtual monitor.
fn connectors(state: &State) -> HashSet<String> {
    state.1.iter().map(|(spec, _, _)| spec.0.clone()).collect()
}

pub(super) fn before_open(
    previous: Option<&str>,
    current: impl Fn() -> bool,
) -> Result<HashSet<String>, Error> {
    if !super::gnome() && previous.is_none() {
        // Other Wayland desktops may not offer the Mutter API at all.
        return Ok(connectors(&state()?));
    }
    inventory(current, state_with_timeout, |state| {
        Ok(after_removal(previous, state))
    })
}

// A replacement can reuse the connector only after we have seen it
// disappear. A timeout never grants ownership of a surviving panel.
fn after_removal(previous: Option<&str>, state: &State) -> Option<HashSet<String>> {
    let names = connectors(state);
    previous
        .is_none_or(|name| !names.contains(name))
        .then_some(names)
}

fn new_panel(
    before: &HashSet<String>,
    seen: &mut Option<Spec>,
    state: &State,
) -> Result<Option<Display>, Error> {
    let mut added = state
        .1
        .iter()
        .map(|(spec, _, _)| spec)
        .filter(|spec| spec.2 == "Virtual remote monitor" && !before.contains(&spec.0));
    let Some(spec) = added.next() else {
        return Ok(None);
    };
    // A previously seen output can disappear between two reads. A different
    // one then appearing alone is still ambiguous, even at the same position.
    if added.next().is_some() || seen.get_or_insert_with(|| spec.clone()) != spec {
        return Err("More than one new remote display appeared".into());
    }
    let Some(group) = state.2.iter().find(|group| group.5.contains(spec)) else {
        return Ok(None);
    };
    if group.5.len() != 1 {
        return Err("The new remote display is a copy".into());
    }
    if active(state, spec).is_err() {
        return Ok(None);
    }
    Ok(Some(Display {
        name: spec.0.clone(),
        layout: layout(state)?,
    }))
}

pub(super) fn identify(
    before: &HashSet<String>,
    current: impl Fn() -> bool,
) -> Result<Display, Error> {
    let mut seen = None;
    inventory(current, state_with_timeout, |state| {
        new_panel(before, &mut seen, state)
    })
}

fn configuration(state: &State, name: &str, wanted: &Layout) -> Result<Variant, Error> {
    let mut placements: Vec<Placement> = Vec::new();
    let mut found = false;
    for (_, _, scale, rotation, primary, outputs, _) in &state.2 {
        let spec = outputs.first().ok_or("Empty GNOME monitor group")?;
        let rect = wanted.screen(&spec.0).ok_or("Monitor layout has changed")?;
        if spec.0 == name {
            if outputs.len() != 1 || spec.2 != "Virtual remote monitor" {
                return Err("The second screen is no longer independent".into());
            }
            found = true;
        }
        let mut choices = Vec::new();
        for spec in outputs {
            let mode = active(state, spec)?;
            choices.push((spec.0.clone(), mode.0.clone(), Properties::new()));
        }
        placements.push((rect.left, rect.top, *scale, *rotation, *primary, choices));
    }
    if !found {
        return Err("The GNOME second screen was removed".into());
    }
    let mut properties = Properties::new();
    if state
        .3
        .get("supports-changing-layout-mode")
        .and_then(Variant::get)
        == Some(true)
    {
        if let Some(mode) = state.3.get("layout-mode") {
            properties.insert("layout-mode".to_owned(), mode.clone());
        }
    }
    Ok((state.0, TEMPORARY, placements, properties).to_variant())
}

fn scaled(state: &mut State, name: &str, wanted: u32) -> Result<Variant, Error> {
    if !per_output(state) {
        return Err("This GNOME session requires a single desktop scale".into());
    }
    let old = layout(state)?;
    let side = crate::arrangement::side_now(&old.screens(Some(name)));
    let index = state.2.iter().position(|group| {
        matches!(&group.5[..], [spec] if spec.0 == name && spec.2 == "Virtual remote monitor")
    }).ok_or("The GNOME portal output is no longer independent")?;
    let mode = active(state, &state.2[index].5[0])?;
    // Mutter needs the precise supported factor, not a rounded percentage.
    let factor = mode
        .5
        .iter()
        .copied()
        .find(|s| (1.0..=5.0).contains(s) && percent(*s) == wanted)
        .ok_or("The GNOME portal output does not support this scale")?;
    state.2[index].2 = factor;
    let mut plan = layout(state)?;
    if let Some(side) = side {
        plan = plan.place(name, side)?;
    }
    configuration(state, name, &plan)
}

pub(super) fn set_scale(panel: &mut Display, wanted: u32) -> Result<(), Error> {
    let params = scaled(&mut state()?, &panel.name, wanted)?;
    call("ApplyMonitorsConfig", Some(&params))?;
    panel.layout = read()?;
    Ok(())
}

pub(super) fn move_to(panel: &mut Display, side: Side) -> Result<(), Error> {
    move_if_current(panel, side, || true)
}

pub(super) fn move_if_current(
    panel: &mut Display,
    side: Side,
    current_viewer: impl Fn() -> bool,
) -> Result<(), Error> {
    let state = state()?;
    let current = layout(&state)?;
    let wanted = current.place(&panel.name, side)?;
    if !current.matches(&wanted) {
        let params = configuration(&state, &panel.name, &wanted)?;
        if !current_viewer() {
            return Err("Viewer left".into());
        }
        call("ApplyMonitorsConfig", Some(&params))?;
    }
    panel.layout = read()?;
    if !panel.layout.matches(&wanted) {
        return Err("GNOME did not apply the requested position".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_shells_without_the_idle_resize_pass_finish_on_one_notification() {
        for version in [
            None,
            Some(""),
            Some("unknown"),
            Some("46.0"),
            Some("48.7"),
            Some("49.4"),
        ] {
            assert_eq!(expected_changes(version), 2);
        }
        for version in ["50", "50.1", "50.2-1ubuntu2", "51.beta"] {
            assert_eq!(expected_changes(Some(version)), 1);
        }
    }

    fn add(s: &mut State, name: &str, remote: bool, x: i32) {
        let spec: Spec = (
            name.into(),
            "MetaVendor".into(),
            if remote {
                "Virtual remote monitor"
            } else {
                "Panel"
            }
            .into(),
            "123".into(),
        );
        let flags = Properties::from([("is-current".into(), true.to_variant())]);
        s.1.push((
            spec.clone(),
            vec![("current".into(), 2400, 1500, 60., 1., vec![], flags)],
            Properties::new(),
        ));
        s.2.push((
            x,
            0,
            1.5,
            if remote { 0 } else { 1 },
            !remote,
            vec![spec],
            Properties::new(),
        ));
    }

    #[test]
    fn a_resize_restores_the_offset_and_leaves_external_changes_alone() {
        let mut s = State::default();
        add(&mut s, "eDP", false, 0);
        add(&mut s, "Meta-1", true, 1500);
        let mut panel = new_panel(&HashSet::new(), &mut None, &s).unwrap().unwrap();
        let mut before = panel.layout.place(&panel.name, Side::Left).unwrap();
        before.0[0].rect.top = 120;
        before.0[1].rect.top = 0;
        panel.layout.0[1].rect.width = 1640;
        panel.layout.0[1].rect.height = 2360;
        let wanted = placement_after_resize(&before, &panel).unwrap().unwrap();
        let main = wanted.screen("eDP").unwrap();
        assert_eq!((main.left, main.top), (1640, 120));
        assert_eq!(wanted.screen(&panel.name).unwrap().left, 0);
        panel.layout = wanted;
        assert!(placement_after_resize(&before, &panel).unwrap().is_none());
        panel.layout.0[0].rect.width += 1;
        assert!(placement_after_resize(&before, &panel).unwrap().is_none());
        panel.layout.0[0].name = "different monitor".into();
        assert!(placement_after_resize(&before, &panel).unwrap().is_none());
    }

    #[test]
    fn temporary_move_preserves_rotation_and_fractional_scale() {
        let mut s = State::default();
        s.0 = 45;
        s.3.insert("layout-mode".into(), LOGICAL.to_variant());
        add(&mut s, "eDP", false, 0);
        let before = layout(&s).unwrap();
        let known = connectors(&s);
        add(&mut s, "Meta-1", true, 1000);
        let panel = new_panel(&known, &mut None, &s).unwrap().unwrap();
        let wanted = panel.layout.place(&panel.name, Side::Left).unwrap();
        let config = configuration(&s, &panel.name, &wanted).unwrap();
        assert_eq!(config.type_().as_str(), "(uua(iiduba(ssa{sv}))a{sv})");
        let (serial, method, outputs, _) = config
            .get::<(u32, u32, Vec<Placement>, Properties)>()
            .unwrap();
        assert_eq!((serial, method), (45, TEMPORARY));
        assert_eq!(
            (outputs[0].0, outputs[0].2, outputs[0].3, outputs[0].4),
            (1600, 1.5, 1, true)
        );
        assert_eq!(outputs[1].0, 0);
        assert_eq!(before.screen("eDP").unwrap().width, 1000);
    }

    #[test]
    fn only_the_remote_output_can_take_a_supported_non_global_scale() {
        let mut s = State::default();
        s.3.insert("layout-mode".into(), LOGICAL.to_variant());
        add(&mut s, "eDP", false, 0);
        add(&mut s, "Meta-1", true, 1000);
        s.1[1].1[0].5 = vec![1., 1.251, 1.5, 2.];
        assert!(scaled(&mut s, "eDP", 100).is_err());
        assert!(scaled(&mut s, "Meta-1", 175).is_err());
        let config = scaled(&mut s, "Meta-1", 125).unwrap();
        let (_, method, outputs, _) = config
            .get::<(u32, u32, Vec<Placement>, Properties)>()
            .unwrap();
        assert_eq!(method, TEMPORARY);
        assert_eq!(outputs[0].2, 1.5);
        assert_eq!(outputs[1].2, 1.251);
        s.3.insert("global-scale-required".into(), true.to_variant());
        assert!(scaled(&mut s, "Meta-1", 150).is_err());
    }

    #[test]
    fn delayed_removal_and_reuse_need_two_distinct_inventories() {
        let mut main = State::default();
        add(&mut main, "Meta-0", false, 0);
        let mut extended = main.clone();
        add(&mut extended, "Meta-1", true, 1500);
        let mut reads = [Ok(extended.clone()), Err("busy".into()), Ok(main.clone())].into_iter();
        let before = inventory(
            || true,
            |ms| {
                assert!((1..=1500).contains(&ms));
                reads.next().unwrap()
            },
            |state| Ok(after_removal(Some("Meta-1"), state)),
        )
        .unwrap();
        assert_eq!(reads.len(), 0);
        assert_eq!(before, HashSet::from(["Meta-0".to_owned()]));
        // A PipeWire picture does not mean the logical monitor or even its
        // first active mode is available on the DisplayConfig bus yet.
        let mut registering = extended.clone();
        registering.2.pop();
        let mut waiting = extended.clone();
        waiting.1[1].1[0].6.clear();
        let mut reads = [Ok(main), Ok(registering), Ok(waiting), Ok(extended)].into_iter();
        let mut seen = None;
        let display = inventory(
            || true,
            |_| reads.next().unwrap(),
            |state| new_panel(&before, &mut seen, state),
        )
        .unwrap();
        assert_eq!(display.name, "Meta-1");
        assert_eq!(reads.len(), 0);
    }

    #[test]
    fn stop_during_a_slow_read_cannot_identify_or_move_a_screen() {
        let watching = Cell::new(true);
        let result: Result<Display, _> = inventory(
            || watching.get(),
            |_| {
                watching.set(false);
                Ok(State::default())
            },
            |_| panic!("inspected a display after disconnection"),
        );
        assert_eq!(result.err().unwrap().to_string(), "Viewer left");
    }

    #[test]
    fn a_copy_an_inactive_connector_and_an_ambiguous_answer_are_never_adopted() {
        let mut all = State::default();
        add(&mut all, "eDP", false, 0);
        add(&mut all, "Meta-1", true, 1500);
        let mut inactive = all.clone();
        inactive.2.pop();
        assert!(new_panel(&connectors(&inactive), &mut None, &all)
            .unwrap()
            .is_none());
        let mut another = State::default();
        add(&mut another, "eDP", false, 0);
        add(&mut another, "Meta-2", true, 1500);
        let mut seen = None;
        let known = HashSet::new();
        assert!(new_panel(&known, &mut seen, &inactive).unwrap().is_none());
        assert!(new_panel(&known, &mut seen, &another).is_err());
        let mut copy = all.clone();
        let remote = copy.2.pop().unwrap();
        copy.2[0].5.extend(remote.5);
        assert!(new_panel(&HashSet::new(), &mut None, &copy).is_err());
        let mut ambiguous = all;
        add(&mut ambiguous, "Meta-2", true, 3900);
        let mut reads = [ambiguous].into_iter();
        // Once two new connectors have been seen, a later disappearance
        // cannot prove the surviving one is ours.
        assert!(inventory(
            || true,
            |_| Ok(reads.next().expect("retried after ambiguity")),
            |state| new_panel(&HashSet::new(), &mut None, state),
        )
        .is_err());
    }

    #[test]
    fn cannot_place_an_unrelated_or_ambiguous_connector() {
        let mut s = State::default();
        let before = HashSet::new();
        add(&mut s, "DP-1", false, 0);
        assert!(new_panel(&before, &mut None, &s).unwrap().is_none());
        assert!(configuration(&s, "DP-1", &layout(&s).unwrap()).is_err());
        add(&mut s, "Meta-1", true, 1500);
        add(&mut s, "Meta-2", true, 3900);
        assert!(new_panel(&before, &mut None, &s).is_err());
    }
}
