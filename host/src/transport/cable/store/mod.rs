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

/// What the Store wants a yes to: each line has a name, and a text or an
/// address.
struct Term {
    label: String,
    text: String,
    url: String,
}

impl Term {
    /// It stands above **Install**.
    fn is_shown(&self) -> bool {
        let url = self.url.trim().trim_end_matches('/');
        let mut shown = STORE_TERMS.iter();
        self.text.trim().is_empty() && shown.any(|shown| shown.eq_ignore_ascii_case(url))
    }

    /// The Store lists these beside the terms, in English everywhere. Nobody
    /// agrees to anything with them.
    fn only_describes(&self) -> bool {
        let known = match self.label.trim() {
            "Category" | "Free Trial" => true,
            "Pricing" => self.text.trim() == "Free",
            _ => false,
        };
        known && self.url.trim().is_empty()
    }
}

/// Whether the user, who has clicked **Install**, has agreed to all of these.
fn agreed(terms: &[Term]) -> bool {
    let mut terms = terms.iter();
    terms.all(|term| term.is_shown() || term.only_describes())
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

    fn term(label: &str, text: &str, url: &str) -> Term {
        let [label, text, url] = [label, text, url].map(str::to_string);
        Term { label, text, url }
    }

    /// As the Store has them for Apple Devices, and for itself.
    #[test]
    fn the_store_s_own_lines_are_agreed_to() {
        let transaction = "https://aka.ms/microsoft-store-terms-of-transaction";
        let itself = [term("Terms of Transaction", "", transaction)];
        let seizure = "https://aka.ms/microsoft-store-seizure-warning";
        let license = "https://aka.ms/microsoft-store-license";
        let apple_devices = [
            term("Category", "Utilities & tools", ""),
            term("Pricing", "Free", ""),
            term("Free Trial", "No", ""),
            term("Terms of Transaction", "", transaction),
            term("Seizure Warning", "", seizure),
            term("Store License Terms", "", license),
        ];
        assert!(agreed(&itself) && agreed(&apple_devices) && agreed(&[]));
    }

    #[test]
    fn nothing_else_is_agreed_to() {
        for other in [
            term("Terms of Transaction", "", "https://aka.ms/other-terms"),
            term("License", "And one more thing.", STORE_TERMS[0]),
            term("License", "Only a text", ""),
            term("Pricing", "9.99", ""),
            term("Pricing", "", ""),
            term(
                "Category",
                "Utilities & tools",
                "https://aka.ms/other-terms",
            ),
            term("", "Free", ""),
        ] {
            assert!(!agreed(&[term("Pricing", "Free", ""), other]));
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
