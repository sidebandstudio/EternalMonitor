//! The rules of `ETERNAL_E2E_VIRTUAL_ONLY=1` (see `super::e2e_virtual_only`):
//! which display a test build may duplicate, and whether it is still that
//! display before a frame goes out. A managed second screen is bound by the
//! same rules in every build, rechecked less often ([`Recheck`]). Windows is
//! read in the parent module; these rules are pure, so they are tested on
//! any machine.
//!
//! The display is named by what Windows' display configuration says of
//! it, not by a GDI name saved earlier: a name read before Windows renumbered
//! the screens can belong to the PC's own monitor by the time it is opened.

use std::fmt;
use std::time::Duration;

/// How long a second screen's capture goes on without reading the display
/// configuration while nothing says it changed.
pub(super) const RECHECK_EVERY: Duration = Duration::from_secs(1);

/// How closely capture watches the display it bound.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Recheck {
    /// `ETERNAL_E2E_VIRTUAL_ONLY`: everything, before the open and every
    /// frame and resend; a factory no longer current is refused.
    Always,
    /// A managed second screen: everything at each [`Moment`] but a frame,
    /// and before a frame once the factory is no longer current (it is then
    /// replaced) or [`RECHECK_EVERY`] has passed; else only the factory.
    WhenStale,
}

/// When capture checks the bound display.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Moment {
    /// Choosing the output, and just before its duplication is created.
    BeforeOpen,
    /// A duplication was just created, first or again after ACCESS_LOST.
    Handoff,
    /// A frame or resend is about to go out.
    Frame,
}

/// Whether a check reads the configuration and the output afresh.
/// `since_checked`: since the last check that read them and passed.
pub(super) fn must_recheck(
    recheck: Recheck,
    moment: Moment,
    factory_current: bool,
    since_checked: Option<Duration>,
) -> bool {
    match (recheck, moment) {
        (Recheck::Always, _) => true,
        (Recheck::WhenStale, Moment::BeforeOpen | Moment::Handoff) => true,
        (Recheck::WhenStale, Moment::Frame) => {
            !factory_current || since_checked.is_none_or(|since| since >= RECHECK_EVERY)
        }
    }
}

/// What capture does once a check refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum After {
    /// End the loop and open the display afresh at once.
    Reopen,
    /// Wait as for a display change, then open it afresh.
    Retry,
}

pub(super) fn after(recheck: Recheck, moment: Moment, refusal: &Refusal) -> After {
    match recheck {
        // Creating the D3D device can invalidate a factory while Windows
        // finishes a display change: enumerate again at once.
        Recheck::Always if *refusal == Refusal::StaleFactory => After::Reopen,
        Recheck::Always => After::Retry,
        // An open display that changed is found again from scratch; one
        // that can't be found yet is waited for.
        Recheck::WhenStale if moment == Moment::BeforeOpen => After::Retry,
        Recheck::WhenStale => After::Reopen,
    }
}

/// A source's place on the desktop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Rect {
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
}

impl Rect {
    fn overlaps(&self, other: &Rect) -> bool {
        let right = |r: &Rect| i64::from(r.left) + i64::from(r.width);
        let bottom = |r: &Rect| i64::from(r.top) + i64::from(r.height);
        i64::from(self.left) < right(other)
            && i64::from(other.left) < right(self)
            && i64::from(self.top) < bottom(other)
            && i64::from(other.top) < bottom(self)
    }
}

/// One active path of the display configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Path {
    /// The source's adapter LUID and id.
    pub source: (u64, u32),
    /// The target's adapter LUID and id.
    pub target: (u64, u32),
    /// The source's GDI name, empty when Windows did not say.
    pub gdi_name: String,
    /// The target's complete device interface path, unique to the monitor.
    pub interface: String,
    /// The source mode's place, `None` when Windows did not say.
    pub rect: Option<Rect>,
    /// The target's monitor is the virtual display's (MTT1337).
    pub virtual_display: bool,
}

/// A DXGI output as the capture factory lists it.
#[derive(Clone, Copy, Debug)]
pub(super) struct Output<'a> {
    /// The GPU rendering this DXGI output. The display driver can have
    /// a separate adapter of its own in DisplayConfig.
    pub adapter: u64,
    /// GDI device interface obtained through the output's live HMONITOR.
    pub interface: Option<&'a str>,
    pub name: &'a str,
    pub rect: Rect,
}

/// Why capture may not open, or go on with, a display.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Refusal {
    Unreadable,
    NoVirtual,
    SeveralVirtual(usize),
    Incomplete,
    Primary,
    Cloned,
    Overlapped,
    NotReconciled,
    NotListed,
    ListedTwice,
    Mismatched,
    Changed,
    StaleFactory,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refusal::Unreadable => write!(f, "the display configuration could not be read"),
            Refusal::NoVirtual => write!(f, "no active path shows the virtual display"),
            Refusal::SeveralVirtual(n) => write!(f, "{n} active paths show a virtual display"),
            Refusal::Incomplete => write!(f, "an active path has no source name or mode"),
            Refusal::Primary => write!(f, "the virtual display is the primary display"),
            Refusal::Cloned => write!(f, "the virtual display's source is shown on another path"),
            Refusal::Overlapped => write!(f, "another display overlaps the virtual display"),
            Refusal::NotReconciled => {
                write!(f, "the capture target is not the virtual display's source")
            }
            Refusal::NotListed => write!(f, "no DXGI output is the virtual display's source"),
            Refusal::ListedTwice => write!(f, "two DXGI outputs have the virtual display's name"),
            Refusal::Mismatched => {
                write!(f, "the DXGI output differs from the virtual display's path")
            }
            Refusal::Changed => write!(f, "the virtual display's path or output changed"),
            Refusal::StaleFactory => write!(f, "the DXGI factory is no longer current"),
        }
    }
}

/// The one active path that shows the virtual display: exactly one, not
/// the primary display, its source shown on no other path, and no other
/// source overlapping it on the desktop (a clone may use its own source at
/// the same place). `None`: the configuration could not be read.
pub(super) fn sole_virtual(paths: Option<&[Path]>) -> Result<Path, Refusal> {
    let paths = paths.ok_or(Refusal::Unreadable)?;
    let mut shown = paths.iter().filter(|path| path.virtual_display);
    let display = match (shown.next(), shown.count()) {
        (None, _) => return Err(Refusal::NoVirtual),
        (Some(display), 0) => display,
        (Some(_), more) => return Err(Refusal::SeveralVirtual(more + 1)),
    };
    let rect = match display.rect {
        Some(rect)
            if !display.gdi_name.is_empty()
                && !display.interface.is_empty()
                && rect.width > 0
                && rect.height > 0 =>
        {
            rect
        }
        _ => return Err(Refusal::Incomplete),
    };
    if (rect.left, rect.top) == (0, 0) {
        return Err(Refusal::Primary);
    }
    for other in paths.iter().filter(|path| !std::ptr::eq(*path, display)) {
        if other.source == display.source
            || other.target == display.target
            || other.interface.eq_ignore_ascii_case(&display.interface)
            || other.gdi_name.eq_ignore_ascii_case(&display.gdi_name)
        {
            return Err(Refusal::Cloned);
        }
        match other.rect {
            None => return Err(Refusal::Incomplete),
            Some(place) if place.overlaps(&rect) => return Err(Refusal::Overlapped),
            Some(_) => {}
        }
    }
    Ok(display.clone())
}

/// Capture reconciled `target` (the second screen's GDI name, `None` for
/// anything else) as the display it opens: it must be `display`'s source.
pub(super) fn reconciled(target: Option<&str>, display: &Path) -> Result<(), Refusal> {
    match target {
        Some(name) if name.eq_ignore_ascii_case(&display.gdi_name) => Ok(()),
        _ => Err(Refusal::NotReconciled),
    }
}

/// Which of `outputs` is `display`'s source: the only one with its name,
/// on the exact monitor interface at its place, and no other output over it.
/// An indirect display appears on its render GPU in DXGI and its own
/// adapter in DisplayConfig. A render adapter alone never identifies it.
pub(super) fn bind(display: &Path, outputs: &[Output]) -> Result<usize, Refusal> {
    let rect = display.rect.ok_or(Refusal::Incomplete)?;
    let mut named = outputs
        .iter()
        .enumerate()
        .filter(|(_, output)| output.name.eq_ignore_ascii_case(&display.gdi_name));
    let (index, output) = match (named.next(), named.next()) {
        (Some(found), None) => found,
        (None, _) => return Err(Refusal::NotListed),
        (Some(_), Some(_)) => return Err(Refusal::ListedTwice),
    };
    if output.adapter == 0
        || output.rect != rect
        || !output
            .interface
            .is_some_and(|id| !id.is_empty() && id.eq_ignore_ascii_case(&display.interface))
    {
        return Err(Refusal::Mismatched);
    }
    let over = outputs
        .iter()
        .enumerate()
        .any(|(other, output)| other != index && output.rect.overlaps(&rect));
    if over {
        return Err(Refusal::Overlapped);
    }
    Ok(index)
}

/// Before a duplication is opened or a frame goes out: the factory that
/// listed the output is current, the configuration still shows `bound`
/// alone exactly as it was, and the opened output (`None` once it is off
/// the desktop or unreadable) is still its source.
pub(super) fn still_bound(
    bound: &Path,
    render_adapter: u64,
    factory_current: bool,
    paths: Option<&[Path]>,
    output: Option<Output>,
) -> Result<(), Refusal> {
    if !factory_current {
        return Err(Refusal::StaleFactory);
    }
    match sole_virtual(paths) {
        Ok(now) if now == *bound => {}
        Ok(_) => return Err(Refusal::Changed),
        Err(refusal) => return Err(refusal),
    }
    match output {
        Some(output) if output.adapter == render_adapter && bind(bound, &[output]).is_ok() => {
            Ok(())
        }
        _ => Err(Refusal::Changed),
    }
}

/// How an active capture of the virtual display ended, for the runner's
/// teardown and idle proof.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum End {
    /// No client: the duplication was released and capture waits.
    Idle,
    /// The stream stopped or was replaced.
    Shutdown,
    /// An error, a refusal or a reopen; capture opens the display again.
    Closed,
}

/// What ended the active loop: `Some(true)` it went idle, `Some(false)` it
/// stopped, `None` an error. Anything once the stream is `stopping` is the
/// stop, as the stage itself takes it.
pub(super) fn end(exit: Option<bool>, stopping: bool) -> End {
    match exit {
        _ if stopping => End::Shutdown,
        Some(true) => End::Idle,
        Some(false) => End::Shutdown,
        None => End::Closed,
    }
}

impl End {
    pub(super) fn marker(self) -> &'static str {
        match self {
            End::Idle => "E2E_VIRTUAL_CAPTURE_IDLE",
            End::Shutdown => "E2E_VIRTUAL_CAPTURE_SHUTDOWN",
            End::Closed => "E2E_VIRTUAL_CAPTURE_CLOSED",
        }
    }
}

/// A session id no other active capture in this host's log shares: the
/// process id and the session's number in it, from 1.
pub(super) fn session_id(process: u32, number: u64) -> String {
    format!("{process}-{number}")
}

#[cfg(test)]
mod tests {
    use super::*;

    const PHYSICAL_GPU: u64 = 0x1_0000_e5f0;
    const VDD_ADAPTER: u64 = 0x2_0000_1234;

    fn rect(left: i32, top: i32, width: u32, height: u32) -> Rect {
        Rect {
            left,
            top,
            width,
            height,
        }
    }

    fn physical(name: &str, id: u32, place: Rect) -> Path {
        Path {
            source: (PHYSICAL_GPU, id),
            target: (PHYSICAL_GPU, 0x1100 + id),
            gdi_name: name.into(),
            rect: Some(place),
            interface: format!("DISPLAY#panel#{id}"),
            virtual_display: false,
        }
    }

    fn virtual_display(name: &str, place: Rect) -> Path {
        Path {
            source: (VDD_ADAPTER, 0),
            target: (VDD_ADAPTER, 256),
            gdi_name: name.into(),
            rect: Some(place),
            interface: "DISPLAY#MTT1337#device1".into(),
            virtual_display: true,
        }
    }

    fn layout() -> Vec<Path> {
        vec![
            physical(r"\\.\DISPLAY1", 0, rect(0, 0, 2560, 1440)),
            virtual_display(r"\\.\DISPLAY2", rect(2560, 0, 2420, 1668)),
        ]
    }

    fn output<'a>(path: &'a Path) -> Output<'a> {
        Output {
            adapter: path.source.0,
            interface: Some(&path.interface),
            name: &path.gdi_name,
            rect: path.rect.unwrap(),
        }
    }

    #[test]
    fn the_one_extended_virtual_display_is_bound_to_its_own_output() {
        let paths = layout();
        let display = sole_virtual(Some(&paths)).expect("the virtual display alone");
        assert_eq!(display, paths[1]);
        assert_eq!(reconciled(Some(r"\\.\display2"), &display), Ok(()));
        let outputs = [output(&paths[0]), output(&paths[1])];
        assert_eq!(bind(&display, &outputs), Ok(1));
        assert_eq!(
            still_bound(&display, VDD_ADAPTER, true, Some(&paths), Some(outputs[1])),
            Ok(())
        );
    }

    #[test]
    fn a_saved_name_the_physical_monitor_took_over_is_refused() {
        // Saved as DISPLAY2; Windows then renumbered, and the PC's own
        // monitor is DISPLAY2 now.
        let paths = vec![
            physical(r"\\.\DISPLAY2", 0, rect(0, 0, 2560, 1440)),
            virtual_display(r"\\.\DISPLAY1", rect(2560, 0, 2420, 1668)),
        ];
        let display = sole_virtual(Some(&paths)).unwrap();
        assert_eq!(
            reconciled(Some(r"\\.\DISPLAY2"), &display),
            Err(Refusal::NotReconciled)
        );
        // The mirror, or no second screen at all, is never the target.
        assert_eq!(reconciled(None, &display), Err(Refusal::NotReconciled));
        // The physical monitor took over the name. Even matching coordinates
        // must not let a different monitor through.
        let mut moved = output(&paths[1]);
        moved.adapter = PHYSICAL_GPU;
        moved.interface = Some(&paths[0].interface);
        assert_eq!(bind(&display, &[moved]), Err(Refusal::Mismatched));
        let mut shifted = output(&paths[1]);
        shifted.rect.left += 1;
        assert_eq!(bind(&display, &[shifted]), Err(Refusal::Mismatched));
        assert_eq!(
            bind(&display, &[output(&paths[0])]),
            Err(Refusal::NotListed)
        );
    }

    #[test]
    fn an_indirect_display_can_render_on_the_gpu_that_also_drives_the_pc_panel() {
        let paths = layout();
        let display = sole_virtual(Some(&paths)).unwrap();
        let mut gpu = output(&paths[1]);
        gpu.adapter = PHYSICAL_GPU;
        gpu.interface = Some("display#MTT1337#DEVICE1");
        assert_eq!(bind(&display, &[output(&paths[0]), gpu]), Ok(1));
        assert_eq!(
            still_bound(&display, PHYSICAL_GPU, true, Some(&paths), Some(gpu)),
            Ok(())
        );
        assert_eq!(
            still_bound(&display, VDD_ADAPTER, true, Some(&paths), Some(gpu)),
            Err(Refusal::Changed)
        );
        for interface in [
            None,
            Some(""),
            Some("DISPLAY#MTT1337#device2"),
            Some(paths[0].interface.as_str()),
        ] {
            let other = Output { interface, ..gpu };
            assert_eq!(bind(&display, &[other]), Err(Refusal::Mismatched));
            assert_eq!(
                still_bound(&display, PHYSICAL_GPU, true, Some(&paths), Some(other)),
                Err(Refusal::Changed)
            );
        }
        gpu.adapter = 0;
        assert_eq!(bind(&display, &[gpu]), Err(Refusal::Mismatched));
    }

    #[test]
    fn only_a_single_unshared_virtual_display_is_accepted() {
        assert_eq!(sole_virtual(None), Err(Refusal::Unreadable));
        let paths = vec![physical(r"\\.\DISPLAY1", 0, rect(0, 0, 2560, 1440))];
        assert_eq!(sole_virtual(Some(&paths)), Err(Refusal::NoVirtual));
        let mut two = layout();
        let mut second = virtual_display(r"\\.\DISPLAY3", rect(4980, 0, 1920, 1080));
        second.source.1 = 1;
        second.target.1 = 257;
        two.push(second);
        assert_eq!(sole_virtual(Some(&two)), Err(Refusal::SeveralVirtual(2)));
    }

    #[test]
    fn a_virtual_display_cloned_onto_a_physical_monitor_is_refused() {
        // The same source on a second target.
        let mut paths = layout();
        let mut clone = physical(r"\\.\DISPLAY2", 0, rect(2560, 0, 2420, 1668));
        clone.source = paths[1].source;
        paths.push(clone);
        assert_eq!(sole_virtual(Some(&paths)), Err(Refusal::Cloned));
        // Listed in either order.
        paths.swap(1, 2);
        assert_eq!(sole_virtual(Some(&paths)), Err(Refusal::Cloned));
        // Another source under the same GDI name.
        let mut paths = layout();
        paths.push(physical(r"\\.\DISPLAY2", 3, rect(2560, 0, 2420, 1668)));
        assert_eq!(sole_virtual(Some(&paths)), Err(Refusal::Cloned));
        // Its own source at the same place, or over part of it.
        let mut paths = layout();
        paths.push(physical(r"\\.\DISPLAY3", 3, rect(2560, 0, 2420, 1668)));
        assert_eq!(sole_virtual(Some(&paths)), Err(Refusal::Overlapped));
        let mut paths = layout();
        paths.push(physical(r"\\.\DISPLAY3", 3, rect(4000, 1000, 800, 800)));
        assert_eq!(sole_virtual(Some(&paths)), Err(Refusal::Overlapped));
        // Beside it is fine.
        let mut paths = layout();
        paths.push(physical(r"\\.\DISPLAY3", 3, rect(4980, 0, 800, 800)));
        assert!(sole_virtual(Some(&paths)).is_ok());
    }

    #[test]
    fn a_primary_or_unreadable_virtual_display_is_refused() {
        let paths = vec![
            virtual_display(r"\\.\DISPLAY2", rect(0, 0, 2420, 1668)),
            physical(r"\\.\DISPLAY1", 0, rect(-2560, 0, 2560, 1440)),
        ];
        assert_eq!(sole_virtual(Some(&paths)), Err(Refusal::Primary));
        let mut paths = layout();
        paths[1].gdi_name.clear();
        assert_eq!(sole_virtual(Some(&paths)), Err(Refusal::Incomplete));
        let mut paths = layout();
        paths[1].rect = None;
        assert_eq!(sole_virtual(Some(&paths)), Err(Refusal::Incomplete));
        let mut paths = layout();
        paths[1].rect = Some(rect(2560, 0, 0, 1668));
        assert_eq!(sole_virtual(Some(&paths)), Err(Refusal::Incomplete));
        // A physical path whose place is unknown could be over it.
        let mut paths = layout();
        paths[0].rect = None;
        assert_eq!(sole_virtual(Some(&paths)), Err(Refusal::Incomplete));
    }

    #[test]
    fn dxgi_must_list_the_source_once_and_nothing_over_it() {
        let paths = layout();
        let display = sole_virtual(Some(&paths)).unwrap();
        let twice = [output(&paths[1]), output(&paths[1])];
        assert_eq!(bind(&display, &twice), Err(Refusal::ListedTwice));
        let mut renamed_twin = output(&paths[1]);
        renamed_twin.name = r"\\.\DISPLAY5";
        assert_eq!(
            bind(&display, &[output(&paths[1]), renamed_twin]),
            Err(Refusal::Overlapped)
        );
        assert_eq!(bind(&display, &[]), Err(Refusal::NotListed));
    }

    #[test]
    fn any_change_before_an_open_or_a_frame_stops_capture() {
        let paths = layout();
        let bound = sole_virtual(Some(&paths)).unwrap();
        let opened = output(&paths[1]);
        assert_eq!(
            still_bound(&bound, VDD_ADAPTER, false, Some(&paths), Some(opened)),
            Err(Refusal::StaleFactory)
        );
        assert_eq!(
            still_bound(&bound, VDD_ADAPTER, true, None, Some(opened)),
            Err(Refusal::Unreadable)
        );
        assert_eq!(
            still_bound(&bound, VDD_ADAPTER, true, Some(&paths), None),
            Err(Refusal::Changed)
        );
        // Moved, renumbered, on another target, or the output renamed.
        let mut moved = paths.clone();
        moved[1].rect = Some(rect(-2420, 0, 2420, 1668));
        assert_eq!(
            still_bound(&bound, VDD_ADAPTER, true, Some(&moved), Some(opened)),
            Err(Refusal::Changed)
        );
        let mut renumbered = paths.clone();
        renumbered[1].gdi_name = r"\\.\DISPLAY1".into();
        renumbered[0].gdi_name = r"\\.\DISPLAY2".into();
        assert_eq!(
            still_bound(&bound, VDD_ADAPTER, true, Some(&renumbered), Some(opened)),
            Err(Refusal::Changed)
        );
        let mut retargeted = paths.clone();
        retargeted[1].target.1 = 257;
        assert_eq!(
            still_bound(&bound, VDD_ADAPTER, true, Some(&retargeted), Some(opened)),
            Err(Refusal::Changed)
        );
        let mut renamed = opened;
        renamed.name = r"\\.\DISPLAY1";
        assert_eq!(
            still_bound(&bound, VDD_ADAPTER, true, Some(&paths), Some(renamed)),
            Err(Refusal::Changed)
        );
        // Cloned since it was opened.
        let mut cloned = paths.clone();
        let mut clone = physical(r"\\.\DISPLAY3", 3, rect(2560, 0, 2420, 1668));
        clone.source = bound.source;
        cloned.push(clone);
        assert_eq!(
            still_bound(&bound, VDD_ADAPTER, true, Some(&cloned), Some(opened)),
            Err(Refusal::Cloned)
        );
    }

    /// Production's open: the second screen's name as reconciled, the
    /// configuration, and what DXGI lists now. Some index only for the
    /// virtual display's own output.
    fn open(target: &str, paths: &[Path], outputs: &[Output]) -> Result<usize, Refusal> {
        let display = sole_virtual(Some(paths))?;
        reconciled(Some(target), &display)?;
        bind(&display, outputs)
    }

    #[test]
    fn a_second_screen_never_opens_a_renamed_monitor_or_the_primary_in_its_place() {
        let paths = layout();
        let pc = output(&paths[0]);
        // As listed: the virtual display, rendered on the PC's GPU (mainpc).
        let vdd = Output {
            adapter: PHYSICAL_GPU,
            ..output(&paths[1])
        };
        assert_eq!(open(r"\\.\DISPLAY2", &paths, &[pc, vdd]), Ok(1));
        // Its name gone from the listing: a lookup by name fell back to the
        // primary here; nothing is opened.
        assert_eq!(
            open(r"\\.\DISPLAY2", &paths, &[pc]),
            Err(Refusal::NotListed)
        );
        // Windows gave the name to the PC's monitor between the reconcile
        // and the listing: the listed output under that name is the panel.
        let renamed = Output {
            name: r"\\.\DISPLAY2",
            ..pc
        };
        let moved = Output {
            name: r"\\.\DISPLAY3",
            ..vdd
        };
        assert_eq!(
            open(r"\\.\DISPLAY2", &paths, &[renamed, moved]),
            Err(Refusal::Mismatched)
        );
        // ... and the configuration says so too: the name is not the
        // virtual display's any more.
        let renumbered = vec![
            physical(r"\\.\DISPLAY2", 0, rect(0, 0, 2560, 1440)),
            virtual_display(r"\\.\DISPLAY3", rect(2560, 0, 2420, 1668)),
        ];
        assert_eq!(
            open(r"\\.\DISPLAY2", &renumbered, &[renamed, moved]),
            Err(Refusal::NotReconciled)
        );
        // The panel at the virtual display's place, under its name and
        // interface but on its own render GPU's output, is still not it
        // when its monitor interface is the panel's.
        let impostor = Output {
            interface: Some(&paths[0].interface),
            ..vdd
        };
        assert_eq!(
            open(r"\\.\DISPLAY2", &paths, &[pc, impostor]),
            Err(Refusal::Mismatched)
        );
    }

    #[test]
    fn a_second_screen_reads_the_configuration_only_when_something_may_have_changed() {
        use Moment::{BeforeOpen, Frame, Handoff};
        let recent = Some(RECHECK_EVERY / 4);
        // Every handoff, even with a current factory and a recent check.
        for moment in [BeforeOpen, Handoff] {
            assert!(must_recheck(Recheck::WhenStale, moment, true, recent));
        }
        // A frame: only once the factory is stale, never checked, or late.
        assert!(!must_recheck(Recheck::WhenStale, Frame, true, recent));
        assert!(!must_recheck(
            Recheck::WhenStale,
            Frame,
            true,
            Some(Duration::ZERO)
        ));
        assert!(must_recheck(Recheck::WhenStale, Frame, false, recent));
        assert!(must_recheck(Recheck::WhenStale, Frame, true, None));
        assert!(must_recheck(
            Recheck::WhenStale,
            Frame,
            true,
            Some(RECHECK_EVERY)
        ));
        // The test build reads everything, every time.
        for moment in [BeforeOpen, Handoff, Frame] {
            for current in [true, false] {
                for since in [None, Some(Duration::ZERO), recent] {
                    assert!(must_recheck(Recheck::Always, moment, current, since));
                }
            }
        }
    }

    #[test]
    fn a_refused_second_screen_waits_before_it_opens_and_reopens_once_open() {
        use Moment::{BeforeOpen, Frame, Handoff};
        let every = [
            Refusal::Unreadable,
            Refusal::NoVirtual,
            Refusal::SeveralVirtual(2),
            Refusal::Incomplete,
            Refusal::Primary,
            Refusal::Cloned,
            Refusal::Overlapped,
            Refusal::NotReconciled,
            Refusal::NotListed,
            Refusal::ListedTwice,
            Refusal::Mismatched,
            Refusal::Changed,
            Refusal::StaleFactory,
        ];
        for refusal in &every {
            assert_eq!(after(Recheck::WhenStale, BeforeOpen, refusal), After::Retry);
            for moment in [Handoff, Frame] {
                assert_eq!(after(Recheck::WhenStale, moment, refusal), After::Reopen);
            }
            // The test build keeps its own rule at every moment.
            let expected = if *refusal == Refusal::StaleFactory {
                After::Reopen
            } else {
                After::Retry
            };
            for moment in [BeforeOpen, Handoff, Frame] {
                assert_eq!(after(Recheck::Always, moment, refusal), expected);
            }
        }
    }

    #[test]
    fn a_second_screen_rechecked_after_access_lost_is_refused_once_its_name_moved() {
        // mainpc: the display configuration names the driver's adapter, DXGI
        // the GPU rendering it.
        let paths = layout();
        let bound = sole_virtual(Some(&paths)).unwrap();
        let opened = Output {
            adapter: PHYSICAL_GPU,
            ..output(&paths[1])
        };
        // A handoff replaces a stale factory before it rechecks: the same
        // layout passes on the fresh one.
        assert_eq!(
            still_bound(&bound, PHYSICAL_GPU, true, Some(&paths), Some(opened)),
            Ok(())
        );
        // The PC's monitor now has the name, and the old output's monitor
        // is the panel's: the re-created duplication is never used.
        let renumbered = vec![
            physical(r"\\.\DISPLAY2", 0, rect(0, 0, 2560, 1440)),
            virtual_display(r"\\.\DISPLAY1", rect(2560, 0, 2420, 1668)),
        ];
        assert_eq!(
            still_bound(&bound, PHYSICAL_GPU, true, Some(&renumbered), Some(opened)),
            Err(Refusal::Changed)
        );
        let panel = Output {
            interface: Some(&paths[0].interface),
            ..opened
        };
        assert_eq!(
            still_bound(&bound, PHYSICAL_GPU, true, Some(&paths), Some(panel)),
            Err(Refusal::Changed)
        );
        // Off the desktop, or its monitor no longer readable.
        assert_eq!(
            still_bound(&bound, PHYSICAL_GPU, true, Some(&paths), None),
            Err(Refusal::Changed)
        );
        let unreadable = Output {
            interface: None,
            ..opened
        };
        assert_eq!(
            still_bound(&bound, PHYSICAL_GPU, true, Some(&paths), Some(unreadable)),
            Err(Refusal::Changed)
        );
        // The virtual display gone: nothing to capture in its place.
        assert_eq!(
            still_bound(&bound, PHYSICAL_GPU, true, Some(&paths[..1]), Some(opened)),
            Err(Refusal::NoVirtual)
        );
    }

    #[test]
    fn every_active_capture_ends_in_one_unambiguous_marker() {
        assert_eq!(end(Some(true), false), End::Idle);
        assert_eq!(end(Some(false), false), End::Shutdown);
        assert_eq!(end(None, false), End::Closed);
        // An error, or idling, as the stream stops is its shutdown.
        assert_eq!(end(None, true), End::Shutdown);
        assert_eq!(end(Some(true), true), End::Shutdown);
        let markers = [End::Idle, End::Shutdown, End::Closed].map(End::marker);
        for marker in markers {
            assert!(marker.starts_with("E2E_VIRTUAL_CAPTURE_"));
            assert_eq!(markers.iter().filter(|m| m.contains(marker)).count(), 1);
            assert!(!marker.contains("E2E_VIRTUAL_CAPTURE_ACTIVE"));
        }
        assert_eq!(session_id(4321, 7), "4321-7");
    }
}
