//! The report after "Fix it": what the person wanted, what was checked and
//! tried, and the details support asks for. It goes the way feedback goes,
//! as an email from the person's own app or as text to paste, and they can
//! read it first.

use super::{Line, Mark, Problem, Text};
use crate::feedback::{self, Details, Kind};

/// What the person was trying to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Goal {
    SecondScreen,
    Mirror,
    Draw,
    Cable,
    Connect,
}

impl Goal {
    pub const ALL: [Self; 5] = [
        Self::SecondScreen,
        Self::Mirror,
        Self::Draw,
        Self::Cable,
        Self::Connect,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::SecondScreen => "Use a second screen",
            Self::Mirror => "Mirror my PC",
            Self::Draw => "Draw",
            Self::Cable => "Use a cable",
            Self::Connect => "Just connect",
        }
    }
}

pub fn problem_label(problem: Problem) -> &'static str {
    match problem {
        Problem::Reach => "Your iPad can't reach this PC",
        Problem::Cable => "The cable doesn't work",
        Problem::SecondScreen => "The second screen didn't start",
        Problem::Picture | Problem::Unsure => "The picture freezes, lags or looks wrong",
    }
}

/// Everything a report says, but for the logs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub goal: Option<Goal>,
    pub problem: Problem,
    pub lines: Vec<Line>,
    /// What the person was asked to do.
    pub told: Option<(Text, Text)>,
    pub details: Details,
    /// Names and addresses stay in only when the person says so.
    pub names: bool,
}

impl Report {
    fn message(&self) -> String {
        let mut text = format!("What happened: {}", problem_label(self.problem));
        if let Some(goal) = self.goal {
            text = format!("I was trying to: {}\n{text}", goal.label());
        }
        text.push_str("\n\nChecked and tried:");
        for line in &self.lines {
            text.push_str(&format!("\n- {}", line.title.english()));
            if let Some((mark, result)) = &line.result {
                let failed = if *mark == Mark::Bad { " (x)" } else { "" };
                text.push_str(&format!(": {}{failed}", result.english()));
            }
        }
        if let Some((title, body)) = &self.told {
            text.push_str(&format!(
                "\n\nWhat it said: {}. {}",
                title.english(),
                body.english()
            ));
        }
        self.cleaned(&text)
    }

    fn cleaned(&self, text: &str) -> String {
        if self.names {
            text.to_string()
        } else {
            // The log's own warning isn't true of this one.
            let text = text.replace(
                crate::logging::NAMES_HINT,
                "Names and addresses are left out.",
            );
            without_addresses(&crate::telemetry::leave_out_names(&text))
        }
    }

    /// The link for the email app, cut short when all of it is too long.
    pub fn email(&self) -> String {
        feedback::mailto(
            self.details.platform,
            Kind::Problem,
            &self.message(),
            Some(&self.details),
        )
        .0
    }

    /// All of it, with `logs`, the app's recent log.
    pub fn full(&self, logs: Option<&str>) -> String {
        let text = feedback::full_text(
            self.details.platform,
            Kind::Problem,
            &self.message(),
            Some(&self.details),
        );
        match logs {
            Some(logs) => feedback::with_logs(&text, &self.cleaned(logs)),
            None => text,
        }
    }
}

const ADDRESS: &str = "%ADDRESS%";
/// Names that routers and Bonjour give, by how they end.
const LOCAL_NAMES: [&str; 5] = [".local", ".lan", ".home", ".internal", ".home.arpa"];

/// `text` with every network address and local network name replaced.
/// `0.0.0.0` and `127.0.0.1` are the same on every PC and stay.
fn without_addresses(text: &str) -> String {
    let part_of_name = |c: char| c.is_alphanumeric() || matches!(c, '.' | ':' | '-' | '_' | '%');
    let mut out = String::with_capacity(text.len());
    let mut word = String::new();
    for c in text.chars().map(Some).chain([None]) {
        match c {
            Some(c) if part_of_name(c) => word.push(c),
            _ => {
                out.push_str(&without_address(&word));
                word.clear();
                out.extend(c);
            }
        }
    }
    out
}

fn without_address(word: &str) -> String {
    use std::net::{IpAddr, Ipv6Addr, SocketAddrV4};
    // The end of a sentence, or `address:` in front of what it said.
    let bare = word.trim_end_matches(['.', ':']);
    let bare = if bare.is_empty() { word } else { bare };
    let end = &word[bare.len()..];
    // `fe80::1%12` names the adapter.
    let (host, scope) = bare.split_once('%').unwrap_or((bare, ""));
    let private = |ip: IpAddr| !ip.is_unspecified() && !ip.is_loopback();
    if let Ok(address) = bare.parse::<SocketAddrV4>() {
        return if private((*address.ip()).into()) {
            format!("{ADDRESS}:{}{end}", address.port())
        } else {
            word.to_string()
        };
    }
    let v6 = host.contains(':') && host.parse::<Ipv6Addr>().is_ok_and(|ip| private(ip.into()));
    let v4 = scope.is_empty()
        && host
            .parse::<std::net::Ipv4Addr>()
            .is_ok_and(|ip| private(ip.into()));
    let lower = bare.split(':').next().unwrap_or(bare).to_lowercase();
    let named = LOCAL_NAMES
        .iter()
        .any(|ending| lower.len() > ending.len() && lower.ends_with(ending));
    if v4 || v6 || named {
        format!("{ADDRESS}{end}")
    } else {
        word.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::super::{say, Step};
    use super::*;
    use crate::gui::Platform;

    fn report() -> Report {
        Report {
            goal: Some(Goal::SecondScreen),
            problem: Problem::SecondScreen,
            lines: vec![
                Line {
                    step: Step::Driver,
                    title: say("Second screen driver"),
                    note: None,
                    result: Some((Mark::Good, say("Installed"))),
                },
                Line {
                    step: Step::StartAgain,
                    title: say("Starting it again"),
                    note: None,
                    result: Some((Mark::Bad, say("No picture"))),
                },
            ],
            told: Some((
                say("Another program is in the way"),
                say("Quit {program}.").with("program", "Test program"),
            )),
            details: Details {
                platform: Platform::Windows,
                app_version: "0.4.0".into(),
                windows: Some("Windows 11 24H2 (build 26100.2894)".into()),
                graphics: vec!["Test graphics".into()],
                mode: "Second screen",
                ipad: None,
            },
            names: false,
        }
    }

    #[test]
    fn it_says_what_was_wanted_what_happened_and_what_was_tried() {
        let text = report().full(None);
        for said in [
            "I was trying to: Use a second screen",
            "What happened: The second screen didn't start",
            "- Second screen driver: Installed\n",
            "- Starting it again: No picture (x)",
            "What it said: Another program is in the way. Quit Test program.",
            "Windows 11 24H2",
        ] {
            assert!(text.contains(said), "{said:?} in {text}");
        }
        assert!(!text.to_lowercase().contains("reference"));
        assert!(report().email().starts_with("mailto:"));
        assert!(report().email().len() <= feedback::MAILTO_LIMIT);
    }

    #[test]
    fn addresses_stay_out_unless_the_person_wants_them_in() {
        let log = &format!(
            "{}\n{}",
            crate::logging::NAMES_HINT,
            "12:41:07 INFO peer=192.168.1.23:9876 v6=fe80::1c2a:9ff%12 host=studio.local \
                   app=0.3.8 build=26100.2894 driver=32.0.15.6094 on 0.0.0.0:9876, done 10.0.0.7."
        );
        let hidden = report().full(Some(log));
        assert!(
            hidden.contains(
                "12:41:07 INFO peer=%ADDRESS%:9876 v6=%ADDRESS% host=%ADDRESS% app=0.3.8 \
                 build=26100.2894 driver=32.0.15.6094 on 0.0.0.0:9876, done %ADDRESS%."
            ),
            "{hidden}"
        );
        assert!(!hidden.contains(crate::logging::NAMES_HINT));
        let shown = Report {
            names: true,
            ..report()
        };
        assert!(shown.full(Some(log)).contains(log.as_str()));
    }
}
