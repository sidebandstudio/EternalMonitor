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
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(super) enum Permission {
    ScreenRecording,
    LocalNetwork,
    Accessibility,
}

impl Permission {
    /// The one to ask for now. One at a time, and the picture first:
    /// without it there is nothing to control. `unreachable`: no device is
    /// connected, and one could only be by cable.
    #[cfg(target_os = "macos")]
    pub fn missing(
        block: Option<CaptureBlock>,
        unreachable: bool,
        input: Option<InputBlocked>,
    ) -> Option<Self> {
        if block == Some(CaptureBlock::ScreenRecordingDenied) {
            return Some(Self::ScreenRecording);
        }
        if unreachable {
            return Some(Self::LocalNetwork);
        }
        (input == Some(InputBlocked::NoPermission)).then_some(Self::Accessibility)
    }

    /// `sent`: the user went to System Settings for Screen Recording. macOS
    /// tells an app that runs only when it opens again.
    pub fn in_the_way(self, sent: bool) -> InTheWay {
        let reopen = sent && self == Self::ScreenRecording;
        let (status, title, body) = match self {
            Self::ScreenRecording if reopen => (
                tr("Screen Recording is off"),
                tr("Turned it on? Open EternalMonitor again"),
                tr("macOS shares the screen once the app has been opened again."),
            ),
            Self::ScreenRecording => (
                tr("Screen Recording is off"),
                tr("Your Mac can't share its screen yet"),
                tr("Turn on Screen Recording for EternalMonitor so your device can show this Mac's screen."),
            ),
            Self::LocalNetwork => (
                tr("Local Network is off"),
                tr("Your device can't find this Mac on the network"),
                tr("Turn on Local Network for EternalMonitor, or connect your device with a cable."),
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
            action: if reopen {
                Action::Reopen
            } else {
                Action::Permission(self)
            },
            // Without Accessibility the picture is there. Without Local
            // Network the code leads nowhere: only a cable works.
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
            // It is in the list since it was refused.
            Self::LocalNetwork => {}
        }
        open_system_settings(self.page());
    }

    fn page(self) -> &'static str {
        match self {
            Self::ScreenRecording => "com.apple.preference.security?Privacy_ScreenCapture",
            Self::LocalNetwork => "com.apple.preference.security?Privacy_LocalNetwork",
            Self::Accessibility => "com.apple.preference.security?Privacy_Accessibility",
        }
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
            Permission::missing(screen, true, control),
            Some(Permission::ScreenRecording)
        );
        assert_eq!(
            Permission::missing(None, true, control),
            Some(Permission::LocalNetwork)
        );
        assert_eq!(
            Permission::missing(None, false, control),
            Some(Permission::Accessibility)
        );
        // Neither a locked Mac nor another capture problem is a permission.
        assert_eq!(
            Permission::missing(
                Some(CaptureBlock::NoDisplay),
                false,
                Some(InputBlocked::ScreenLocked)
            ),
            None
        );
        assert_eq!(Permission::missing(None, false, None), None);
    }

    /// Each button opens the page of its own permission, under a name that
    /// System Settings knows.
    #[test]
    fn each_permission_opens_its_own_page() {
        let settings = std::fs::read(
            "/System/Library/ExtensionKit/Extensions/SecurityPrivacyExtension.appex/Contents/MacOS/SecurityPrivacyExtension",
        )
        .unwrap();
        for (permission, page) in [
            (Permission::ScreenRecording, "Privacy_ScreenCapture"),
            (Permission::Accessibility, "Privacy_Accessibility"),
        ] {
            assert_eq!(
                permission.page(),
                format!("com.apple.preference.security?{page}")
            );
            let name = [page.as_bytes(), b"\0"].concat();
            assert!(settings.windows(name.len()).any(|bytes| bytes == name));
        }
    }
}
