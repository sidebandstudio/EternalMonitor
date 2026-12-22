//! Tray controls use the same stream state and command rules as the Stream page.
//! Coordinates are physical pixels, including on displays left of the primary.
use super::super::StreamState;
use crate::control::{SupervisorCommand, VddStatus};
use crate::i18n::{self, tr};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Button {
    Open,
    Power,
    Mirror,
    Extend,
    Restart,
    Quit,
}

impl Button {
    pub(super) const ALL: [Self; 6] = [
        Self::Open,
        Self::Power,
        Self::Mirror,
        Self::Extend,
        Self::Restart,
        Self::Quit,
    ];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TrayAction {
    Open,
    Mode(bool),
    Stream(SupervisorCommand, u64),
    Quit,
}

/// Keep device names out of menu commands. A disconnected iPad's name
/// must never turn the power button back into Stop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct TraySnapshot {
    pub state: StreamState,
    pub attempt: u64,
    pub second: bool,
    pub tablet: bool,
    pub vdd: VddStatus,
    pub device: String,
    pub link: &'static str,
    pub fps: u32,
    pub display: String,
}

/// Windows shapes and orders the characters itself.
pub(super) fn label(key: &'static str) -> &'static str {
    let text = tr(key);
    i18n::logical(text).unwrap_or(text)
}

impl TraySnapshot {
    pub fn action(&self, button: Button) -> Option<TrayAction> {
        use SupervisorCommand::{Restart, Start, Stop};
        let command = match button {
            Button::Open => return Some(TrayAction::Open),
            Button::Quit => return Some(TrayAction::Quit),
            Button::Mirror => return Some(TrayAction::Mode(false)),
            Button::Extend => return Some(TrayAction::Mode(true)),
            Button::Power if self.state == StreamState::Off => Start,
            Button::Power => Stop,
            Button::Restart => Restart,
        };
        self.state
            .header_commands()
            .contains(&command)
            .then_some(TrayAction::Stream(command, self.attempt))
    }

    pub fn caption(&self, button: Button) -> &'static str {
        label(match button {
            Button::Open => "Open",
            Button::Power if self.state == StreamState::Off => "Start",
            Button::Power => "Stop",
            Button::Mirror => "Mirror my screen",
            Button::Extend => "Second screen",
            Button::Restart => "Restart stream",
            Button::Quit => "Quit",
        })
    }

    pub fn title(&self) -> &str {
        use StreamState::*;
        match self.state {
            Ready => label("Ready"),
            Off => label("Streaming is off"),
            Starting => label("Starting stream…"),
            WaitingForPort => label("Waiting for port"),
            Recovering => label("Restarting stream…"),
            ShuttingDown => label("Stopping stream…"),
            Streaming | Paused if self.device.trim().is_empty() => label("Connected iPad"),
            Streaming | Paused => &self.device,
        }
    }

    pub fn detail(&self) -> String {
        use StreamState::*;
        match self.state {
            Streaming if self.tablet => format!("{} · {}", label("Graphics tablet"), self.link),
            Streaming => format!("{} · {} · {} fps", label("Streaming"), self.link, self.fps),
            Paused => format!("{} · {}", label("Paused"), self.link),
            Ready => label("Waiting for an iPad").into(),
            WaitingForPort | Recovering => label("Retrying automatically").into(),
            Off => label("No iPad connected").into(),
            Starting | ShuttingDown => String::new(),
        }
    }

    pub fn mirroring_instead(&self) -> bool {
        self.second
            && matches!(self.state, StreamState::Streaming | StreamState::Paused)
            && self.vdd != VddStatus::Active
    }

    pub fn checked_mode(&self) -> Button {
        if self.second && !self.mirroring_instead() {
            Button::Extend
        } else {
            Button::Mirror
        }
    }

    // Owner-drawn status text isn't a separate Windows control. Include it
    // and the active display in the window name for screen readers.
    pub fn window_name(&self) -> String {
        let detail = self.detail();
        [
            "EternalMonitor",
            self.title(),
            &detail,
            if self.tablet {
                label("Graphics tablet")
            } else {
                self.caption(self.checked_mode())
            },
        ]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
    }

    pub fn hint(&self) -> String {
        if self.tablet {
            return format!("{} · {}", label("Graphics tablet"), label("Input only"));
        }
        if self.mirroring_instead() {
            return if matches!(self.vdd, VddStatus::Failed | VddStatus::TaskFailed) {
                label("Second screen unavailable. Mirroring instead.")
            } else {
                label("Mirroring until the second screen is available.")
            }
            .into();
        }
        if self.second {
            return label("Move windows onto your iPad.").into();
        }
        let output = self.display.rsplit('\\').next().unwrap_or_default();
        if output.is_empty() {
            label("The iPad shows the same picture as your main screen.").into()
        } else {
            let mode = if matches!(self.state, StreamState::Streaming | StreamState::Paused) {
                label("Mirroring")
            } else {
                label("Mirror my screen")
            };
            format!("{mode} · {output}")
        }
    }
}

/// Work-area bounds in physical pixels `(left, top, right, bottom)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Bounds {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

/// Places a popup of size `(width, height)` near `(cursor_x, cursor_y)` inside `work`.
pub(super) fn place_popup(
    cursor_x: i32,
    cursor_y: i32,
    width: i32,
    height: i32,
    work: Bounds,
    margin: i32,
) -> (i32, i32) {
    let min_x = work.left + margin;
    let max_x = (work.right - width - margin).max(min_x);
    let min_y = work.top + margin;
    let max_y = (work.bottom - height - margin).max(min_y);

    // Prefer opening above the cursor when near the bottom taskbar; otherwise below.
    let prefer_above = cursor_y + height + margin > work.bottom && cursor_y - height >= min_y;
    let raw_y = if prefer_above {
        cursor_y - height
    } else {
        cursor_y
    };

    // Prefer opening to the right unless clipped by the right edge.
    let raw_x = if cursor_x + width + margin > work.right && cursor_x - width >= min_x {
        cursor_x - width
    } else {
        cursor_x
    };

    (raw_x.clamp(min_x, max_x), raw_y.clamp(min_y, max_y))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(state: StreamState) -> TraySnapshot {
        TraySnapshot {
            state,
            attempt: 41,
            second: false,
            tablet: false,
            vdd: VddStatus::Inactive,
            device: "iPad Pro".into(),
            link: "USB",
            fps: 60,
            display: r"\\.\DISPLAY2 (1920x1080)".into(),
        }
    }

    #[test]
    fn the_same_commands_are_available_in_the_window_and_tray() {
        use StreamState::*;
        for state in [
            Off,
            Ready,
            Starting,
            Streaming,
            Paused,
            WaitingForPort,
            Recovering,
            ShuttingDown,
        ] {
            let view = snapshot(state);
            let mut commands = Vec::new();
            for button in Button::ALL {
                assert!(!view.caption(button).is_empty());
                if let Some(TrayAction::Stream(command, attempt)) = view.action(button) {
                    assert_eq!(attempt, 41);
                    commands.push(command);
                }
            }
            assert_eq!(commands, state.header_commands());
            assert_eq!(view.action(Button::Open), Some(TrayAction::Open));
            assert_eq!(view.action(Button::Quit), Some(TrayAction::Quit));
            assert_eq!(view.action(Button::Mirror), Some(TrayAction::Mode(false)));
            assert_eq!(view.action(Button::Extend), Some(TrayAction::Mode(true)));
            assert!(!view.title().is_empty());
        }
    }

    #[test]
    fn shows_what_is_being_shared_even_when_second_screen_falls_back() {
        let mut view = snapshot(StreamState::Streaming);
        assert_eq!(view.title(), "iPad Pro");
        assert_eq!(view.detail(), "Streaming · USB · 60 fps");
        assert_eq!(view.hint(), "Mirroring · DISPLAY2 (1920x1080)");
        view.second = true;
        for vdd in [VddStatus::Failed, VddStatus::TaskFailed] {
            view.vdd = vdd;
            assert!(view.mirroring_instead());
            assert_eq!(view.checked_mode(), Button::Mirror);
            assert!(view.window_name().contains("Mirror my screen"));
            assert_eq!(view.hint(), "Second screen unavailable. Mirroring instead.");
        }
        view.vdd = VddStatus::Attaching;
        assert!(view.hint().contains("Mirroring"));
        view.vdd = VddStatus::Active;
        assert!(!view.mirroring_instead());
        assert_eq!(view.checked_mode(), Button::Extend);
        assert!(view
            .window_name()
            .contains("iPad Pro · Streaming · USB · 60 fps · Second screen"));
        assert_eq!(view.hint(), "Move windows onto your iPad.");
        view.state = StreamState::Off;
        assert_ne!(view.title(), view.device);
        assert!(!view.detail().contains("fps"));
    }

    #[test]
    fn popup_placement_on_a_monitor_left_of_the_main_screen() {
        let work = Bounds {
            left: -1920,
            top: -120,
            right: 0,
            bottom: 920,
        };
        for (x, y) in [(-1890, -110), (-16, 914), (-680, 510)] {
            let (x, y) = place_popup(x, y, 668, 636, work, 12);
            assert!((work.left + 12..=work.right - 668 - 12).contains(&x));
            assert!((work.top + 12..=work.bottom - 636 - 12).contains(&y));
        }
    }

    #[test]
    fn popup_placement_stays_inside_monitor_work_area() {
        let work = Bounds {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1032,
        };
        // Bottom-right taskbar tray click should open above and left of cursor, clamped inside work area.
        let (x, y) = place_popup(1880, 1020, 252, 280, work, 6);
        assert!(x >= work.left + 6 && x + 252 <= work.right - 6, "x={x}");
        assert!(y >= work.top + 6 && y + 280 <= work.bottom - 6, "y={y}");
        assert!(
            y < 1020,
            "expected popup above cursor near bottom edge, y={y}"
        );

        // Top-left click should open cleanly inside bounds.
        let (x, y) = place_popup(10, 10, 252, 280, work, 6);
        assert_eq!((x, y), (10, 10));
    }
}
