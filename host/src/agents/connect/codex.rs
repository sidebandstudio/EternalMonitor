//! This program's entry in the TOML text of Codex's settings, as a table of its
//! own at the end. The rest of the text stays letter for letter.

use std::ops::Range;

use serde_json::{json, Value};
use toml_edit::{Document, Item, TableLike};

use super::{bridge, Helper, NAME};

const SERVERS: &str = "mcp_servers";

/// `text` with the entry of `helper`, or without one. `None` when nothing
/// changes. Settings that aren't as expected are left alone. Of an entry that
/// is there only the program, its arguments and the key change: the rest is the
/// person's.
pub fn changed(text: &str, helper: Option<&Helper>) -> Result<Option<String>, String> {
    let Some(helper) = helper else {
        return removed(text, NAME);
    };
    if let Some(new) = renewed(text, helper)? {
        return Ok(Some(new));
    }
    let without = removed(text, NAME)?;
    let mut new = without.unwrap_or_else(|| text.to_owned());
    let line_end = if new.contains("\r\n") { "\r\n" } else { "\n" };
    if !new.trim_start_matches('\u{feff}').is_empty() {
        if !new.ends_with('\n') {
            new += line_end;
        }
        new += line_end;
    }
    let [command, args, key] = written(helper);
    for line in [
        format!("[{SERVERS}.{NAME}]"),
        format!("command = {command}"),
        format!("args = {args}"),
        format!("env = {{ {} = {key} }}", bridge::KEY),
    ] {
        new += &line;
        new += line_end;
    }
    // The servers can be written in a way that takes no table after it.
    read(&new)?;
    Ok(Some(new))
}

/// The program, its arguments and the key, as Codex reads them.
fn written(helper: &Helper) -> [String; 3] {
    let text = |text: &str| toml_edit::Value::from(text).to_string();
    let args = format!("[{}, {}]", text(bridge::ARG), text(&helper.place));
    [
        text(&helper.program.to_string_lossy()),
        args,
        text(&helper.key),
    ]
}

/// `text` with these three in the entry that is there. `None` if one of them
/// isn't, so the entry is written anew.
fn renewed(text: &str, helper: &Helper) -> Result<Option<String>, String> {
    let settings = read(text)?;
    let ours = ours(&settings).and_then(Item::as_table_like);
    let at = |table: Option<&dyn TableLike>, name| table?.get(name)?.as_value()?.span();
    let env = ours.and_then(|ours| ours.get("env")?.as_table_like());
    let places = [at(ours, "command"), at(ours, "args"), at(env, bridge::KEY)];
    let [Some(command), Some(args), Some(key)] = places else {
        return Ok(None);
    };
    let mut parts: Vec<_> = [command, args, key]
        .into_iter()
        .zip(written(helper))
        .collect();
    parts.sort_by_key(|(at, _)| std::cmp::Reverse(at.start));
    let mut new = text.to_owned();
    for (at, value) in parts {
        new.replace_range(at, &value);
    }
    read(&new)?;
    Ok(Some(new))
}

/// This program's entry in `text`, if it has one, as the other agents write
/// theirs.
pub fn of(text: &str) -> Option<Value> {
    let settings = read(text).ok()?;
    let ours = ours(&settings)?.as_table_like()?;
    let text = |item: &Item| item.as_str().map(str::to_owned);
    let env = ours.get("env").and_then(Item::as_table_like);
    let key = env.and_then(|env| env.get(bridge::KEY)).and_then(text);
    Some(json!({
        "command": ours.get("command").and_then(text),
        "env": {bridge::KEY: key},
    }))
}

/// `text` with the entry `from` called as this program's. Only the name in
/// the headers of its tables changes, so comments, what is in it and where it
/// is stay. `None` when there is no entry `from`. An error when this program
/// has one already, or the entry isn't in tables of its own.
pub fn renamed(text: &str, from: &str) -> Result<Option<String>, String> {
    let settings = read(text)?;
    let servers = settings.get(SERVERS).and_then(Item::as_table_like);
    let Some(entry) = servers.and_then(|servers| servers.get(from)) else {
        return Ok(None);
    };
    if servers.is_some_and(|servers| servers.contains_key(NAME)) {
        return Err("this program has an entry already".into());
    }
    if entry.as_table().is_none_or(|table| table.is_dotted()) {
        return Err("the entry isn't a table of its own".into());
    }
    let mut headers = Vec::new();
    headers_of(entry, &mut headers).ok_or("the entry isn't in tables of its own")?;
    headers.sort_by_key(|header| std::cmp::Reverse(header.start));
    let mut new = text.to_owned();
    for header in headers {
        let names = names_in(&text[header.clone()]).ok_or("a header can't be read")?;
        let name = |at: usize| {
            let part = names.get(at)?.clone();
            let key = text[header.start..][part.clone()].parse::<toml_edit::Key>();
            Some((key.ok()?.get().to_owned(), part))
        };
        let (Some((servers, _)), Some((ours, part))) = (name(0), name(1)) else {
            return Err("a header can't be read".into());
        };
        if servers != SERVERS || ours != from {
            return Err("a header is another's".into());
        }
        new.replace_range(header.start + part.start..header.start + part.end, NAME);
    }
    // What it means is the same, but for the name.
    let mut expected = super::json_of(settings.as_item());
    let entry = expected[SERVERS]
        .as_object_mut()
        .and_then(|all| all.remove(from));
    expected[SERVERS][NAME] = entry.ok_or("no entry")?;
    if super::json_of(read(&new)?.as_item()) != expected {
        return Err("the name can't be changed alone".into());
    }
    Ok(Some(new))
}

/// Where the headers of the table `item` and the tables in it are. `None` when
/// one of them is in a list of tables.
fn headers_of(item: &Item, headers: &mut Vec<Range<usize>>) -> Option<()> {
    let table = match item {
        Item::Table(table) => table,
        Item::ArrayOfTables(_) => return None,
        Item::Value(_) | Item::None => return Some(()),
    };
    if !table.is_implicit() && !table.is_dotted() {
        headers.push(table.span()?);
    }
    for (_, item) in table.iter() {
        headers_of(item, headers)?;
    }
    Some(())
}

/// Where each name is in the table header `header`, as `[a . "b".c]`.
fn names_in(header: &str) -> Option<Vec<Range<usize>>> {
    let bytes = header.as_bytes();
    let blank = |at: &mut usize| {
        while matches!(bytes.get(*at), Some(b' ' | b'\t')) {
            *at += 1;
        }
    };
    if bytes.first() != Some(&b'[') || bytes.get(1) == Some(&b'[') {
        return None;
    }
    let mut at = 1;
    let mut names = Vec::new();
    loop {
        blank(&mut at);
        let start = at;
        match bytes.get(at)? {
            b'"' => {
                at += 1;
                while *bytes.get(at)? != b'"' {
                    at += if bytes[at] == b'\\' { 2 } else { 1 };
                }
                at += 1;
            }
            b'\'' => at += header[at + 1..].find('\'')? + 2,
            _ => {
                let bare = |byte: &u8| byte.is_ascii_alphanumeric() || b"_-".contains(byte);
                while bytes.get(at).is_some_and(bare) {
                    at += 1;
                }
            }
        }
        if at == start {
            return None;
        }
        names.push(start..at);
        blank(&mut at);
        match bytes.get(at)? {
            b'.' => at += 1,
            b']' if at + 1 == bytes.len() => return Some(names),
            _ => return None,
        }
    }
}

fn read(text: &str) -> Result<Document<&str>, String> {
    Document::parse(text).map_err(|error| error.message().to_owned())
}

fn ours<'a>(settings: &'a Document<&str>) -> Option<&'a Item> {
    named(settings, NAME)
}

fn named<'a>(settings: &'a Document<&str>, name: &str) -> Option<&'a Item> {
    settings.get(SERVERS)?.as_table_like()?.get(name)
}

/// `text` without the entry called `name`, with all of its tables. `None`
/// when there is none.
pub fn removed(text: &str, name: &str) -> Result<Option<String>, String> {
    let settings = read(text)?;
    let Some(ours) = named(&settings, name) else {
        return Ok(None);
    };
    let mut parts = Vec::new();
    lines_of(ours, text, &mut parts).ok_or("the entry isn't a table of its own")?;
    parts.sort_by_key(|part| part.start);
    let mut rest = String::new();
    let mut from = 0;
    for part in parts {
        rest += &text[from..part.start];
        from = part.end;
    }
    rest += &text[from..];
    let gone = read(&rest)?;
    match named(&gone, name) {
        None => Ok(Some(rest)),
        Some(_) => Err("the entry is written in parts".into()),
    }
}

/// The lines of the table `item` and of the tables in it, each with the empty
/// line before it. `None` for one that shares its lines with others.
fn lines_of(item: &Item, text: &str, parts: &mut Vec<Range<usize>>) -> Option<()> {
    let table = item.as_table()?;
    let mut end = None;
    if !table.is_implicit() {
        end = Some(table.span()?.end);
    }
    for (_, item) in table.iter() {
        match item.as_table() {
            Some(inner) if inner.is_dotted() => end = end.max(last_value(inner)),
            Some(_) => lines_of(item, text, parts)?,
            None => end = end.max(Some(item.span()?.end)),
        }
    }
    if table.is_implicit() {
        return Some(());
    }
    let first = text.len() - text.trim_start_matches('\u{feff}').len();
    let start = text[..table.span()?.start]
        .rfind('\n')
        .map_or(first, |at| at + 1);
    let end = end?;
    let end = text[end..].find('\n').map_or(text.len(), |at| end + at + 1);
    let before = text[first..start]
        .strip_suffix('\n')
        .map_or("", |line| line);
    let before = before.strip_suffix('\r').unwrap_or(before);
    let start = match before.ends_with('\n') || before.is_empty() {
        true => first + before.len(),
        false => start,
    };
    parts.push(start..end);
    Some(())
}

/// Where the last value under a dotted name ends.
fn last_value(table: &dyn TableLike) -> Option<usize> {
    let ends = table.iter().map(|(_, item)| match item.as_table_like() {
        Some(inner) if item.span().is_none() || !item.is_value() => last_value(inner),
        _ => item.span().map(|span| span.end),
    });
    ends.max().flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn helper() -> Helper {
        Helper {
            program: r"C:\Program Files\EternalMonitor\EternalMonitor-host.exe".into(),
            place: "ab12".into(),
            key: "0f".repeat(32),
        }
    }

    fn with(text: &str) -> String {
        changed(text, Some(&helper())).unwrap().unwrap()
    }

    /// `text` with this build's name for the entry.
    fn named(text: &str) -> String {
        text.replace("eternalmonitor", NAME)
    }

    #[test]
    fn the_rest_of_the_settings_stays_letter_for_letter() {
        for before in [
            "",
            "\u{feff}",
            "model = \"gpt\" # mine\n",
            "# top\r\nmodel = 'gpt'\r\n\r\n[mcp_servers.docs]\r\ncommand = \"npx\"\r\n\r\n# the end\r\n",
            "[mcp_servers]\ndocs = { command = 'x' }\n\n\n[[profile]]\ntext = \"\"\"\n[mcp_servers.eternalmonitor]\n\"\"\"\n",
            "\u{feff}a.b = 1\n[mcp_servers.x.tools.y]\napproval_mode = \"approve\"\n",
        ] {
            let with = with(before);
            assert!(with.starts_with(before), "{with}");
            let entry = of(&with).unwrap();
            assert_eq!(
                entry["command"],
                r"C:\Program Files\EternalMonitor\EternalMonitor-host.exe"
            );
            assert_eq!(entry["env"]["ETERNAL_AGENT_KEY"], "0f".repeat(32));
            assert_eq!(changed(&with, None), Ok(Some(before.into())), "from {with}");
            assert_eq!(changed(before, None), Ok(None), "nothing to take out");
            // Connected again there is still only one.
            assert_eq!(changed(&with, Some(&helper())), Ok(Some(with)));
        }
        let taken = changed(&with("a = 1"), None).unwrap().unwrap();
        assert_eq!(taken, "a = 1\n", "only the end of its last line is new");
    }

    /// Codex writes the file anew when someone allows a tool for good, and
    /// people write beside the entry.
    #[test]
    fn the_whole_entry_goes_wherever_its_parts_are() {
        let before = "a = 1\n\n[mcp_servers.eternalmonitor]\ncommand = \"x\" # ours\nenv.ETERNAL_AGENT_KEY = \"k\"\nargs = [\n  \"--agent\",\n]\n# about docs\n[mcp_servers.docs]\ncommand = \"d\"\n\n[mcp_servers.eternalmonitor.tools.get_status]\napproval_mode = \"approve\"\n\n[z]\n";
        let before = &named(before);
        let after = "a = 1\n# about docs\n[mcp_servers.docs]\ncommand = \"d\"\n\n[z]\n";
        assert_eq!(of(before).unwrap()["env"]["ETERNAL_AGENT_KEY"], "k");
        assert_eq!(changed(before, None), Ok(Some(after.into())));
    }

    #[test]
    fn settings_that_cannot_be_read_or_take_no_table_are_left_alone() {
        for wrong in [
            "a = ",
            "a = 1\na = 2\n",
            "mcp_servers = { docs = { command = 'x' } }\n",
            "mcp_servers = 1\n",
        ] {
            assert!(changed(wrong, Some(&helper())).is_err(), "{wrong:?}");
        }
        let inline = named("mcp_servers = { eternalmonitor = { command = 'x' } }\n");
        assert!(changed(&inline, None).is_err());
    }

    /// An older build's entry gets this program's name in each of its
    /// headers, and nothing else of the text changes.
    #[test]
    fn an_entry_is_renamed_where_it_is() {
        for (before, after) in [
            (
                "a = 1 # mine\n\n[mcp_servers.old] # ours\ncommand = \"x\"\nenv.ETERNAL_AGENT_KEY = \"k\"\n\n# docs\n[mcp_servers.docs]\nurl = \"u\"\n\n[mcp_servers.old.tools.get_status]\napproval_mode = \"approve\"\n",
                format!("a = 1 # mine\n\n[mcp_servers.{NAME}] # ours\ncommand = \"x\"\nenv.ETERNAL_AGENT_KEY = \"k\"\n\n# docs\n[mcp_servers.docs]\nurl = \"u\"\n\n[mcp_servers.{NAME}.tools.get_status]\napproval_mode = \"approve\"\n"),
            ),
            (
                "[ mcp_servers . \"old\" ]\r\ncommand = 'x'\r\n[mcp_servers.'old'.env]\r\nK = 1\r\n",
                format!("[ mcp_servers . {NAME} ]\r\ncommand = 'x'\r\n[mcp_servers.{NAME}.env]\r\nK = 1\r\n"),
            ),
            // Only tables in it have headers.
            (
                "[mcp_servers.old.env]\nK = 1\n",
                format!("[mcp_servers.{NAME}.env]\nK = 1\n"),
            ),
        ] {
            assert_eq!(renamed(before, "old"), Ok(Some(after)), "{before}");
        }
    }

    #[test]
    fn an_entry_that_isnt_clear_keeps_its_name() {
        for nothing in ["", "a = 1\n", "[mcp_servers.docs]\nurl = \"u\"\n"] {
            assert_eq!(renamed(nothing, "old"), Ok(None), "{nothing:?}");
        }
        for unclear in [
            format!("[mcp_servers.old]\ncommand = \"x\"\n[mcp_servers.{NAME}]\ncommand = \"y\"\n"),
            "mcp_servers = { old = { command = 'x' } }\n".into(),
            "[mcp_servers]\nold = { command = 'x' }\n".into(),
            "[mcp_servers]\nold.command = 'x'\n".into(),
            "mcp_servers.old.command = 'x'\n".into(),
            "[mcp_servers.old]\ncommand = 'x'\n[[mcp_servers.old.list]]\na = 1\n".into(),
            "[mcp_servers.old]\na = ".into(),
        ] {
            assert!(renamed(&unclear, "old").is_err(), "{unclear:?}");
        }
    }
}
