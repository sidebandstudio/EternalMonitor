//! When the PC had just one screen, Windows can copy it or move the
//! desktop origin to the new virtual display. Keep the PC's screen at
//! the origin, both target modes intact and the saved layout alone.

use crate::refresh_rates::Monitor;
use crate::vdd_snapshot::{display_config, is_vdd_monitor, monitor_path};
use windows::Win32::Devices::Display::{
    SetDisplayConfig, DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE,
    DISPLAYCONFIG_PATH_INFO, QDC_ALL_PATHS, SDC_APPLY, SDC_USE_SUPPLIED_DISPLAY_CONFIG,
    SDC_VALIDATE,
};

const ACTIVE: u32 = 1;

pub(crate) fn try_extend(before: &Monitor, selected: impl Fn() -> bool) {
    let Some(current) = crate::refresh_rates::read_now() else {
        return;
    };
    if current.len() != 2
        || !current.iter().any(|m| m.ipad && m.place == (0, 0))
        || !current
            .iter()
            .any(|m| !m.ipad && m.id == before.id && m.size == before.size && m.hz == before.hz)
    {
        return;
    }
    let Some((paths, mut modes)) = display_config(QDC_ALL_PATHS) else {
        return;
    };
    let Some(pair) = split(before, &paths, &mut modes, monitor_path) else {
        return;
    };
    let set = |action| unsafe {
        SetDisplayConfig(
            Some(&pair),
            Some(&modes),
            SDC_USE_SUPPLIED_DISPLAY_CONFIG | action,
        )
    };
    let code = set(SDC_VALIDATE);
    if code != 0 {
        tracing::info!(
            code,
            "Windows declined a separate desktop for the virtual display"
        );
        return;
    }
    // The user may already have chosen Extend or changed monitors while
    // Windows checked the modes.
    let Some(now) = crate::refresh_rates::read_now() else {
        return;
    };
    if now != current || !selected() {
        return;
    }
    let code = set(SDC_APPLY);
    tracing::info!(
        code,
        "Asked Windows to extend the desktop onto the virtual display"
    );
}

fn split(
    before: &Monitor,
    paths: &[DISPLAYCONFIG_PATH_INFO],
    modes: &mut Vec<DISPLAYCONFIG_MODE_INFO>,
    name: impl Fn(&DISPLAYCONFIG_PATH_INFO) -> String,
) -> Option<[DISPLAYCONFIG_PATH_INFO; 2]> {
    if before.ipad || before.id.is_empty() || before.place != (0, 0) {
        return None;
    }
    let mut active = paths.iter().filter(|p| p.flags & ACTIVE != 0);
    let mut pair = [*active.next()?, *active.next()?];
    if active.next().is_some() || pair.iter().any(|p| !p.targetInfo.targetAvailable.as_bool()) {
        return None;
    }
    let [a, b] = pair;
    let virtual_index = match (name(&a), name(&b)) {
        (real, vdd) if real == before.id && is_vdd_monitor(&vdd) => 1,
        (vdd, real) if real == before.id && is_vdd_monitor(&vdd) => 0,
        _ => return None,
    };
    let source = |p: &DISPLAYCONFIG_PATH_INFO| (p.sourceInfo.adapterId, p.sourceInfo.id);
    let target = |p: &DISPLAYCONFIG_PATH_INFO| (p.targetInfo.adapterId, p.targetInfo.id);
    if target(&a) == target(&b) {
        return None;
    }

    // QDC_ALL_PATHS without virtual mode awareness uses the full index.
    let index = |path: &DISPLAYCONFIG_PATH_INFO| {
        let i = unsafe { path.sourceInfo.Anonymous.modeInfoIdx } as usize;
        let mode = modes.get(i)?;
        (mode.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE
            && (mode.adapterId, mode.id) == source(path))
        .then_some(i)
    };
    let pc = index(&pair[1 - virtual_index])?;
    let vdd = &mut pair[virtual_index];
    let virtual_mode = index(vdd)?;
    let mut real = unsafe { modes[pc].Anonymous.sourceMode };
    let mut mode = modes[virtual_mode];
    let desktop = unsafe { &mut mode.Anonymous.sourceMode };
    if (desktop.position.x, desktop.position.y) != (0, 0)
        || (real.width, real.height) != before.size
    {
        return None;
    }
    if source(&a) != source(&b) {
        // The physical screen used to be primary. Translate both screens
        // together, preserving which side the virtual display is on.
        if (real.position.x, real.position.y) == (0, 0) {
            return None;
        }
        desktop.position.x = real.position.x.checked_neg()?;
        desktop.position.y = real.position.y.checked_neg()?;
        modes[virtual_mode] = mode;
        real.position = Default::default();
        modes[pc].Anonymous.sourceMode = real;
        return Some(pair);
    }
    if pc != virtual_mode {
        return None;
    }

    // QueryDisplayConfig lists possible sources for the same target.
    // Never invent an ID or enable a path to another monitor.
    let spare = paths.iter().find(|p| {
        p.flags & ACTIVE == 0
            && target(p) == target(vdd)
            && source(p) != source(vdd)
            && p.sourceInfo.adapterId == vdd.sourceInfo.adapterId
    })?;
    desktop.position.x = desktop.width.try_into().ok()?;
    mode.id = spare.sourceInfo.id;
    vdd.sourceInfo.id = mode.id;
    vdd.sourceInfo.Anonymous.modeInfoIdx = modes.len().try_into().ok()?;
    modes.push(mode);
    Some(pair)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Devices::Display::DISPLAYCONFIG_SOURCE_MODE;

    fn path(target: u32, source: u32, active: bool) -> DISPLAYCONFIG_PATH_INFO {
        let mut path = DISPLAYCONFIG_PATH_INFO::default();
        path.targetInfo.id = target;
        path.targetInfo.targetAvailable = true.into();
        path.sourceInfo.id = source;
        path.flags = u32::from(active);
        path
    }

    fn name(path: &DISPLAYCONFIG_PATH_INFO) -> String {
        match path.targetInfo.id {
            1 => "panel".into(),
            2 => "DISPLAY#MTT1337".into(),
            _ => "dock".into(),
        }
    }

    #[test]
    fn a_new_virtual_primary_keeps_its_side_and_gives_the_pc_back_the_origin() {
        let screen = Monitor {
            id: "panel".into(),
            device: "main".into(),
            ipad: false,
            place: (0, 0),
            size: (1920, 1080),
            hz: 60,
            saved: None,
        };
        for (x, y) in [(1600, 0), (-1920, 0), (0, 900), (0, -1080)] {
            let mut pc = DISPLAYCONFIG_MODE_INFO {
                infoType: DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE,
                ..Default::default()
            };
            pc.Anonymous.sourceMode = DISPLAYCONFIG_SOURCE_MODE {
                width: 1920,
                height: 1080,
                position: windows::Win32::Foundation::POINTL { x, y },
                ..Default::default()
            };
            let mut tablet = DISPLAYCONFIG_MODE_INFO { id: 1, ..pc };
            tablet.Anonymous.sourceMode = DISPLAYCONFIG_SOURCE_MODE {
                width: 1600,
                height: 900,
                ..Default::default()
            };
            let mut second = path(2, 1, true);
            second.sourceInfo.Anonymous.modeInfoIdx = 1;
            let panel = path(1, 0, true);
            for pair in [[second, panel], [panel, second]] {
                let mut modes = vec![pc, tablet];
                split(&screen, &pair, &mut modes, name).unwrap();
                assert_eq!(modes.len(), 2);
                let real = unsafe { modes[0].Anonymous.sourceMode };
                let virtual_screen = unsafe { modes[1].Anonymous.sourceMode };
                assert_eq!((real.position.x, real.position.y), (0, 0));
                assert_eq!(
                    (virtual_screen.position.x, virtual_screen.position.y),
                    (-x, -y)
                );
                assert_eq!((real.width, real.height), (1920, 1080));
                assert_eq!((virtual_screen.width, virtual_screen.height), (1600, 900));
                assert!(split(&screen, &pair, &mut modes, name).is_none());
            }
        }
    }

    #[test]
    fn only_the_virtual_copy_changes_source_and_the_pc_mode_stays_put() {
        let screen = Monitor {
            id: "panel".into(),
            device: "main".into(),
            ipad: false,
            place: (0, 0),
            size: (1920, 1080),
            hz: 60,
            saved: None,
        };
        let mut original = DISPLAYCONFIG_MODE_INFO {
            infoType: DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE,
            ..Default::default()
        };
        original.Anonymous.sourceMode = DISPLAYCONFIG_SOURCE_MODE {
            width: 1920,
            height: 1080,
            ..Default::default()
        };
        let panel = path(1, 0, true);
        let copy = path(2, 0, true);
        let spare = path(2, 4, false);
        for paths in [[panel, copy, spare], [copy, panel, spare]] {
            let mut modes = vec![original];
            let pair = split(&screen, &paths, &mut modes, name).unwrap();
            assert_eq!(modes.len(), 2);
            assert_eq!(unsafe { modes[0].Anonymous.sourceMode.position.x }, 0);
            assert_eq!(unsafe { modes[1].Anonymous.sourceMode.position.x }, 1920);
            assert_eq!(modes[1].id, 4);
            for (after, before) in pair.iter().zip(&paths) {
                assert_eq!(after.targetInfo.id, before.targetInfo.id);
                let second = after.targetInfo.id == 2;
                assert_eq!(after.sourceInfo.id, if second { 4 } else { 0 });
                assert_eq!(
                    unsafe { after.sourceInfo.Anonymous.modeInfoIdx },
                    u32::from(second)
                );
            }
        }

        let mut unavailable = copy;
        unavailable.targetInfo.targetAvailable = false.into();
        for paths in [
            vec![panel, copy],
            vec![panel, copy, path(1, 4, false)],
            vec![panel, path(2, 3, true), spare],
            vec![panel, copy, spare, path(3, 5, true)],
            vec![panel, path(3, 0, true), path(3, 4, false)],
            vec![path(3, 0, true), copy, spare],
            vec![panel, unavailable, spare],
        ] {
            let mut modes = vec![original];
            assert!(split(&screen, &paths, &mut modes, name).is_none());
            assert_eq!(modes.len(), 1);
        }
    }
}
