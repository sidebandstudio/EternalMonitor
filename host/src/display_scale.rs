//! Windows' scale of one display ("Scale" in its display settings), read and
//! set the way that page does it: for the second screen's text sizes at the
//! iPad's own pixels. Microsoft documents neither:
//! `DisplayConfigGetDeviceInfo` with type -3 and `DisplayConfigSetDeviceInfo`
//! with type -4. Anything unexpected in an answer reads as "can't", and the
//! second screen gets smaller sizes instead, as in earlier versions. Only the
//! virtual display's scale is ever set.

/// The scales Windows' display settings list, in percent. The two calls count
/// in steps along it from the one Windows recommends for the display.
const LADDER: [u32; 12] = [100, 125, 150, 175, 200, 225, 250, 300, 350, 400, 450, 500];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scales {
    pub now: u32,
    pub recommended: u32,
    /// What Windows takes for this display at its size now, from 100 up.
    pub offered: Vec<u32>,
}

impl Scales {
    /// From Windows' answer: the lowest, the current and the highest scale,
    /// in steps from the recommended one.
    pub fn from_steps(lowest: i32, now: i32, highest: i32) -> Option<Self> {
        let recommended = usize::try_from(lowest.checked_neg()?).ok()?;
        let highest = recommended.checked_add(usize::try_from(highest).ok()?)?;
        let offered = LADDER.get(..=highest)?.to_vec();
        // A scale kept from another size can lie outside: Windows uses the nearest.
        let now = (recommended as i32)
            .checked_add(now)?
            .clamp(0, highest as i32);
        Some(Self {
            now: offered[now as usize],
            recommended: offered[recommended],
            offered,
        })
    }

    /// `percent` as the step the set call takes, if Windows offers it.
    pub fn step(&self, percent: u32) -> Option<i32> {
        let at = |percent| self.offered.iter().position(|offered| *offered == percent);
        Some(at(percent)? as i32 - at(self.recommended)? as i32)
    }

    /// The step Windows is at.
    pub fn step_now(&self) -> Option<i32> {
        self.step(self.now)
    }

    /// Where Windows is when `step` is asked for or kept: the nearest it
    /// offers at this size.
    pub fn nearest(&self, step: i32) -> i32 {
        let recommended = self.offered.iter().position(|p| *p == self.recommended);
        let recommended = recommended.unwrap_or_default() as i32;
        let last = self.offered.len() as i32 - 1;
        recommended.saturating_add(step).clamp(0, last) - recommended
    }

    /// The largest scale offered up to `limit`.
    pub fn most(&self, limit: u32) -> Option<u32> {
        let up_to = |percent: &u32| *percent <= limit;
        self.offered.iter().rev().copied().find(up_to)
    }

    /// More room, Normal and Bigger text on a display with the iPad's own
    /// pixels, `size`: 100, 150 and 200 %. The Duo's outer screen is too
    /// small for that and has 100, 125 and 150 %. Where Windows offers less,
    /// the largest it has for Bigger, and Normal below it. None if they
    /// aren't three.
    pub fn text_sizes(&self, size: (u32, u32)) -> Option<[u32; 3]> {
        let small = crate::vdd_settings::is_duo_outer(size);
        let (normal, bigger) = if small { (125, 150) } else { (150, 200) };
        let bigger = self.most(bigger)?;
        let normal = self.most(normal.min(bigger - 1))?;
        (normal > 100).then_some([100, normal, bigger])
    }
}

#[cfg(windows)]
pub use native::{read, set, set_step};

#[cfg(windows)]
mod native {
    use super::Scales;
    use windows::Win32::Devices::Display::{
        DisplayConfigGetDeviceInfo, DisplayConfigSetDeviceInfo, DISPLAYCONFIG_DEVICE_INFO_HEADER,
        DISPLAYCONFIG_DEVICE_INFO_TYPE, DISPLAYCONFIG_PATH_INFO, QDC_ONLY_ACTIVE_PATHS,
    };

    #[repr(C)]
    #[derive(Default)]
    struct Get {
        header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
        lowest: i32,
        now: i32,
        highest: i32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct Set {
        header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
        step: i32,
    }

    const _: () = assert!(size_of::<Get>() == 32 && size_of::<Set>() == 24);

    fn header(
        path: &DISPLAYCONFIG_PATH_INFO,
        r#type: i32,
        size: usize,
    ) -> DISPLAYCONFIG_DEVICE_INFO_HEADER {
        DISPLAYCONFIG_DEVICE_INFO_HEADER {
            r#type: DISPLAYCONFIG_DEVICE_INFO_TYPE(r#type),
            size: size as u32,
            adapterId: path.sourceInfo.adapterId,
            id: path.sourceInfo.id,
        }
    }

    /// The path of the display `device` (`\\.\DISPLAY3`). None while it shows
    /// the same picture as another ("Duplicate these displays"): the scale
    /// would be that one's too.
    fn path_of(device: &str) -> Option<DISPLAYCONFIG_PATH_INFO> {
        let (paths, _) = crate::vdd_snapshot::display_config(QDC_ONLY_ACTIVE_PATHS)?;
        let path = paths.iter().find(|path| {
            let name = crate::gpu_preference::source_name(path);
            name.is_some_and(|name| name.eq_ignore_ascii_case(device))
        })?;
        alone(path, &paths).then_some(*path)
    }

    /// Whether no other of the active `paths` shows the picture of `path`.
    fn alone(path: &DISPLAYCONFIG_PATH_INFO, paths: &[DISPLAYCONFIG_PATH_INFO]) -> bool {
        let source = |path: &DISPLAYCONFIG_PATH_INFO| {
            let (adapter, id) = (path.sourceInfo.adapterId, path.sourceInfo.id);
            (adapter.HighPart, adapter.LowPart, id)
        };
        let same = paths.iter().filter(|other| source(other) == source(path));
        same.count() == 1
    }

    #[test]
    fn a_display_that_shows_the_same_as_another_is_not_alone() {
        let on = |card: u32, id| {
            let mut path = DISPLAYCONFIG_PATH_INFO::default();
            path.sourceInfo.adapterId.LowPart = card;
            path.sourceInfo.id = id;
            path
        };
        let paths = [on(1, 0), on(1, 1), on(2, 0)];
        assert!(paths.iter().all(|path| alone(path, &paths)));
        let paths = [on(1, 0), on(1, 1), on(1, 1)];
        assert!(alone(&paths[0], &paths));
        assert!(!alone(&paths[1], &paths));
    }

    fn read_path(path: &DISPLAYCONFIG_PATH_INFO) -> Result<Scales, i32> {
        let mut get = Get {
            header: header(path, -3, size_of::<Get>()),
            ..Default::default()
        };
        match unsafe { DisplayConfigGetDeviceInfo(&mut get.header) } {
            0 => Scales::from_steps(get.lowest, get.now, get.highest).ok_or(-1),
            code => Err(code),
        }
    }

    /// The scale of the display `device`, or Windows' error (-1 for an answer
    /// that makes no sense, -2 for no such display on its own).
    pub fn read(device: &str) -> Result<Scales, i32> {
        read_path(&path_of(device).ok_or(-2)?)
    }

    /// Asks for `percent` on the virtual display `device`. -3: not offered at
    /// this size.
    pub fn set(device: &str, percent: u32) -> Result<(), i32> {
        set_step(device, read(device)?.step(percent).ok_or(-3)?)
    }

    /// Asks for the scale `step` on the virtual display `device`. Windows can
    /// accept and not do it, so the caller reads it back. -4: another display
    /// has that name now.
    pub fn set_step(device: &str, step: i32) -> Result<(), i32> {
        let path = path_of(device).ok_or(-2)?;
        if !crate::vdd_snapshot::is_vdd_monitor(&crate::vdd_snapshot::monitor_path(&path)) {
            return Err(-4);
        }
        let set = Set {
            header: header(&path, -4, size_of::<Set>()),
            step,
        };
        match unsafe { DisplayConfigSetDeviceInfo(&set.header) } {
            0 => Ok(()),
            code => Err(code),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_count_from_the_recommended_scale() {
        // 150 % recommended, up to 250 %, as the largest iPad's size may read.
        let scales = Scales::from_steps(-2, 0, 4).unwrap();
        assert_eq!((scales.now, scales.recommended), (150, 150));
        assert_eq!(scales.offered, [100, 125, 150, 175, 200, 225, 250]);
        assert_eq!(scales.step(100), Some(-2));
        assert_eq!(scales.step(200), Some(2));
        assert_eq!(scales.step(300), None);
        assert_eq!(
            [-9, -2, 0, 4, 9].map(|step| scales.nearest(step)),
            [-2, -2, 0, 4, 4]
        );
        // Kept from a size that went higher.
        assert_eq!(Scales::from_steps(0, 4, 2).unwrap().now, 150);
        assert_eq!(Scales::from_steps(0, -1, 2).unwrap().now, 100);
    }

    #[test]
    fn an_answer_that_makes_no_sense_reads_as_none() {
        for (lowest, now, highest) in [
            (1, 0, 2),
            (0, 0, -1),
            (-6, 0, 9),
            (i32::MIN, 0, 0),
            (0, 0, i32::MAX),
            (-1, i32::MAX, 1),
        ] {
            assert_eq!(Scales::from_steps(lowest, now, highest), None);
        }
    }

    #[test]
    fn the_three_text_sizes_fit_what_windows_offers() {
        let sized = |steps, size| Scales::from_steps(0, 0, steps).unwrap().text_sizes(size);
        let up_to = |steps| sized(steps, (2732, 2048));
        assert_eq!(up_to(6), Some([100, 150, 200]));
        assert_eq!(up_to(4), Some([100, 150, 200]));
        assert_eq!(up_to(3), Some([100, 150, 175]));
        assert_eq!(up_to(2), Some([100, 125, 150]));
        assert_eq!(up_to(1), None);
        assert_eq!(up_to(0), None);
        for outer in [(2034, 1398), (1398, 2034)] {
            assert_eq!(sized(4, outer), Some([100, 125, 150]));
            assert_eq!(sized(1, outer), None);
        }
    }
}
