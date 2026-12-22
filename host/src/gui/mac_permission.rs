//! What macOS still wants from the user before it shares the screen or takes
//! input: one sentence with one button, where the Windows window says what is
//! in the way.

use super::connection_check::{Action, InTheWay};
use super::open_system_settings;
#[cfg(target_os = "macos")]
use crate::capture::recovery::CaptureBlock;
use crate::i18n::tr;
#[cfg(target_os = "macos")]
use crate::input::InputBlocked;

/// A permission only the user can give, in System Settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(super) enum Permission {
    ScreenRecording,
    Accessibility,
}

impl Permission {
    /// The one to ask for now. One at a time, and the picture first:
    /// without it there is nothing to control.
    #[cfg(target_os = "macos")]
    pub fn missing(block: Option<CaptureBlock>, input: Option<InputBlocked>) -> Option<Self> {
        if block == Some(CaptureBlock::ScreenRecordingDenied) {
            return Some(Self::ScreenRecording);
        }
        (input == Some(InputBlocked::NoPermission)).then_some(Self::Accessibility)
    }

    pub fn in_the_way(self) -> InTheWay {
        let (status, title, body) = match self {
            Self::ScreenRecording => (
                tr("Screen Recording is off"),
                tr("Your Mac can't share its screen yet"),
                tr("Turn on Screen Recording for EternalMonitor so your device can show this Mac's screen."),
            ),
            Self::Accessibility => (
                tr("Accessibility is off"),
                tr("Your device can't control this Mac yet"),
                tr("Turn on Accessibility for EternalMonitor so your device can control this Mac."),
            ),
        };
        InTheWay {
            status,
            title: title.into(),
            body: body.into(),
            action: Action::Permission(self),
            // Without Accessibility the picture is there.
            still_connects: self == Self::Accessibility,
        }
    }

    /// Opens its page in System Settings. Asking first puts EternalMonitor
    /// in the list there, so the user only switches it on; macOS shows its
    /// own prompt the first time.
    pub fn open_settings(self) {
        #[cfg(target_os = "macos")]
        match self {
            Self::ScreenRecording => {
                objc2_core_graphics::CGRequestScreenCaptureAccess();
            }
            Self::Accessibility => crate::input::mac::cg::ask_for_accessibility(),
        }
        open_system_settings(match self {
            Self::ScreenRecording => "com.apple.preference.security?Privacy_ScreenCapture",
            Self::Accessibility => "com.apple.preference.security?Privacy_Accessibility",
        });
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn a_mac_asks_for_one_permission_at_a_time() {
        let screen = Some(CaptureBlock::ScreenRecordingDenied);
        let control = Some(InputBlocked::NoPermission);
        assert_eq!(
            Permission::missing(screen, control),
            Some(Permission::ScreenRecording)
        );
        assert_eq!(
            Permission::missing(None, control),
            Some(Permission::Accessibility)
        );
        // Neither a locked Mac nor another capture problem is a permission.
        assert_eq!(
            Permission::missing(
                Some(CaptureBlock::NoDisplay),
                Some(InputBlocked::ScreenLocked)
            ),
            None
        );
        assert_eq!(Permission::missing(None, None), None);
    }
}
