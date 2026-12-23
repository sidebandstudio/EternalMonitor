//! Installs Apple Devices from the Microsoft Store, through winget's own
//! interface: no window of the Store's, and the progress shows in ours. The
//! user has said yes to the terms by clicking Install below them.

#[cfg(windows)]
mod windows;
#[cfg(windows)]
#[allow(clippy::all, dead_code, non_snake_case, non_upper_case_globals)]
mod winget;

#[cfg(windows)]
pub use windows::start;

use super::way::NotInstalled;
use super::STORE_TERMS;

/// Whether each of these terms, a text or an address, is one of those that
/// stand above **Install**.
fn all_shown(terms: &[(String, String)]) -> bool {
    terms.iter().all(|(text, url)| {
        let url = url.trim().trim_end_matches('/');
        text.trim().is_empty()
            && STORE_TERMS
                .iter()
                .any(|shown| shown.eq_ignore_ascii_case(url))
    })
}

/// Why an installation ended, by the code Windows or winget gave.
fn why(code: u32) -> NotInstalled {
    match code {
        // winget isn't there, or the Store isn't one of its sources.
        0x8004_0154 | 0x8000_4002 | 0x8A15_0012 | 0x8A15_0045 => NotInstalled::NoStore,
        // Its own, Windows' and the Store's word for a policy.
        0x8A15_003A | 0x8A15_0038 | 0x8007_04EC | 0x8007_0005 => NotInstalled::Blocked,
        // No version for this Windows.
        0x8A15_0010 | 0x8A15_0043 | 0x8007_3CFD => NotInstalled::OldWindows,
        0x8007_0070 | 0x8A15_0105 | 0x8007_3D04 => NotInstalled::NoSpace,
        0x8A15_0107 => NotInstalled::Offline,
        // WinHTTP's and WinINet's, all about a connection.
        0x8007_2EE0..=0x8007_2F9F => NotInstalled::Offline,
        _ => NotInstalled::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_terms_in_our_window_are_agreed_to() {
        let term = |text: &str, url: &str| (text.to_string(), url.to_string());
        let mut terms: Vec<_> = STORE_TERMS.iter().map(|url| term("", url)).collect();
        assert!(all_shown(&terms) && all_shown(&terms[1..]) && all_shown(&[]));
        terms[0].1 += "/";
        assert!(all_shown(&terms));
        for other in [
            term("", "https://aka.ms/other-terms"),
            term("And one more thing.", STORE_TERMS[0]),
            term("Only a text", ""),
        ] {
            assert!(!all_shown(&[terms[1].clone(), other]));
        }
    }

    #[test]
    fn what_windows_says_becomes_one_of_a_few_reasons() {
        for (code, reason) in [
            (0x8004_0154, NotInstalled::NoStore),
            (0x8007_04EC, NotInstalled::Blocked),
            (0x8A15_0010, NotInstalled::OldWindows),
            (0x8007_0070, NotInstalled::NoSpace),
            (0x8007_2EE7, NotInstalled::Offline),
            (0x8007_2EFD, NotInstalled::Offline),
            (0x8000_4005, NotInstalled::Other),
        ] {
            assert_eq!(why(code), reason, "{code:#x}");
        }
    }
}
