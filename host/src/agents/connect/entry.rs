//! This program's entry in the JSON text of an agent's settings. The rest of
//! the text stays letter for letter as someone, or the agent, wrote it.

use std::borrow::Cow;
use std::fmt;
use std::ops::Range;

use serde::de::{Deserializer, MapAccess, Visitor};
use serde_json::value::RawValue;
use serde_json::Value;

use super::{bridge, NAME};

const SERVERS: &str = "mcpServers";

/// `text` with `entry` for this program, or without one. `None` when nothing
/// changes. Settings that aren't as expected are left alone. `comments`: this
/// agent reads a file that has some. Of an entry that is there only the
/// program, its arguments and the key change: the rest is the person's.
pub fn changed(
    text: &str,
    entry: Option<&Value>,
    comments: bool,
) -> Result<Option<String>, String> {
    let start = text.len() - text.trim_start_matches('\u{feff}').len();
    let empty = text[start..].trim().is_empty();
    let settings = if empty { "{}" } else { &text[start..] };
    let new = match entry {
        None => without(settings, NAME, comments)?,
        Some(entry) if of(settings, comments).is_some_and(|there| there.is_object()) => {
            let mut new = settings.to_owned();
            for part in [&["command"][..], &["args"], &["env", bridge::KEY]] {
                let value = part.iter().fold(entry, |value, name| &value[name]);
                let path: Vec<_> = [SERVERS, NAME].iter().chain(part).copied().collect();
                new = with(&new, &path, value, comments)?;
            }
            Some(new)
        }
        Some(entry) => Some(with(settings, &[SERVERS, NAME], entry, comments)?),
    };
    Ok(new.map(|new| [&text[..start], &new].concat()))
}

/// `text` without the entry called `name`, and nothing else changed. `None`
/// when there is none.
pub fn removed(text: &str, name: &str, comments: bool) -> Result<Option<String>, String> {
    let start = text.len() - text.trim_start_matches('\u{feff}').len();
    let settings = &text[start..];
    if settings.trim().is_empty() {
        return Ok(None);
    }
    let new = without(settings, name, comments)?;
    Ok(new.map(|new| [&text[..start], &new].concat()))
}

/// `settings` without the entry `name`, or `None` if there is none.
fn without(settings: &str, name: &str, comments: bool) -> Result<Option<String>, String> {
    let plain = plain(settings, comments);
    let root = Object::read(&plain)?;
    let Some(member) = root.unique(SERVERS)? else {
        return Ok(None);
    };
    let all = member.value.clone();
    let servers = Object::read(&plain[all.clone()]).map_err(|_| no_object())?;
    let here = (&plain[all.clone()], &settings[all.clone()]);
    servers.unique(name)?;
    let gone = servers.without(here, name);
    Ok(gone.map(|(gone, rest)| put(settings, moved(gone, all.start), &rest)))
}

/// `settings` with `value` at `path`, a name in an object in an object. What
/// is missing on the way there is made.
fn with(settings: &str, path: &[&str], value: &Value, comments: bool) -> Result<String, String> {
    let plain = plain(settings, comments);
    let mut object = Object::read(&plain)?;
    let mut layout = object.layout(&plain);
    let mut all = 0..plain.len();
    let mut path = path;
    while let [name, rest @ ..] = path {
        let here = (&plain[all.clone()], &settings[all.clone()]);
        let member = object.unique(name)?.map(|member| member.value.clone());
        let inner = member
            .as_ref()
            .map(|value| Object::read(&here.0[value.clone()]));
        match (member, inner) {
            (Some(range), Some(Ok(inner))) if !rest.is_empty() => {
                all = moved(range, all.start);
                object = inner;
                layout = layout.deeper();
                path = rest;
            }
            (Some(_), Some(Err(_))) if *name == SERVERS => return Err(no_object()),
            (Some(range), _) if rest.is_empty() && same(&here.0[range.clone()], value) => break,
            _ => {
                let nest = |value: Value, name: &&str| serde_json::json!({*name: value});
                let value = rest.iter().rev().fold(value.clone(), nest);
                let (at, new) = object.with(here, name, &value, layout);
                return Ok(put(settings, moved(at, all.start), &new));
            }
        }
    }
    Ok(settings.to_owned())
}

fn same(text: &str, value: &Value) -> bool {
    serde_json::from_str::<Value>(text).is_ok_and(|there| there == *value)
}

fn put(text: &str, at: Range<usize>, new: &str) -> String {
    [&text[..at.start], new, &text[at.end..]].concat()
}

fn no_object() -> String {
    format!("{SERVERS} is no object")
}

/// This program's entry in `text`, if it has one.
pub fn of(text: &str, comments: bool) -> Option<Value> {
    named(text, NAME, comments)
}

/// The entry called `name` in `text`, if it has one.
pub fn named(text: &str, name: &str, comments: bool) -> Option<Value> {
    let plain = plain(text.trim_start_matches('\u{feff}'), comments);
    let mut settings: Value = serde_json::from_str(&plain).ok()?;
    Some(settings.get_mut(SERVERS)?.get_mut(name)?.take())
}

/// `text` with the entry `from` called as this program's, and nothing else
/// changed: not its place, what is in it, nor a comment. `None` when there is
/// no entry `from`. An error when this program has one already, or there are
/// two of either name.
pub fn renamed(text: &str, from: &str, comments: bool) -> Result<Option<String>, String> {
    let start = text.len() - text.trim_start_matches('\u{feff}').len();
    let settings = &text[start..];
    if settings.trim().is_empty() {
        return Ok(None);
    }
    let plain = plain(settings, comments);
    let root = Object::read(&plain)?;
    let Some(member) = root.unique(SERVERS)? else {
        return Ok(None);
    };
    let all = member.value.clone();
    let servers = Object::read(&plain[all.clone()]).map_err(|_| no_object())?;
    let Some(previous) = servers.unique(from)? else {
        return Ok(None);
    };
    if servers.unique(NAME)?.is_some() {
        return Err("this program has an entry already".into());
    }
    let name = previous.start + all.start;
    let end = string_end(&plain, name).ok_or("no name")?;
    let new = put(settings, name..end, &Value::from(NAME).to_string());
    // What it means is the same, but for the name.
    let read = |text: &str| serde_json::from_str::<Value>(&self::plain(text, comments));
    let mut expected = read(settings).map_err(|error| error.to_string())?;
    let servers = expected[SERVERS].as_object_mut().ok_or_else(no_object)?;
    let entry = servers.remove(from).ok_or("no entry")?;
    servers.insert(NAME.into(), entry);
    if read(&new).ok() != Some(expected) {
        return Err("the name can't be changed alone".into());
    }
    Ok(Some([&text[..start], &new].concat()))
}

/// Where the JSON string that begins at `at` ends, after its quote.
fn string_end(text: &str, at: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.get(at) != Some(&b'"') {
        return None;
    }
    let mut end = at + 1;
    loop {
        match bytes.get(end)? {
            b'\\' => end += 2,
            b'"' => return Some(end + 1),
            _ => end += 1,
        }
    }
}

/// `text` with spaces for its `comments`, so that every other letter stays
/// where it is.
fn plain(text: &str, comments: bool) -> Cow<'_, str> {
    if !comments {
        return text.into();
    }
    let mut plain = String::with_capacity(text.len());
    let mut rest = text;
    let mut quoted = false;
    while let Some(letter) = rest.chars().next() {
        let comment = match (quoted, rest) {
            (false, rest) if rest.starts_with("//") => rest.find(['\r', '\n']).or(Some(rest.len())),
            // One without an end is left, and makes the text unreadable.
            (false, rest) if rest.starts_with("/*") => rest[2..].find("*/").map(|end| end + 4),
            _ => None,
        };
        if let Some(end) = comment {
            let blank = |byte| {
                if matches!(byte, b'\r' | b'\n') {
                    byte
                } else {
                    b' '
                }
            };
            plain.extend(rest.bytes().take(end).map(|byte| char::from(blank(byte))));
            rest = &rest[end..];
            continue;
        }
        let mut taken = letter.len_utf8();
        if quoted && letter == '\\' {
            taken += rest[1..].chars().next().map_or(0, char::len_utf8);
        }
        quoted ^= letter == '"';
        plain.push_str(&rest[..taken]);
        rest = &rest[taken..];
    }
    plain.into()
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

    /// Removing the last definition could silently activate an earlier
    /// command. Compare decoded keys, including JSON escape sequences.
    fn unique(&self, name: &str) -> Result<Option<&Member>, String> {
        let mut matching = self.members.iter().filter(|member| member.name == name);
        let found = matching.next();
        if matching.next().is_some() {
            return Err("two of the same name".into());
        }
        Ok(found)
    }

    fn member(&self, name: &str) -> Option<&Member> {
        self.members.iter().rfind(|member| member.name == name)
    }

    /// What to take out for the member `name` to be gone, and what stays of
    /// that: the comments beside it. `plain` is `text` without any.
    fn without(&self, (plain, text): (&str, &str), name: &str) -> Option<(Range<usize>, String)> {
        let at = self.members.iter().rposition(|m| m.name == name)?;
        let member = &self.members[at];
        let same = |range: Range<usize>| plain[range.clone()] == text[range];
        let comma = |from: usize| plain[from..].find(',').map(|at| from + at);
        Some(match (at.checked_sub(1), self.members.get(at + 1)) {
            (_, Some(next)) if same(member.value.end..next.start) => {
                (member.start..next.start, String::new())
            }
            (_, Some(_)) => (member.start..comma(member.value.end)? + 1, String::new()),
            (Some(before), None) => {
                let end = self.members[before].value.end;
                let kept = match same(end..member.start) {
                    true => String::new(),
                    false => {
                        let comma = comma(end)?;
                        // With the end of the line, which ends a comment.
                        [&text[end..comma], &text[comma + 1..member.start]].concat()
                    }
                };
                (end..member.value.end, kept)
            }
            (None, None) if same(self.inside.clone()) => (self.inside.clone(), String::new()),
            (None, None) => (member.start..member.value.end, String::new()),
        })
    }

    /// What to put where in the text, for `name` to be `value`.
    fn with(
        &self,
        (plain, text): (&str, &str),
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
                let gap = match (layout.line_end, &plain[self.inside.start..first.start]) {
                    (Some(line_end), _) => format!("{line_end}{}", layout.indent),
                    (None, "") => " ".into(),
                    (None, gap) => gap.into(),
                };
                let end = last.value.end;
                (end..end, format!(",{gap}{named}"))
            }
            _ => {
                let (before, after) = layout.around();
                let mut at = self.inside.clone();
                if plain[at.clone()] != text[at.clone()] {
                    at.start = at.end;
                }
                (at, format!("{before}{named}{after}"))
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

    fn entry() -> Value {
        json!({
            "command": r"C:\Program Files\EternalMonitor\EternalMonitor-host.exe",
            "args": ["--agent", "ab12"],
            "env": {"ETERNAL_AGENT_KEY": "0f".repeat(32)},
        })
    }

    fn changed(text: &str, entry: Option<&Value>) -> Result<Option<String>, String> {
        super::changed(text, entry, false)
    }

    fn parsed(text: &str) -> Value {
        serde_json::from_str(text.trim_start_matches('\u{feff}')).unwrap()
    }

    fn with(text: &str) -> String {
        changed(text, Some(&entry())).unwrap().unwrap()
    }

    /// `text` with this build's name for the entry.
    fn named(text: &str) -> String {
        text.replace("eternalmonitor", NAME)
    }

    #[test]
    fn the_rest_of_the_settings_stays_letter_for_letter() {
        for before in [
            // As agents write it, and as people do.
            "{\n  \"zoom\": 1.10,\n  \"mcpServers\": {\n    \"zeta\": {\n      \"command\": \"z\"\n    },\n    \"alpha\": {}\n  },\n  \"big\": 12345678901234567890123\n}\n",
            "\u{feff}{\r\n\t\"mcpServers\": {\r\n\t\t\"zeta\": {\"env\": {\"B\": \"1\", \"A\": \"}\"}}\r\n\t},\r\n\t\"account\": 1e2\r\n}\r\n",
            r#"{"theme":"dark","mcpServers":{"files":{"command":"npx","args":["-y"]}}}"#,
            r#"{ "mcpServers" : { "a\"b" : 1 , "c" : [ ] } , "x" : "mcpServers" }"#,
            "{\n    \"mcpServers\": {},\n    \"x\": 1\n}",
        ] {
            let with = with(before);
            let written = &parsed(&with)["mcpServers"][NAME];
            assert_eq!(written["args"], json!(["--agent", "ab12"]), "{with}");
            assert_eq!(written["env"]["ETERNAL_AGENT_KEY"], "0f".repeat(32));
            let without = changed(&with, None).unwrap().unwrap();
            assert_eq!(without, before, "from {with}");
            assert_eq!(changed(before, None), Ok(None), "nothing to take out");
            // Connected again, only the entry's value is new.
            assert_eq!(changed(&with, Some(&entry())), Ok(Some(with)));
        }
    }

    #[test]
    fn the_entry_is_written_as_the_others_are() {
        let before = "{\r\n  \"mcpServers\": {\r\n    \"a\": 1\r\n  }\r\n}";
        let program = r"C:\\Program Files\\EternalMonitor\\EternalMonitor-host.exe";
        let expected = format!(
            "{{\r\n  \"mcpServers\": {{\r\n    \"a\": 1,\r\n    \"{NAME}\": {{\r\n      \"args\": [\"--agent\",\"ab12\"],\r\n      \"command\": \"{program}\",\r\n      \"env\": {{\r\n        \"ETERNAL_AGENT_KEY\": \"{}\"\r\n      }}\r\n    }}\r\n  }}\r\n}}",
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
            let first = named(first.unwrap_or_default());
            assert!(with.starts_with(&first), "{with}");
            assert_eq!(with.starts_with('\u{feff}'), before.starts_with('\u{feff}'));
        }
    }

    #[test]
    fn the_entry_is_taken_out_from_every_place() {
        let ours = named(r#""eternalmonitor":{"command":"old","mine":[1,"}"]}"#);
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
    fn duplicate_server_names_are_never_edited() {
        for text in [
            r#"{"mcpServers":{"eternalmonitor":{"command":"elsewhere"},"eternalmonitor":{}}}"#,
            r#"{"mcpServers":{"eternalmonitor":{},"\u0065ternalmonitor":{}}}"#,
            r#"{"mcpServers":{},"mcp\u0053ervers":{"eternalmonitor":{}}}"#,
        ] {
            // Keep the escape on the second key in both build variants.
            let text =
                named(text).replace(r"\u0065ternalmonitor", &format!(r"\u0065{}", &NAME[1..]));
            assert!(changed(&text, None).is_err(), "{text}");
            assert!(changed(&text, Some(&entry())).is_err(), "{text}");
            let commented = format!("// name\n{text}");
            assert!(super::removed(&commented, NAME, true).is_err());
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
            assert!(changed(broken, Some(&entry())).is_err(), "{broken:?}");
        }
    }
    #[test]
    fn comments_stay_where_the_agent_reads_them() {
        let ours = |text: &str| of(text, true).map(|entry| entry["args"][1].clone());
        for before in [
            "// a note\n{}",
            "{\n  // \"mcpServers\": {}\n  \"a\": \"// no, /* no\" /* \"b\": { */\n}",
            "{\r\n  \"mcpServers\": { // mine\r\n    \"a\": 1 // the \\\" first\r\n  } /* ü */,\r\n  \"x\": 2\r\n}",
            "{\"mcpServers\": {\"a\": \"\\\"//\", /* b */ \"b\": 2}}",
        ] {
            assert!(changed(before, Some(&entry())).is_err(), "{before}");
            let with = super::changed(before, Some(&entry()), true)
                .unwrap()
                .unwrap();
            assert_eq!(ours(&with), Some("ab12".into()), "{with}");
            let without = super::changed(&with, None, true).unwrap().unwrap();
            assert_eq!(ours(&without), None, "{without}");
            let comments = |text: &str| text.matches("/*").count() + text.matches("//").count();
            assert_eq!(comments(&without), comments(before), "{without}");
        }
        // Someone wrote beside it since.
        for (with, without) in [
            (
                r#"{"mcpServers": {"eternalmonitor": 1, /* z */ "z": 2}}"#,
                r#"{"mcpServers": { /* z */ "z": 2}}"#,
            ),
            (
                "{\"mcpServers\": {\"a\": 1, // a\n \"eternalmonitor\": 1}}",
                "{\"mcpServers\": {\"a\": 1 // a\n }}",
            ),
            (
                r#"{"mcpServers": {/* none */ "eternalmonitor": 1}}"#,
                r#"{"mcpServers": {/* none */ }}"#,
            ),
        ] {
            let taken = super::changed(&named(with), None, true).unwrap();
            assert_eq!(taken.as_deref(), Some(without));
        }
        let open = super::changed("{} /* never ends", Some(&entry()), true);
        assert!(open.is_err());
    }

    /// An older build's entry gets this program's name, and nothing else of
    /// the text changes: not its comments, nor what is in the entry.
    #[test]
    fn an_entry_is_renamed_where_it_is() {
        let ours = Value::from(NAME).to_string();
        for (before, comments) in [
            ("{\"mcpServers\": {\"old\": {\"command\": \"x\"}}}", false),
            (
                "\u{feff}{\r\n  \"a\": 1,\r\n  \"mcpServers\": {\r\n    \"docs\": {},\r\n    \"old\": {\"mine\": [1, \"}\"]},\r\n    \"z\": 2\r\n  }\r\n}",
                false,
            ),
            (
                "// mine\n{ /* \"old\" */ \"mcpServers\": { // \"old\": 1\n  \"old\" /* here */ : {\"command\": \"x\" /* ours */}, \"z\": 2 } }",
                true,
            ),
        ] {
            let expected = before.replacen("\"old\" /*", &format!("{ours} /*"), 1);
            let expected = match comments {
                true => expected,
                false => before.replace("\"old\"", &ours),
            };
            let renamed = renamed(before, "old", comments).unwrap();
            assert_eq!(renamed.as_deref(), Some(&*expected), "{before}");
        }
        // The name written otherwise.
        let escaped = r#"{"mcpServers": {"\u006fld": {"command": "x"}}}"#;
        let expected = format!(r#"{{"mcpServers": {{{ours}: {{"command": "x"}}}}}}"#);
        assert_eq!(renamed(escaped, "old", false), Ok(Some(expected)));
    }

    #[test]
    fn an_entry_that_isnt_clear_keeps_its_name() {
        let ours = Value::from(NAME).to_string();
        for nothing in [
            "",
            "{}",
            r#"{"mcpServers": {"docs": {}}}"#,
            // Another place in the file.
            r#"{"projects": {"/x": {"mcpServers": {"old": {}}}}}"#,
        ] {
            assert_eq!(renamed(nothing, "old", false), Ok(None), "{nothing}");
        }
        for unclear in [
            format!(r#"{{"mcpServers": {{"old": {{}}, {ours}: {{}}}}}}"#),
            r#"{"mcpServers": {"old": {"a": 1}, "old": {"a": 2}}}"#.into(),
            r#"{"mcpServers": {"old": {}}, "mcpServers": {"old": {}}}"#.into(),
            r#"{"mcpServers": ["old"]}"#.into(),
            r#"{"mcpServers": {"old": {}"#.into(),
        ] {
            assert!(renamed(&unclear, "old", false).is_err(), "{unclear}");
        }
    }
}
