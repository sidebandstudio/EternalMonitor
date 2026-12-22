//! What the home page says while another program holds the stream's port.

use crate::fix::{say, Text};
use crate::i18n::tr;
use crate::startup::port::{Held, HeldBy};

/// What the notice says, naming the program when Windows does. None while
/// this copy's own previous stream still holds the port: it lets go by
/// itself. None too while Windows has refused the port only a few times with
/// no program on it. The port and the rest of what Windows said are in the
/// log.
pub(super) fn port_notice(held: &Held) -> Option<(Text, Text)> {
    let in_the_way = say("Another program is in the way");
    Some(match &held.by {
        HeldBy::OtherCopy => (
            say("EternalMonitor is already running"),
            say("Only one copy can work at a time. Quit the other one, and this one starts by itself."),
        ),
        HeldBy::Program(program) => (
            in_the_way,
            say("{program} uses the connection your iPad needs. Quit {program}, and this starts by itself.").with("program", program),
        ),
        HeldBy::Windows | HeldBy::WindowsService | HeldBy::Unknown => (
            in_the_way,
            say("It uses the connection your iPad needs. Restart the PC to free it."),
        ),
        HeldBy::Blocked { ipv6, .. } => (
            say("Windows won't let your iPad in"),
            match ipv6.as_deref() {
                Some(HeldBy::Program(program)) => say("{program} or a security app may be using the connection. Quit it, and this starts by itself.").with("program", program),
                _ => say("A firewall or security app can do this. Allow EternalMonitor in it."),
            },
        ),
        // Checked again before anything is said.
        HeldBy::ThisCopy | HeldBy::Refused => return None,
    })
}

/// [`port_notice`] in the window's language.
pub(super) fn port_notice_text(held: &Held) -> Option<(String, String)> {
    port_notice(held).map(|(title, body)| (title.shown(), body.shown()))
}

/// The Mac window's: macOS doesn't say which program has the port.
pub(super) fn mac_port_notice_text(held: &Held) -> Option<(String, String)> {
    match &held.by {
        HeldBy::ThisCopy | HeldBy::Refused => None,
        _ => Some((
            tr("Another program is in the way").into(),
            tr("It uses the connection your device needs, and may be another copy of EternalMonitor. Quit it or restart the Mac, and this starts by itself.").into(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(by: HeldBy) -> Option<String> {
        port_notice_text(&Held { port: 9876, by }).map(|(title, body)| format!("{title}. {body}"))
    }

    #[test]
    fn the_program_on_the_port_is_named_and_another_copy_is_not_called_a_program() {
        let vlc = said(HeldBy::Program("VLC media player".into())).unwrap();
        assert!(vlc.contains("Quit VLC media player"), "{vlc}");
        let copy = said(HeldBy::OtherCopy).unwrap();
        assert!(copy.contains("Quit the other one"), "{copy}");
        assert!(!copy.contains("program"), "{copy}");
    }

    /// Nobody can quit Windows, or a program without a name.
    #[test]
    fn without_a_program_to_quit_the_advice_is_a_restart() {
        for by in [HeldBy::Unknown, HeldBy::Windows, HeldBy::WindowsService] {
            let text = said(by.clone()).unwrap();
            assert!(text.contains("Restart the PC"), "{by:?}: {text}");
            assert!(!text.contains("Quit"), "{by:?}: {text}");
        }
    }

    #[test]
    fn this_copy_s_previous_stream_has_no_notice() {
        assert_eq!(said(HeldBy::ThisCopy), None);
        assert_eq!(said(HeldBy::Refused), None);
    }

    /// Windows refuses the port and no program has it: a security app is the
    /// usual reason, or a program on the same port over IPv6.
    #[test]
    fn a_blocked_port_is_windows_doing() {
        let blocked = |ipv6: Option<HeldBy>| {
            said(HeldBy::Blocked {
                code: Some(10013),
                ipv6: ipv6.map(Box::new),
            })
            .unwrap()
        };
        assert!(blocked(None).contains("security app"));
        assert_eq!(blocked(Some(HeldBy::Unknown)), blocked(None));
        assert!(blocked(Some(HeldBy::Program("Steam".into()))).contains("Steam"));
    }
}
