//! "Use with your AI agent": the switch, the agents on this PC, and what
//! they changed ([`crate::agents`]).

use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{SystemTime, UNIX_EPOCH};

use eframe::egui::{Align, Layout, Ui};
use eternal_wire::v2::control::{
    COMMAND_WINDOWS, DEVICE_COMMAND_KEY, DEVICE_DRAWING_AREA, DEVICE_DRAW_WITH, DEVICE_FRAME_RATE,
    DEVICE_LIVE_NUMBERS, DEVICE_NAME, DEVICE_ON, DEVICE_SCREEN_ON, DRAW_FINGER, FIT_FILL,
    MODE_MIRROR, MODE_SECOND_SCREEN, SCREEN_FIT, SCREEN_MODE, SCREEN_SIDE, SCREEN_TEXT,
    SCREEN_TURN, SIDE_ABOVE, SIDE_BELOW, SIDE_LEFT, SIDE_RIGHT, TEXT_BIGGER, TEXT_MORE_ROOM,
    TURN_UPRIGHT,
};
use tracing::{info, warn};

use super::agent_asks::Undo;
use super::theme::*;
use super::widgets::{self, Tone};
use super::{AnalyzerApp, ClientSnapshot, Copied, Platform};
use crate::agents::connect::{self, Failed, Folders, Helper};
use crate::agents::{new_key, Agent, Made, What};
use crate::deck::Rearranged;
use crate::i18n::{logical, tr, trf};
use crate::picture::Picture;

/// The page's name, and that of the row in Settings that opens it.
pub(super) const AGENTS_TITLE: &str = "Use with your AI agent";
/// Shown of the list. The older ones are behind one line.
const NEWEST: usize = 10;

#[derive(Default)]
pub(super) struct AgentsPage {
    /// What was found on this PC when the page opened. `None` while it looks.
    found: Option<Found>,
    looking: Option<Receiver<Found>>,
    /// An agent's settings are being changed.
    working: Option<(Agent, Receiver<Result<(), Failed>>)>,
    /// What came of that, if the person has to know.
    failed: Option<(Agent, Failed)>,
    /// That was to disconnect it.
    disconnecting: bool,
    /// The channel couldn't be opened.
    refused: bool,
    more_open: bool,
    older_open: bool,
}

struct Found {
    agents: Vec<Agent>,
    /// Connected ones without this app in their settings.
    gone: Vec<Agent>,
}

impl AnalyzerApp {
    pub(super) fn open_agents(&mut self, ui: &Ui) {
        // One of the folders can be on a network that is gone, which takes
        // Windows a while to notice.
        let (found, looking) = std::sync::mpsc::channel();
        let ctx = ui.ctx().clone();
        let agents = self.control.shared.agents.clone();
        std::thread::spawn(move || {
            let folders = Folders::of_this_user().unwrap_or_default();
            let there = Agent::ALL.into_iter().filter(|agent| folders.has(*agent));
            let _ = found.send(Found {
                agents: there.collect(),
                gone: agents.gone(&folders),
            });
            ctx.request_repaint();
        });
        self.agents_page.found = None;
        self.agents_page.looking = Some(looking);
        self.agents_page.failed = None;
        self.page = super::Page::Agents;
    }

    pub(super) fn agents_page(&mut self, ui: &mut Ui, client: &ClientSnapshot) {
        let looking = self.agents_page.looking.as_ref();
        if let Some(found) = looking.and_then(|looking| looking.try_recv().ok()) {
            self.agents_page.found = Some(found);
        }
        self.agents_connected();
        let platform = self.platform;
        let heading = ui.label(title(tr(AGENTS_TITLE)));
        widgets::automation_id(&heading, tr(AGENTS_TITLE));
        ui.add_space(4.0);
        widgets::wrapped(
            ui,
            tr("Say what you want, and your agent does it here."),
            muted,
        );
        let on = self.control.shared.agents.on();
        widgets::group(ui, tr("Access"), |ui| self.agents_switch(ui, on));
        if !on {
            widgets::group(ui, tr("What you can say"), |ui| {
                ui.add_space(11.0);
                for example in [
                    platform.says(
                        tr("“Put the iPad on the left”"),
                        tr("“Put my device on the left”"),
                    ),
                    tr("“Make the text bigger”"),
                    tr("“Add a button for my music”"),
                    tr("“Why does it stutter?”"),
                ] {
                    widgets::row_note(ui, example, TEXT_MUTED);
                }
            });
        } else {
            widgets::group(ui, tr("Your agents"), |ui| self.agents_here(ui));
        }
        let changes = self.control.shared.agents.changes();
        if !changes.is_empty() {
            widgets::group(ui, tr("What they changed"), |ui| {
                self.agents_changes(ui, &changes, client)
            });
        }
        ui.add_space(8.0);
    }

    /// Those on this PC, and the rest behind one line.
    fn agents_here(&mut self, ui: &mut Ui) {
        let agents = self.control.shared.agents.clone();
        let found = self.agents_page.found.as_ref();
        let found = found.map(|found| found.agents.clone());
        let (here, more): (Vec<_>, Vec<_>) = Agent::ALL.into_iter().partition(|agent| {
            let found = found.as_ref().is_some_and(|found| found.contains(agent));
            found || agents.connection(*agent).is_some()
        });
        for agent in &here {
            self.agent_row(ui, *agent, true);
            widgets::rule(ui);
        }
        if here.is_empty() {
            ui.add_space(11.0);
            let text = match found {
                None => tr("One moment"),
                Some(_) => self
                    .platform
                    .says(tr("None found on this PC"), tr("None found on this Mac")),
            };
            widgets::row_note(ui, text, TEXT_MUTED);
            widgets::rule(ui);
        }
        let open = self.agents_page.more_open;
        let text = tr("Others that can connect, and how");
        if widgets::fold_row(ui, tr("More agents"), text, open).clicked() {
            self.agents_page.more_open = !open;
        }
        widgets::fold(ui, "agents-more", self.agents_page.more_open, |ui| {
            for agent in more {
                widgets::rule(ui);
                self.agent_row(ui, agent, agent == Agent::Other);
            }
            widgets::rule(ui);
            ui.add_space(11.0);
            let browser = self.platform.says(
                tr("ChatGPT can't connect in a browser, because that can't reach this PC. Its desktop app can."),
                tr("ChatGPT can't connect in a browser, because that can't reach this Mac. Its desktop app can."),
            );
            widgets::row_note(ui, browser, TEXT_MUTED);
        });
        // The Windows uninstaller disconnects them; a Mac has none.
        if self.platform == Platform::Mac && agents.any_connected() {
            widgets::rule(ui);
            ui.add_space(11.0);
            let before = tr("Disconnect your agents here before you uninstall EternalMonitor.");
            widgets::row_note(ui, before, TEXT_MUTED);
        }
    }

    fn agents_switch(&mut self, ui: &mut Ui, on: bool) {
        let mut wanted = on;
        widgets::setting_row(
            ui,
            tr("Let AI agents use EternalMonitor"),
            self.platform.says(
                tr("They see how your iPad is set, your buttons, and the names of your programs, folders and OBS scenes. They can't press a button, see your screen or connect an iPad."),
                tr("They see how your device is set, your buttons, and the names of your programs, folders and OBS scenes. They can't press a button, see your screen or connect a device."),
            ),
            64.0,
            |ui| {
                widgets::toggle(ui, &mut wanted, "Let AI agents use EternalMonitor");
            },
        );
        if wanted != on {
            self.agents_page.refused = !self.control.shared.agents.set_on(wanted);
        }
        if self.agents_page.refused {
            widgets::row_note(ui, tr("That didn't work. Try again."), DANGER);
        } else if self.control.shared.agents.kept_off() {
            let why = self.platform.says(
                tr("This was on, but couldn't start again. Turn it on, or restart your PC."),
                tr("This was on, but couldn't start again. Turn it on, or restart your Mac."),
            );
            widgets::row_note(ui, why, WARNING);
        }
        if self.control.shared.agents.unsaved() {
            let why = tr("Your last choice here couldn't be saved. After a restart it can be as it was before.");
            widgets::row_note(ui, why, DANGER);
        }
        widgets::row_note(
            ui,
            tr("What an agent reads here goes to the company that makes it, not to us."),
            TEXT_MUTED,
        );
    }

    /// `here`: it is on this PC, or doesn't have to be.
    fn agent_row(&mut self, ui: &mut Ui, agent: Agent, here: bool) {
        let agents = self.control.shared.agents.clone();
        let connection = agents.connection(agent);
        let page = &self.agents_page;
        let working = page.working.as_ref().is_some_and(|(at, _)| *at == agent);
        let idle = page.working.is_none();
        let platform = self.platform;
        let found = page.found.as_ref().filter(|_| connection.is_some());
        let gone = !working && found.is_some_and(|found| found.gone.contains(&agent));
        let text = match &connection {
            _ if working => tr("One moment"),
            _ if gone => tr("EternalMonitor is no longer in its settings. Connect it again."),
            None if !here => platform.says(tr("Not found on this PC"), tr("Not found on this Mac")),
            None => match agent {
                Agent::Claude => tr("The app from Anthropic"),
                Agent::ClaudeCode => tr("Claude for developers, in a terminal"),
                Agent::Codex => tr("ChatGPT's desktop app, and Codex for developers"),
                Agent::Cursor => tr("The editor for developers"),
                Agent::VsCode => tr("Microsoft's editor, with GitHub Copilot"),
                Agent::GeminiCli => tr("Google's Gemini in a terminal"),
                Agent::Antigravity => tr("Google's agent for developers"),
                Agent::Other => platform.says(
                    tr("One that can start an MCP server on this PC"),
                    tr("One that can start an MCP server on this Mac"),
                ),
            },
            Some(connection) if connection.seen => tr("Connected"),
            Some(_) => match agent {
                Agent::ClaudeCode | Agent::GeminiCli => tr("Almost done. Start it again."),
                Agent::Other => tr("Almost done. Paste the two lines where your agent asks for an MCP server: the first is the command, the second an environment variable."),
                _ => tr("Almost done. Close it completely and open it again."),
            },
        };
        // A screen reader says which agent each button is for.
        let of = [("agent", spoken(agent))];
        let (label, name) = match connection {
            None if agent == Agent::Other => (tr("Copy two lines"), tr("Copy two lines").into()),
            Some(_) if gone => (tr("Connect now"), trf("Connect {agent}", &of)),
            None => (tr("Connect now"), trf("Connect {agent}", &of)),
            Some(_) => (tr("Disconnect"), trf("Disconnect {agent}", &of)),
        };
        let mut clicked = false;
        let possible = here || connection.is_some();
        let width = match possible {
            true => widgets::button_width(ui, None, label),
            false => 0.0,
        };
        widgets::setting_row(ui, shown(agent), text, width, |ui| {
            if possible {
                let tone = Tone::Secondary;
                let button = widgets::button_ex(ui, tone, None, label, idle, 0.0);
                widgets::automation_id(&button, &name);
                clicked = button.clicked();
            }
        });
        if clicked {
            match &connection {
                None if agent == Agent::Other => self.copy_agent_line(ui, agent),
                None => self.connect_agent(ui, agent),
                Some(_) if gone => self.connect_agent(ui, agent),
                Some(_) => self.disconnect_agent(ui, agent),
            }
        }
        let failed = self.agents_page.failed.as_ref();
        if let Some((_, why)) = failed.filter(|(of, _)| *of == agent) {
            let why = match why {
                Failed::ReadOnly => {
                    tr("Its settings file is read-only, so EternalMonitor didn't change it.")
                }
                Failed::Unreadable(_) => {
                    tr("EternalMonitor can't read its settings file, so it didn't change it.")
                }
                Failed::Unreachable => tr("Its settings file is a link to a place that can't be reached now, so EternalMonitor didn't change it."),
                Failed::NoCopy(_) => tr("EternalMonitor couldn't keep a copy of its settings file, so it didn't change it."),
                Failed::Busy if self.agents_page.disconnecting => tr("The agent is using its settings file, so EternalMonitor is still named there. It can no longer get in."),
                Failed::Busy => tr("The agent is using its settings file. Close it completely and try again."),
                Failed::Other(_) => tr("That didn't work. Try again."),
            };
            widgets::row_note(ui, why, DANGER);
        }
        let new = connection.is_none();
        if let Some(connection) = connection {
            let options = [(true, tr("Look and change")), (false, tr("Only look"))];
            let mut may_change = connection.may_change;
            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                widgets::segmented_of(
                    ui,
                    ("agent may", agent),
                    &mut may_change,
                    &options,
                    Some(spoken(agent)),
                );
            });
            ui.add_space(11.0);
            if may_change != connection.may_change {
                agents.set_may_change(agent, may_change);
            }
        }
        // The copied line connects it, and says so for a moment.
        let copied = self.recently_copied(Copied::AgentLine(agent));
        if agent == Agent::ClaudeCode && idle && (new || copied) {
            ui.add_space(-6.0);
            let label = if copied {
                tr("Copied")
            } else {
                tr("Copy a line for the terminal instead")
            };
            if widgets::quiet_link(ui, label).clicked() {
                self.copy_agent_line(ui, agent);
            }
            ui.add_space(11.0);
        } else if agent == Agent::Other && copied {
            widgets::row_note(ui, tr("Copied"), ACCENT);
        }
    }

    fn agents_changes(&mut self, ui: &mut Ui, changes: &[Made], client: &ClientSnapshot) {
        let (newest, older) = changes.split_at(NEWEST.min(changes.len()));
        self.agents_rows(ui, changes, newest, client);
        if older.is_empty() {
            return;
        }
        widgets::rule(ui);
        let open = self.agents_page.older_open;
        if widgets::fold_row(ui, tr("Show more"), tr("Older changes"), open).clicked() {
            self.agents_page.older_open = !open;
        }
        widgets::fold(ui, "agents-older", self.agents_page.older_open, |ui| {
            widgets::rule(ui);
            self.agents_rows(ui, changes, older, client);
        });
    }

    /// `some` of the `changes`, one below the other.
    fn agents_rows(
        &mut self,
        ui: &mut Ui,
        changes: &[Made],
        some: &[Made],
        client: &ClientSnapshot,
    ) {
        let undos = self.agents_undos(changes, some, client);
        let mut undo = None;
        for (at, (made, (possible, hidden))) in some.iter().zip(undos).enumerate() {
            if at > 0 {
                widgets::rule(ui);
            }
            let mut about = format!("{} · {}", shown(made.agent), when(made.at));
            if hidden {
                about = format!("{about} · {}", tr("Saved, but not showing now"));
            }
            if let Undo::NotNow(why) = &possible {
                about = format!("{about} · {why}");
            }
            let title = what(made, self.platform);
            let label = match possible {
                Undo::Offered => tr("Undo"),
                Undo::Waits => tr("One moment"),
                Undo::Undone => tr("Undone"),
                Undo::Overruled => tr("Changed again since"),
                Undo::NotNow(_) => "",
            };
            let width = widgets::button_width(ui, None, label);
            widgets::setting_row(ui, &title, &about, width, |ui| match possible {
                Undo::Offered => {
                    let button = ui.push_id(made.id, |ui| {
                        widgets::button(ui, Tone::Secondary, None, label)
                    });
                    let change = logical_of(&title);
                    let name = trf("Undo: {change}", &[("change", &change)]);
                    widgets::automation_id(&button.inner, &name);
                    if button.inner.clicked() {
                        undo = Some(made.id);
                    }
                }
                _ => {
                    ui.label(muted(label));
                }
            });
        }
        if let Some(id) = undo {
            self.undo_agents_change(id);
        }
    }

    fn agent_helper(&self) -> Option<Helper> {
        let key = new_key().inspect_err(|error| warn!(%error, "No key for an AI agent"));
        Some(Helper {
            program: std::env::current_exe().ok()?,
            place: self.control.shared.agents.place(),
            key: key.ok()?,
        })
    }

    fn connect_agent(&mut self, ui: &Ui, agent: Agent) {
        let Some(helper) = self.agent_helper() else {
            self.agents_page.failed = Some((agent, "no key".into()));
            return;
        };
        self.control.shared.agents.connected(agent, &helper.key);
        self.change_agent(ui, agent, move |folders| {
            connect::add(agent, folders, &helper)
        });
    }

    /// Its key is worth nothing from here on, whatever its settings say.
    fn disconnect_agent(&mut self, ui: &Ui, agent: Agent) {
        self.control.shared.agents.disconnected(agent);
        self.change_agent(ui, agent, move |folders| connect::remove(agent, folders));
    }

    fn copy_agent_line(&mut self, ui: &Ui, agent: Agent) {
        let Some(helper) = self.agent_helper() else {
            self.agents_page.failed = Some((agent, "no key".into()));
            return;
        };
        self.control.shared.agents.connected(agent, &helper.key);
        let lines = match agent {
            Agent::Other => helper.two_lines(),
            _ => helper.line(),
        };
        self.copy(ui.ctx(), Copied::AgentLine(agent), lines);
    }

    /// Another program may have to start for it: not on the window's thread.
    fn change_agent(
        &mut self,
        ui: &Ui,
        agent: Agent,
        change: impl FnOnce(&Folders) -> Result<(), Failed> + Send + 'static,
    ) {
        self.agents_page.failed = None;
        if let Some(found) = &mut self.agents_page.found {
            found.gone.retain(|gone| *gone != agent);
        }
        let (done, working) = std::sync::mpsc::channel();
        let ctx = ui.ctx().clone();
        std::thread::spawn(move || {
            let folders = Folders::of_this_user().ok_or("no folder for this user".into());
            let _ = done.send(folders.and_then(|folders| change(&folders)));
            ctx.request_repaint();
        });
        self.agents_page.working = Some((agent, working));
    }

    fn agents_connected(&mut self) {
        let Some((agent, working)) = &self.agents_page.working else {
            return;
        };
        let agent = *agent;
        let result = match working.try_recv() {
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("it broke off".into()),
            Ok(result) => result,
        };
        self.agents_page.working = None;
        let agents = &self.control.shared.agents;
        match result {
            Ok(()) => info!(agent = agent.name(), "The AI agent's settings were changed"),
            Err(error) => {
                warn!(
                    agent = agent.name(),
                    ?error,
                    "Could not change the AI agent's settings"
                );
                let connecting = agents.connection(agent).is_some();
                if connecting {
                    agents.disconnected(agent);
                }
                // A disconnected one can't get in any more, whatever its
                // settings say.
                let stays = !matches!(error, Failed::Other(_));
                self.agents_page.disconnecting = !connecting;
                self.agents_page.failed = (connecting || stays).then_some((agent, error));
            }
        }
    }
}

/// The agent's name, as the window draws it.
fn shown(agent: Agent) -> &'static str {
    match agent {
        Agent::Other => tr("Another agent"),
        _ => agent.name(),
    }
}

/// The same as it is written, to put it into a sentence.
fn spoken(agent: Agent) -> &'static str {
    logical(shown(agent)).unwrap_or(shown(agent))
}

/// To put it into a sentence: as it is written and not as it is drawn.
fn written(shown: &'static str) -> String {
    logical(shown).unwrap_or(shown).to_owned()
}

/// How it was and how it is now, in the words of the page it is on.
fn what(made: &Made, platform: Platform) -> String {
    let (what, before, after) = match &made.what {
        What::Screen {
            kind,
            before,
            after,
            ..
        } => {
            let what = match *kind {
                SCREEN_TEXT => tr("Text size"),
                SCREEN_FIT => tr("Picture"),
                _ => platform.says(tr("Your iPad"), tr("Your device")),
            };
            let value = |of| value(*kind, of, platform).map(written);
            (what, value(*before), value(*after))
        }
        What::Device {
            setting,
            before,
            after,
            ..
        } => {
            let value = |of| device_value(*setting, of);
            (device_setting(*setting), value(before), value(after))
        }
        What::Picture {
            picture_before,
            picture,
        } => {
            let value = |of| match of {
                Picture::Automatic => tr("Automatic"),
                Picture::Sharper => tr("Sharper"),
                Picture::Smoother => tr("Smoother"),
            };
            let value = |of| Some(written(value(of)));
            (tr("Picture"), value(*picture_before), value(*picture))
        }
        What::Buttons(what) => return buttons_changed(what),
    };
    let (what, after) = (written(what), after.unwrap_or_default());
    match before {
        Some(before) => trf(
            "{what}: {before}, now {after}",
            &[("what", &what), ("before", &before), ("after", &after)],
        ),
        None => trf("{what}: now {after}", &[("what", &what), ("after", &after)]),
    }
}

/// One button by its name, several by their number.
fn buttons_changed(what: &Rearranged) -> String {
    let number = what.buttons.len().to_string();
    let one = match &*what.buttons {
        [one] => Some(one),
        _ => None,
    };
    let name = one.and_then(|one| one.after.as_ref().or(one.before.as_ref()));
    let name = [("name", name.map_or("", |placed| placed.name.as_str()))];
    let number = [("number", number.as_str())];
    let first = what.buttons.first();
    let (before, after) = first.map_or((None, None), |b| (b.before.as_ref(), b.after.as_ref()));
    match (before, after) {
        (None, _) if one.is_some() => trf("Button added: {name}", &name),
        (None, _) => trf("Buttons added: {number}", &number),
        (_, None) if one.is_some() => trf("Button removed: {name}", &name),
        (_, None) => trf("Buttons removed: {number}", &number),
        (Some(before), Some(after)) if before.button.name != after.button.name => {
            let names = [("before", &*before.name), ("after", &*after.name)];
            trf("Button {before}: now called {after}", &names)
        }
        (Some(before), Some(after)) if before.button.picture != after.button.picture => {
            trf("Button with another picture: {name}", &name)
        }
        _ if one.is_some() => trf("Button moved: {name}", &name),
        _ => trf("Buttons moved: {number}", &number),
    }
}

/// The setting's name on the iPad's page.
fn device_setting(setting: u8) -> &'static str {
    match setting {
        DEVICE_SCREEN_ON => tr("Keep the screen on"),
        DEVICE_DRAW_WITH => tr("Draw with"),
        DEVICE_DRAWING_AREA => tr("Drawing area"),
        DEVICE_FRAME_RATE => tr("Frame rate"),
        DEVICE_LIVE_NUMBERS => tr("Show live numbers"),
        DEVICE_COMMAND_KEY => tr("⌘ key acts as"),
        _ => tr("Name"),
    }
}

fn device_value(setting: u8, value: &[u8]) -> Option<String> {
    let first = value.first().copied()?;
    Some(match (setting, first) {
        (DEVICE_NAME, _) => String::from_utf8_lossy(value).into_owned(),
        (DEVICE_SCREEN_ON | DEVICE_LIVE_NUMBERS, DEVICE_ON) => written(tr("On")),
        (DEVICE_SCREEN_ON | DEVICE_LIVE_NUMBERS, _) => written(tr("Off")),
        (DEVICE_DRAW_WITH, DRAW_FINGER) => written(tr("Finger")),
        (DEVICE_DRAW_WITH, _) => "Apple Pencil".into(),
        (DEVICE_DRAWING_AREA, _) => format!("{first}%"),
        (DEVICE_FRAME_RATE, 0) => written(tr("Automatic")),
        (DEVICE_COMMAND_KEY, COMMAND_WINDOWS) => "Win".into(),
        (DEVICE_COMMAND_KEY, _) => "Ctrl".into(),
        _ => first.to_string(),
    })
}

/// `None` when it wasn't known.
fn value(kind: u8, value: u8, platform: Platform) -> Option<&'static str> {
    Some(match (kind, value) {
        (_, 0) => return None,
        (SCREEN_MODE, MODE_SECOND_SCREEN) => tr("Second screen"),
        (SCREEN_MODE, MODE_MIRROR) => tr("Mirror"),
        (SCREEN_MODE, _) => tr("Graphics tablet"),
        (SCREEN_SIDE, SIDE_LEFT) => platform.says(tr("Left of your PC"), tr("Left of your Mac")),
        (SCREEN_SIDE, SIDE_RIGHT) => platform.says(tr("Right of your PC"), tr("Right of your Mac")),
        (SCREEN_SIDE, SIDE_ABOVE) => platform.says(tr("Above your PC"), tr("Above your Mac")),
        (SCREEN_SIDE, SIDE_BELOW) => platform.says(tr("Below your PC"), tr("Below your Mac")),
        (SCREEN_SIDE, _) => tr("Between your monitors"),
        (SCREEN_TURN, TURN_UPRIGHT) => tr("Standing upright"),
        (SCREEN_TURN, _) => tr("Lying on its side"),
        (SCREEN_TEXT, TEXT_MORE_ROOM) => tr("More room"),
        (SCREEN_TEXT, TEXT_BIGGER) => tr("Bigger text"),
        (SCREEN_TEXT, _) => tr("Normal"),
        (_, FIT_FILL) => platform.says(tr("Fill the iPad"), tr("Fill your device")),
        _ => tr("Show everything"),
    })
}

/// `shown`, put together by [`trf`], as it is written.
fn logical_of(shown: &str) -> String {
    crate::i18n::automation(shown).map_or_else(|| shown.to_owned(), |names| names.name)
}

fn when(at: u64) -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let minutes = now.map_or(0, |now| now.as_secs().saturating_sub(at)) / 60;
    let number = |number: u64| number.to_string();
    match minutes {
        0 => tr("Just now").to_owned(),
        1..60 => trf("{number} min ago", &[("number", &number(minutes))]),
        60..1440 => trf("{number} h ago", &[("number", &number(minutes / 60))]),
        _ => tr("More than a day ago").to_owned(),
    }
}
