//! This program's entry in the text of Claude's settings. The rest of the text
//! stays letter for letter as someone, or Claude, wrote it.

use std::fmt;
use std::ops::Range;

use serde::de::{Deserializer, MapAccess, Visitor};
use serde_json::value::RawValue;
use serde_json::Value;

use super::{Helper, NAME};

const SERVERS: &str = "mcpServers";

/// `text` with the entry of `helper`, or without one. `None` when nothing
/// changes. Settings that aren't as expected are left alone.
pub fn changed(text: &str, helper: Option<&Helper>) -> Result<Option<String>, String> {
    let start = text.len() - text.trim_start_matches('\u{feff}').len();
    let empty = text[start..].trim().is_empty();
    let settings = if empty { "{}" } else { &text[start..] };
    let root = Object::read(settings)?;
    let servers = match root.member(SERVERS) {
        Some(member) => {
            let servers = Object::read(&settings[member.value.clone()]);
            Some((
                member.value.start,
                servers.map_err(|_| format!("{SERVERS} is no object"))?,
            ))
        }
        None => None,
    };
    let (at, new) = match (helper, servers) {
        (None, None) => return Ok(None),
        (None, Some((offset, servers))) => match servers.without(NAME) {
            Some(gone) => (moved(gone, offset), String::new()),
            None => return Ok(None),
        },
        (Some(helper), Some((offset, servers))) => {
            let layout = root.layout(settings).deeper();
            let (at, new) = servers.with(&settings[offset..], NAME, &helper.entry(), layout);
            (moved(at, offset), new)
        }
        (Some(helper), None) => {
            let servers = serde_json::json!({NAME: helper.entry()});
            root.with(settings, SERVERS, &servers, root.layout(settings))
        }
    };
    Ok(Some(
        [
            &text[..start],
            &settings[..at.start],
            &new,
            &settings[at.end..],
        ]
        .concat(),
    ))
}

fn moved(range: Range<usize>, by: usize) -> Range<usize> {
    range.start + by..range.end + by
}

/// Where the parts of an object are in its text.
struct Object {
    /// Between its brackets.
    inside: Range<usize>,
    members: Vec<Member>,
}

struct Member {
    name: String,
    /// Where its name begins.
    start: usize,
    value: Range<usize>,
}

/// How the members of an object are written below each other.
#[derive(Clone)]
struct Layout {
    /// `None`: all on one line.
    line_end: Option<&'static str>,
    /// Before each member, and what one level more adds.
    indent: String,
    step: String,
}

impl Object {
    fn read(text: &str) -> Result<Self, String> {
        struct Members;
        impl<'de> Visitor<'de> for Members {
            type Value = Vec<(String, &'de RawValue)>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an object")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut members = Vec::new();
                while let Some(member) = map.next_entry()? {
                    members.push(member);
                }
                Ok(members)
            }
        }
        let mut read = serde_json::Deserializer::from_str(text);
        let found = read
            .deserialize_map(Members)
            .and_then(|found| read.end().map(|()| found))
            .map_err(|error| error.to_string())?;
        // It is one, so it has both brackets.
        let inside = text.find('{').unwrap_or(0) + 1..text.rfind('}').unwrap_or(0);
        let mut end = inside.start;
        let members = found
            .into_iter()
            .map(|(name, value)| {
                let from = value.get().as_ptr() as usize - text.as_ptr() as usize;
                let before = text[end..].find('"').unwrap_or(0);
                let member = Member {
                    name,
                    start: end + before,
                    value: from..from + value.get().len(),
                };
                end = member.value.end;
                member
            })
            .collect();
        Ok(Self { inside, members })
    }

    /// Of two with the same name the last counts.
    fn member(&self, name: &str) -> Option<&Member> {
        self.members.iter().rfind(|member| member.name == name)
    }

    /// What to take out for the member `name` to be gone.
    fn without(&self, name: &str) -> Option<Range<usize>> {
        let at = self.members.iter().rposition(|m| m.name == name)?;
        let member = &self.members[at];
        Some(match (at.checked_sub(1), self.members.get(at + 1)) {
            (_, Some(next)) => member.start..next.start,
            (Some(before), None) => self.members[before].value.end..member.value.end,
            (None, None) => self.inside.clone(),
        })
    }

    /// What to put where in `text`, for `name` to be `value`.
    fn with(
        &self,
        text: &str,
        name: &str,
        value: &Value,
        layout: Layout,
    ) -> (Range<usize>, String) {
        let written = layout.write(value);
        if let Some(member) = self.member(name) {
            return (member.value.clone(), written);
        }
        let named = format!("{}: {written}", Value::from(name));
        match (self.members.first(), self.members.last()) {
            (Some(first), Some(last)) => {
                let gap = &text[self.inside.start..first.start];
                let gap = match (gap, &layout.line_end) {
                    ("", None) => " ",
                    (gap, _) => gap,
                };
                let end = last.value.end;
                (end..end, format!(",{gap}{named}"))
            }
            _ => {
                let (before, after) = layout.around();
                (self.inside.clone(), format!("{before}{named}{after}"))
            }
        }
    }

    /// As its first member is written. An empty one is written anew.
    fn layout(&self, text: &str) -> Layout {
        let Some(first) = self.members.first() else {
            return Layout {
                line_end: Some("\n"),
                indent: "  ".into(),
                step: "  ".into(),
            };
        };
        let gap = &text[self.inside.start..first.start];
        let indent = gap.rfind('\n').map(|at| gap[at + 1..].to_owned());
        Layout {
            line_end: indent
                .is_some()
                .then(|| if gap.contains("\r\n") { "\r\n" } else { "\n" }),
            step: indent.clone().unwrap_or_default(),
            indent: indent.unwrap_or_default(),
        }
    }
}

impl Layout {
    fn deeper(mut self) -> Self {
        self.indent += &self.step;
        self
    }

    /// Before the first member of an empty object, and after the last.
    fn around(&self) -> (String, String) {
        let Some(line_end) = self.line_end else {
            return Default::default();
        };
        let outer = &self.indent[..self.indent.len() - self.step.len()];
        (
            format!("{line_end}{}", self.indent),
            format!("{line_end}{outer}"),
        )
    }

    /// The value of a member.
    fn write(&self, value: &Value) -> String {
        let (Some(line_end), Value::Object(members)) = (self.line_end, value) else {
            return value.to_string();
        };
        let inner = self.clone().deeper();
        let members: Vec<_> = members
            .iter()
            .map(|(name, value)| {
                let name = Value::from(name.as_str());
                format!("{}{name}: {}", inner.indent, inner.write(value))
            })
            .collect();
        let members = members.join(&format!(",{line_end}"));
        format!("{{{line_end}{members}{line_end}{}}}", self.indent)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn helper() -> Helper {
        Helper {
            program: r"C:\Program Files\EternalMonitor\EternalMonitor-host.exe".into(),
            place: "ab12".into(),
            key: "0f".repeat(32),
        }
    }

    fn parsed(text: &str) -> Value {
        serde_json::from_str(text.trim_start_matches('\u{feff}')).unwrap()
    }

    fn with(text: &str) -> String {
        changed(text, Some(&helper())).unwrap().unwrap()
    }

    #[test]
    fn the_rest_of_claudes_settings_stays_letter_for_letter() {
        for before in [
            // As Claude writes it, and as people do.
            "{\n  \"zoom\": 1.10,\n  \"mcpServers\": {\n    \"zeta\": {\n      \"command\": \"z\"\n    },\n    \"alpha\": {}\n  },\n  \"big\": 12345678901234567890123\n}\n",
            "\u{feff}{\r\n\t\"mcpServers\": {\r\n\t\t\"zeta\": {\"env\": {\"B\": \"1\", \"A\": \"}\"}}\r\n\t},\r\n\t\"account\": 1e2\r\n}\r\n",
            r#"{"theme":"dark","mcpServers":{"files":{"command":"npx","args":["-y"]}}}"#,
            r#"{ "mcpServers" : { "a\"b" : 1 , "c" : [ ] } , "x" : "mcpServers" }"#,
            "{\n    \"mcpServers\": {},\n    \"x\": 1\n}",
        ] {
            let with = with(before);
            let entry = &parsed(&with)["mcpServers"][NAME];
            assert_eq!(entry["args"], json!(["--agent", "ab12"]), "{with}");
            assert_eq!(entry["env"]["ETERNAL_AGENT_KEY"], "0f".repeat(32));
            let without = changed(&with, None).unwrap().unwrap();
            assert_eq!(without, before, "from {with}");
            assert_eq!(changed(before, None), Ok(None), "nothing to take out");
            // Connected again, only the entry's value is new.
            assert_eq!(super::changed(&with, Some(&helper())), Ok(Some(with)));
        }
    }

    #[test]
    fn the_entry_is_written_as_the_others_are() {
        let before = "{\r\n  \"mcpServers\": {\r\n    \"a\": 1\r\n  }\r\n}";
        let program = r"C:\\Program Files\\EternalMonitor\\EternalMonitor-host.exe";
        let expected = format!(
            "{{\r\n  \"mcpServers\": {{\r\n    \"a\": 1,\r\n    \"eternalmonitor\": {{\r\n      \"args\": [\"--agent\",\"ab12\"],\r\n      \"command\": \"{program}\",\r\n      \"env\": {{\r\n        \"ETERNAL_AGENT_KEY\": \"{}\"\r\n      }}\r\n    }}\r\n  }}\r\n}}",
            "0f".repeat(32)
        );
        assert_eq!(with(before), expected);
        assert!(!with(r#"{"a":1}"#).contains('\n'), "all on one line");
    }

    #[test]
    fn settings_without_servers_get_the_entry_at_the_end() {
        for (before, first) in [
            ("", None),
            (" \n", None),
            ("{}", None),
            ("\u{feff}{}", None),
            (
                "{\n  \"theme\": \"dark\"\n}\n",
                Some("{\n  \"theme\": \"dark\",\n  \"mcpServers\": {\n    \"eternalmonitor\""),
            ),
            (
                r#"{"theme":"dark"}"#,
                Some(r#"{"theme":"dark", "mcpServers": {"eternalmonitor""#),
            ),
        ] {
            let with = with(before);
            assert!(parsed(&with)["mcpServers"][NAME].is_object(), "{with}");
            assert!(with.starts_with(first.unwrap_or_default()), "{with}");
            assert_eq!(with.starts_with('\u{feff}'), before.starts_with('\u{feff}'));
        }
    }

    #[test]
    fn the_entry_is_taken_out_from_every_place() {
        let ours = r#""eternalmonitor":{"command":"old","mine":[1,"}"]}"#;
        for (before, after) in [
            (format!("{{{ours}}}"), "{}"),
            (format!(r#"{{{ours},"b":2}}"#), r#"{"b":2}"#),
            (format!(r#"{{"a":1,{ours},"b":2}}"#), r#"{"a":1,"b":2}"#),
            (format!(r#"{{"a":1 , {ours} }}"#), r#"{"a":1 }"#),
        ] {
            let text = |servers: &str| format!(r#"{{"mcpServers":{servers},"x":1}}"#);
            assert_eq!(changed(&text(&before), None), Ok(Some(text(after))));
        }
    }

    #[test]
    fn broken_settings_are_left_alone() {
        for broken in [
            "{",
            "[]",
            r#"{"mcpServers":[]}"#,
            r#"{"mcpServers":null}"#,
            r#"{"mcpServers":{"a":1},}"#,
            "{} {}",
            "// a note\n{}",
        ] {
            assert!(changed(broken, Some(&helper())).is_err(), "{broken:?}");
        }
    }
}
