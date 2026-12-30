//! Windows can copy the PC screen, move it or leave it off. Keep it at
//! the origin, both target modes intact and the saved layout alone.

use crate::capture::second_screen::Extension;
use crate::refresh_rates::Monitor;
use crate::vdd_snapshot::{display_config, is_vdd_monitor, monitor_path};
use windows::Win32::Devices::Display::{
    SetDisplayConfig, DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE,
    DISPLAYCONFIG_PATH_INFO, QDC_ALL_PATHS, SDC_APPLY, SDC_USE_SUPPLIED_DISPLAY_CONFIG,
    SDC_VALIDATE,
};

const ACTIVE: u32 = 1;

/// Keep the exact paths and modes seen at the start of the wait. A
/// rotation, even one that leaves the size unchanged, cancels the repair.
pub(crate) fn plan(
    before: &Monitor,
    current: &[Monitor],
    previous: Option<&Config>,
) -> Option<Extension<'static>> {
    let initial = display_config(QDC_ALL_PATHS)?;
    let mut modes = initial.1.clone();
    let pair = if current.len() == 1 {
        restore(before, previous?, &initial.0, &mut modes, monitor_path)?
    } else {
        split(before, &initial.0, &mut modes, monitor_path)?
    };
    let current = current.to_vec();
    Some(Box::new(move |selected| {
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
            return false;
        }
        // The user may already have chosen Extend or changed monitors while
        // Windows checked the modes.
        if crate::refresh_rates::read_now().as_ref() != Some(&current) || !selected() {
            return false;
        }
        let Some(latest) = display_config(QDC_ALL_PATHS) else {
            return false;
        };
        if !unchanged(&initial, &latest) || !selected() {
            return false;
        }
        let code = set(SDC_APPLY);
        let matched =
            display_config(QDC_ALL_PATHS).is_some_and(|actual| applied(&pair, &modes, &actual));
        tracing::info!(
            code,
            matched,
            "Checked the desktop after asking Windows for a separate second screen"
        );
        code == 0 && matched
    }))
}

// QDC_ALL_PATHS is queried without virtual mode awareness. Compare the
// selected union members, never padding or the unused bytes of a mode.
fn same_path(a: &DISPLAYCONFIG_PATH_INFO, b: &DISPLAYCONFIG_PATH_INFO) -> bool {
    let (x, y) = (a.sourceInfo, b.sourceInfo);
    let (p, q) = (a.targetInfo, b.targetInfo);
    a.flags == b.flags
        && x.adapterId == y.adapterId
        && x.id == y.id
        && x.statusFlags == y.statusFlags
        && p.adapterId == q.adapterId
        && p.id == q.id
        && p.outputTechnology == q.outputTechnology
        && p.rotation == q.rotation
        && p.scaling == q.scaling
        && p.refreshRate == q.refreshRate
        && p.scanLineOrdering == q.scanLineOrdering
        && p.targetAvailable == q.targetAvailable
        && p.statusFlags == q.statusFlags
}

fn same_mode(a: &DISPLAYCONFIG_MODE_INFO, b: &DISPLAYCONFIG_MODE_INFO) -> bool {
    use windows::Win32::Devices::Display::{
        DISPLAYCONFIG_MODE_INFO_TYPE_DESKTOP_IMAGE, DISPLAYCONFIG_MODE_INFO_TYPE_TARGET,
    };
    if a.infoType != b.infoType || a.id != b.id || a.adapterId != b.adapterId {
        return false;
    }
    unsafe {
        match a.infoType {
            DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE => a.Anonymous.sourceMode == b.Anonymous.sourceMode,
            DISPLAYCONFIG_MODE_INFO_TYPE_DESKTOP_IMAGE => {
                a.Anonymous.desktopImageInfo == b.Anonymous.desktopImageInfo
            }
            DISPLAYCONFIG_MODE_INFO_TYPE_TARGET => {
                let x = a.Anonymous.targetMode.targetVideoSignalInfo;
                let y = b.Anonymous.targetMode.targetVideoSignalInfo;
                x.pixelRate == y.pixelRate
                    && x.hSyncFreq == y.hSyncFreq
                    && x.vSyncFreq == y.vSyncFreq
                    && x.activeSize == y.activeSize
                    && x.totalSize == y.totalSize
                    && x.Anonymous.videoStandard == y.Anonymous.videoStandard
                    && x.scanLineOrdering == y.scanLineOrdering
            }
            _ => false,
        }
    }
}

pub(crate) type Config = (Vec<DISPLAYCONFIG_PATH_INFO>, Vec<DISPLAYCONFIG_MODE_INFO>);

fn indices(path: &DISPLAYCONFIG_PATH_INFO) -> [u32; 2] {
    unsafe {
        [
            path.sourceInfo.Anonymous.modeInfoIdx,
            path.targetInfo.Anonymous.modeInfoIdx,
        ]
    }
}

fn unchanged((paths, modes): &Config, (now, current): &Config) -> bool {
    paths.len() == now.len()
        && modes.len() == current.len()
        && paths
            .iter()
            .zip(now)
            .all(|(a, b)| same_path(a, b) && indices(a) == indices(b))
        && modes.iter().zip(current).all(|(a, b)| same_mode(a, b))
}

// Applying a layout can reorder both arrays. Match the two active paths
// by their endpoints, then compare the actual modes at their new indices.
fn applied(
    pair: &[DISPLAYCONFIG_PATH_INFO; 2],
    modes: &[DISPLAYCONFIG_MODE_INFO],
    (paths, current): &Config,
) -> bool {
    let active = paths.iter().filter(|p| p.flags & ACTIVE != 0);
    active.clone().count() == 2
        && pair.iter().all(|wanted| {
            active.clone().any(|actual| {
                same_path(wanted, actual)
                    && indices(wanted)
                        .into_iter()
                        .zip(indices(actual))
                        .all(
                            |(i, j)| match (modes.get(i as usize), current.get(j as usize)) {
                                (Some(a), Some(b)) => same_mode(a, b),
                                _ => i == u32::MAX && j == u32::MAX,
                            },
                        )
            })
        })
}

// Never invent a path for a lost panel. Both its old endpoints must
// still be available, and the same physical monitor must still be there.
fn restore(
    before: &Monitor,
    (saved, old): &Config,
    paths: &[DISPLAYCONFIG_PATH_INFO],
    modes: &mut Vec<DISPLAYCONFIG_MODE_INFO>,
    name: impl Fn(&DISPLAYCONFIG_PATH_INFO) -> String,
) -> Option<[DISPLAYCONFIG_PATH_INFO; 2]> {
    let [pc] = saved.as_slice() else { return None };
    let mut active = paths.iter().filter(|p| p.flags & ACTIVE != 0);
    let vdd = *active.next()?;
    let mut pc = *pc;
    if active.next().is_some()
        || !is_vdd_monitor(&name(&vdd))
        || !paths.iter().any(|p| {
            p.flags & ACTIVE == 0
                && p.targetInfo.targetAvailable.as_bool()
                && p.targetInfo.adapterId == pc.targetInfo.adapterId
                && p.targetInfo.id == pc.targetInfo.id
                && p.sourceInfo.adapterId == pc.sourceInfo.adapterId
                && p.sourceInfo.id == pc.sourceInfo.id
                && name(p).eq_ignore_ascii_case(&before.id)
        })
    {
        return None;
    }
    let [source, target] = indices(&pc);
    let target = old.get(target as usize)?;
    if target.infoType != windows::Win32::Devices::Display::DISPLAYCONFIG_MODE_INFO_TYPE_TARGET
        || target.adapterId != pc.targetInfo.adapterId
        || target.id != pc.targetInfo.id
    {
        return None;
    }
    pc.sourceInfo.Anonymous.modeInfoIdx = modes.len().try_into().ok()?;
    modes.push(*old.get(source as usize)?);
    pc.targetInfo.Anonymous.modeInfoIdx = modes.len().try_into().ok()?;
    modes.push(*target);
    split(before, &[pc, vdd], modes, name)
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
        (real, vdd) if real.eq_ignore_ascii_case(&before.id) && is_vdd_monitor(&vdd) => 1,
        (vdd, real) if real.eq_ignore_ascii_case(&before.id) && is_vdd_monitor(&vdd) => 0,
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
        desktop.position.x = if (real.position.x, real.position.y) == (0, 0) {
            // A copy with its own source can move directly beside the PC.
            real.width.try_into().ok()?
        } else {
            real.position.x.checked_neg()?
        };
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
    fn validation_expires_even_when_the_monitor_names_and_dimensions_are_unchanged() {
        use windows::Win32::Devices::Display::{
            DISPLAYCONFIG_MODE_INFO_TYPE_TARGET, DISPLAYCONFIG_ROTATION_ROTATE180,
        };
        let mut source = DISPLAYCONFIG_MODE_INFO {
            infoType: DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE,
            ..Default::default()
        };
        source.Anonymous.sourceMode = DISPLAYCONFIG_SOURCE_MODE {
            width: 3840,
            height: 2160,
            ..Default::default()
        };
        let target = DISPLAYCONFIG_MODE_INFO {
            infoType: DISPLAYCONFIG_MODE_INFO_TYPE_TARGET,
            ..Default::default()
        };
        let mut panel = path(1, 0, true);
        panel.targetInfo.Anonymous.modeInfoIdx = 2;
        let mut tablet = path(2, 1, true);
        tablet.sourceInfo.Anonymous.modeInfoIdx = 1;
        tablet.targetInfo.Anonymous.modeInfoIdx = 3;
        let other = DISPLAYCONFIG_MODE_INFO { id: 1, ..source };
        let config = (vec![panel, tablet], vec![source, other, target, target]);
        let pair = [panel, tablet];
        assert!(unchanged(&config, &config));
        assert!(applied(&pair, &config.1, &config));
        for change in 0..8 {
            let mut new = config.clone();
            match change {
                0 => new.0[0].targetInfo.rotation = DISPLAYCONFIG_ROTATION_ROTATE180,
                1 => new.0[1].targetInfo.refreshRate.Numerator = 60,
                2 => new.0[1].sourceInfo.id = 3,
                3 => new.1[0].Anonymous.sourceMode.position.x = 100,
                4 => new.1[1].Anonymous.sourceMode.width = 1080,
                5 => {
                    new.1[2]
                        .Anonymous
                        .targetMode
                        .targetVideoSignalInfo
                        .pixelRate = 42
                }
                6 => new.0.push(path(3, 3, true)),
                _ => new.0[0].sourceInfo.Anonymous.modeInfoIdx = 1,
            }
            assert!(!unchanged(&config, &new));
            assert!(!applied(&pair, &config.1, &new));
        }
        let mut reordered = config.clone();
        reordered.0.reverse();
        reordered.1.swap(0, 1);
        reordered.0[0].sourceInfo.Anonymous.modeInfoIdx = 0;
        reordered.0[1].sourceInfo.Anonymous.modeInfoIdx = 1;
        assert!(!unchanged(&config, &reordered));
        assert!(applied(&pair, &config.1, &reordered));
    }

    #[test]
    fn a_new_virtual_primary_or_copy_gives_the_pc_back_the_origin() {
        let screen = Monitor {
            id: "panel".into(),
            device: "main".into(),
            ipad: false,
            place: (0, 0),
            size: (1920, 1080),
            hz: 60,
            saved: None,
        };
        for (x, y) in [(1600, 0), (-1920, 0), (0, 900), (0, -1080), (0, 0)] {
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
                    if (x, y) == (0, 0) {
                        (1920, 0)
                    } else {
                        (-x, -y)
                    }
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

    #[test]
    fn only_the_same_available_pc_path_can_return_beside_the_sole_virtual_screen() {
        use windows::Win32::Devices::Display::DISPLAYCONFIG_MODE_INFO_TYPE_TARGET;
        let screen = Monitor {
            id: "panel".into(),
            device: "main".into(),
            ipad: false,
            place: (0, 0),
            size: (1920, 1080),
            hz: 120,
            saved: None,
        };
        let mut pc = path(1, 0, true);
        pc.targetInfo.refreshRate.Numerator = 120;
        pc.targetInfo.refreshRate.Denominator = 1;
        pc.targetInfo.Anonymous.modeInfoIdx = 1;
        let mut source = DISPLAYCONFIG_MODE_INFO {
            infoType: DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE,
            ..Default::default()
        };
        source.Anonymous.sourceMode = DISPLAYCONFIG_SOURCE_MODE {
            width: 1920,
            height: 1080,
            ..Default::default()
        };
        let target = DISPLAYCONFIG_MODE_INFO {
            infoType: DISPLAYCONFIG_MODE_INFO_TYPE_TARGET,
            id: 1,
            ..Default::default()
        };
        let previous = (vec![pc], vec![source, target]);
        let vdd = path(2, 1, true);
        let mut inactive = pc;
        inactive.flags = 0;
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO { id: 1, ..source }];
        let pair = restore(&screen, &previous, &[vdd, inactive], &mut modes, name).unwrap();
        assert_eq!(pair[0].targetInfo.refreshRate.Numerator, 120);
        assert!(same_mode(&modes[1], &source));
        assert!(same_mode(&modes[2], &target));
        assert_eq!(unsafe { modes[0].Anonymous.sourceMode.position.x }, 1920);
        let mut absent = inactive;
        absent.targetInfo.targetAvailable = false.into();
        for now in [
            vec![vdd],
            vec![vdd, absent],
            vec![vdd, path(3, 0, false)],
            vec![vdd, inactive, path(3, 2, true)],
        ] {
            assert!(restore(&screen, &previous, &now, &mut modes, name).is_none());
        }
    }
}
