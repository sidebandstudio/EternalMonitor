//! Display-relative overlay placement. Keep native pixels so displays with
//! different scales, negative origins and taskbars on any edge all work.

use crate::i18n::tr;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Position {
    #[default]
    Free,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl Position {
    pub(super) const ALL: [Self; 5] = [
        Self::Free,
        Self::TopLeft,
        Self::TopRight,
        Self::BottomLeft,
        Self::BottomRight,
    ];

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Free => tr("Last position"),
            Self::TopLeft => tr("Top left"),
            Self::TopRight => tr("Top right"),
            Self::BottomLeft => tr("Bottom left"),
            Self::BottomRight => tr("Bottom right"),
        }
    }

    /// Clamp even malformed saved coordinates. If an overlay is larger
    /// than the work area, keep its bar in reach.
    #[cfg(any(windows, test))]
    fn place(self, saved: [i32; 2], size: [i32; 2], work: [i32; 4], margin: i32) -> [i32; 2] {
        let [left, top, right, bottom] = work;
        let last_x = right.saturating_sub(size[0]).max(left);
        let last_y = bottom.saturating_sub(size[1]).max(top);
        let dx = margin.min(last_x.saturating_sub(left) / 2);
        let dy = margin.min(last_y.saturating_sub(top) / 2);
        match self {
            Self::Free => [saved[0].clamp(left, last_x), saved[1].clamp(top, last_y)],
            Self::TopLeft => [left + dx, top + dy],
            Self::TopRight => [last_x - dx, top + dy],
            Self::BottomLeft => [left + dx, last_y - dy],
            Self::BottomRight => [last_x - dx, last_y - dy],
        }
    }
}

#[cfg(windows)]
#[derive(Default)]
pub(super) struct Placement {
    /// Only consult Windows when the viewport has moved, resized or changed mode.
    observed: Option<(eframe::egui::Rect, f32, bool, Position)>,
    /// Leave the regular dashboard where it was before opening the overlay.
    window: Option<[i32; 2]>,
}

#[cfg(windows)]
impl Placement {
    pub(super) fn update(&mut self, ui: &eframe::egui::Ui, prefs: &mut super::Preferences) {
        use windows::Win32::Foundation::{POINT, RECT};
        use windows::Win32::Graphics::Gdi::{
            GetMonitorInfoW, MonitorFromPoint, MonitorFromWindow, MONITORINFO,
            MONITOR_DEFAULTTONEAREST,
        };
        use windows::Win32::UI::HiDpi::GetDpiForWindow;
        use windows::Win32::UI::WindowsAndMessaging::{
            GetWindowRect, IsIconic, IsZoomed, SetWindowPos, SWP_NOACTIVATE, SWP_NOSIZE,
            SWP_NOZORDER,
        };

        let Some(rect) = ui.input(|i| i.viewport().outer_rect) else {
            return;
        };
        let overlay = prefs.overlay;
        let corner = if overlay {
            prefs.position
        } else {
            Position::Free
        };
        let state = (rect, ui.ctx().pixels_per_point(), overlay, corner);
        if self.observed == Some(state) {
            return;
        }
        let Some(hwnd) = super::opacity::dashboard_window() else {
            return;
        };
        let opening = self.observed.is_none_or(|(_, _, was, _)| was != overlay);
        let mut rc = RECT::default();
        // SAFETY: the HWND was found on this thread. Only inspect this
        // viewport and reposition it without activation, resizing or z-order changes.
        unsafe {
            if IsIconic(hwnd).as_bool()
                || IsZoomed(hwnd).as_bool()
                || GetWindowRect(hwnd, &mut rc).is_err()
            {
                return;
            }
            let here = [rc.left, rc.top];
            let size = [rc.right - rc.left, rc.bottom - rc.top];
            if size[0] <= 0 || size[1] <= 0 {
                return;
            }
            let saved = if overlay {
                prefs.last_position
            } else {
                self.window
            };
            let target = if opening { saved } else { None };
            let screen = match target {
                Some([x, y]) => MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST),
                None => MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST),
            };
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if !GetMonitorInfoW(screen, &mut info).as_bool() {
                return;
            }
            let work = info.rcWork;
            let bounds = [work.left, work.top, work.right, work.bottom];
            let margin = (GetDpiForWindow(hwnd).max(96) / 8) as i32;
            let at = corner.place(target.unwrap_or(here), size, bounds, margin);
            // When a small overlay opens the editor for the first time there
            // is no previous window position, and the inherited corner may
            // put its controls off screen. Fit either mode as it opens.
            // winit can finish changing the frame and client size on the
            // following frame. Fit again when the new size arrives. An
            // ordinary drag changes only the origin and stays unrestricted.
            let resized = self
                .observed
                .is_some_and(|(old, ..)| old.size() != rect.size());
            let place = opening || resized || corner != Position::Free;
            if place && at != here {
                if SetWindowPos(
                    hwnd,
                    None,
                    at[0],
                    at[1],
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_NOSIZE | SWP_NOZORDER,
                )
                .is_err()
                {
                    return;
                }
                ui.ctx().request_repaint();
            }
            self.observed = Some(state);
            let actual = if place { at } else { here };
            if overlay {
                prefs.last_position = Some(actual);
            } else {
                self.window = Some(actual);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Position::*;

    #[test]
    fn every_corner_respects_the_work_area_of_a_monitor_on_the_left() {
        let place =
            |anchor: super::Position| anchor.place([0, 0], [420, 175], [-1920, 48, 0, 1080], 18);
        assert_eq!(place(TopLeft), [-1902, 66]);
        assert_eq!(place(TopRight), [-438, 66]);
        assert_eq!(place(BottomLeft), [-1902, 887]);
        assert_eq!(place(BottomRight), [-438, 887]);
    }

    #[test]
    fn the_first_editor_fits_even_if_it_inherits_a_corner_overlay_position() {
        let work = [0, 0, 1920, 1032];
        for corner in [TopLeft, TopRight, BottomLeft, BottomRight] {
            let start = corner.place([0, 0], [310, 175], work, 12);
            let [x, y] = Free.place(start, [796, 579], work, 12);
            assert!(x >= 0 && y >= 0 && x + 796 <= work[2] && y + 579 <= work[3]);
        }
    }

    #[test]
    fn a_missing_monitor_or_oversized_overlay_keeps_the_title_bar_in_reach() {
        let screen = [0, 0, 1280, 680];
        assert_eq!(Free.place([-1900, 1010], [420, 175], screen, 12), [0, 505]);
        assert_eq!(
            Free.place([i32::MAX, i32::MIN], [420, 175], screen, 12),
            [860, 0]
        );
        assert_eq!(
            BottomRight.place([100, 500], [1500, 900], screen, 12),
            [0, 0]
        );
        assert_eq!(Free.place([100, 70], [420, 175], screen, 12), [100, 70]);
    }
}
