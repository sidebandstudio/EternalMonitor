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
        return without(text);
    };
    if let Some(new) = renewed(text, helper)? {
        return Ok(Some(new));
    }
    let without = without(text)?;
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

fn read(text: &str) -> Result<Document<&str>, String> {
    Document::parse(text).map_err(|error| error.message().to_owned())
}

fn ours<'a>(settings: &'a Document<&str>) -> Option<&'a Item> {
    settings.get(SERVERS)?.as_table_like()?.get(NAME)
}

fn without(text: &str) -> Result<Option<String>, String> {
    let settings = read(text)?;
    let Some(ours) = ours(&settings) else {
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
    match self::ours(&gone) {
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
}
