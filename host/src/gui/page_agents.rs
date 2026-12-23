//! "Use with your AI agent": the switch, the agents on this PC, and what
//! they changed ([`crate::agents`]).

use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{SystemTime, UNIX_EPOCH};

use eframe::egui::{Align, Layout, Ui};
use eternal_wire::v2::control::{
    FIT_FILL, MODE_MIRROR, MODE_SECOND_SCREEN, SCREEN_FIT, SCREEN_MODE, SCREEN_SIDE, SCREEN_TEXT,
    SCREEN_TURN, SIDE_ABOVE, SIDE_BELOW, SIDE_LEFT, SIDE_RIGHT, TEXT_BIGGER, TEXT_MORE_ROOM,
    TURN_UPRIGHT,
};
use tracing::{info, warn};

use super::theme::*;
use super::widgets::{self, Tone};
use super::{AnalyzerApp, Copied};
use crate::agents::connect::{self, Folders, Helper};
use crate::agents::{can_undo, new_key, Agent, Made};
use crate::i18n::{logical, tr, trf};

/// The page's name, and that of the row in Settings that opens it.
pub(super) const TITLE: &str = "Use with your AI agent";
/// Shown of the list.
const NEWEST: usize = 10;

#[derive(Default)]
pub(super) struct AgentsPage {
    /// The agents found on this PC when the page opened.
    found: Vec<Agent>,
    /// An agent's settings are being changed.
    working: Option<(Agent, Receiver<Result<(), String>>)>,
    failed: Option<Agent>,
    /// The channel couldn't be opened.
    refused: bool,
}

impl AnalyzerApp {
    pub(super) fn open_agents(&mut self) {
        let folders = Folders::of_this_user().unwrap_or_default();
        self.agents_page.found = Agent::ALL
            .into_iter()
            .filter(|agent| folders.has(*agent))
            .collect();
        self.agents_page.failed = None;
        self.page = super::Page::Agents;
    }

    pub(super) fn agents_page(&mut self, ui: &mut Ui) {
        self.agents_connected();
        let heading = ui.label(title(tr(TITLE)));
        widgets::automation_id(&heading, tr(TITLE));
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
                    tr("“Put the iPad on the left”"),
                    tr("“Make the text bigger”"),
                    tr("“Why does it stutter?”"),
                ] {
                    widgets::row_note(ui, example, TEXT_MUTED);
                }
            });
        } else {
            widgets::group(ui, tr("Your agents"), |ui| {
                for (at, agent) in Agent::ALL.into_iter().enumerate() {
                    if at > 0 {
                        widgets::rule(ui);
                    }
                    self.agent_row(ui, agent);
                }
                widgets::rule(ui);
                ui.add_space(11.0);
                let later = tr("ChatGPT can't connect yet. It will need its desktop app: in a browser it can't reach this PC.");
                widgets::row_note(ui, later, TEXT_MUTED);
            });
        }
        let changes = self.control.shared.agents.changes();
        if !changes.is_empty() {
            widgets::group(ui, tr("What they changed"), |ui| {
                self.agents_changes(ui, &changes)
            });
        }
        ui.add_space(8.0);
    }

    fn agents_switch(&mut self, ui: &mut Ui, on: bool) {
        let mut wanted = on;
        widgets::setting_row(
            ui,
            tr("Let AI agents use EternalMonitor"),
            tr("They see how your iPad is connected and set, and can change what is on the home page. They can't see your screen or connect an iPad."),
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
        }
        if on {
            widgets::row_note(
                ui,
                tr("What an agent reads here goes to the company that makes it, not to us."),
                TEXT_MUTED,
            );
        }
    }

    fn agent_row(&mut self, ui: &mut Ui, agent: Agent) {
        let agents = self.control.shared.agents.clone();
        let connection = agents.connection(agent);
        let page = &self.agents_page;
        let found = page.found.contains(&agent);
        let working = page.working.as_ref().is_some_and(|(at, _)| *at == agent);
        let idle = page.working.is_none();
        let text = match &connection {
            _ if working => tr("One moment"),
            None if !found => tr("Not found on this PC"),
            None => match agent {
                Agent::Claude => tr("The app from Anthropic"),
                Agent::ClaudeCode => tr("Claude for developers, in a terminal"),
            },
            Some(connection) if connection.seen => tr("Connected"),
            Some(_) => match agent {
                Agent::Claude => tr("Almost done. Close Claude completely and open it again."),
                Agent::ClaudeCode => tr("Almost done. Start Claude Code again."),
            },
        };
        let label = match connection {
            None => tr("Connect now"),
            Some(_) => tr("Disconnect"),
        };
        let mut clicked = false;
        let possible = found || connection.is_some();
        let width = match possible {
            true => widgets::button_width(ui, None, label),
            false => 0.0,
        };
        widgets::setting_row(ui, agent.name(), text, width, |ui| {
            if possible {
                let tone = Tone::Secondary;
                clicked = widgets::button_ex(ui, tone, None, label, idle, 0.0).clicked();
            }
        });
        if clicked {
            match &connection {
                None => self.connect_agent(ui, agent),
                Some(_) => self.disconnect_agent(ui, agent),
            }
        }
        if self.agents_page.failed == Some(agent) {
            widgets::row_note(ui, tr("That didn't work. Try again."), DANGER);
        }
        let new = connection.is_none();
        if let Some(connection) = connection {
            let options = [(true, tr("Look and change")), (false, tr("Only look"))];
            let mut may_change = connection.may_change;
            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                widgets::segmented(ui, ("agent may", agent), &mut may_change, &options);
            });
            ui.add_space(11.0);
            if may_change != connection.may_change {
                agents.set_may_change(agent, may_change);
            }
        }
        // The copied line connects it, and says so for a moment.
        let copied = self.recently_copied(Copied::AgentLine);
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
        }
    }

    fn agents_changes(&mut self, ui: &mut Ui, changes: &[Made]) {
        let device = self
            .control
            .shared
            .session
            .lock()
            .client_info()
            .map(|info| info.device_id);
        let mut undo = None;
        for (at, made) in changes.iter().take(NEWEST).enumerate() {
            if at > 0 {
                widgets::rule(ui);
            }
            let about = format!("{} · {}", made.agent.name(), when(made.at));
            let possible = can_undo(changes, made.id);
            let label = tr("Undo");
            let width = widgets::button_width(ui, None, label);
            widgets::setting_row(ui, &what(made), &about, width, |ui| {
                if made.undone {
                    ui.label(muted(tr("Undone")));
                } else if possible {
                    let here = device == Some(made.device);
                    let tone = Tone::Secondary;
                    ui.push_id(made.id, |ui| {
                        if widgets::button_ex(ui, tone, None, label, here, 0.0).clicked() {
                            undo = Some(made.id);
                        }
                    });
                }
            });
        }
        if let Some(id) = undo {
            self.undo_agents_change(id, None);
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
            self.agents_page.failed = Some(agent);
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
            self.agents_page.failed = Some(agent);
            return;
        };
        self.control.shared.agents.connected(agent, &helper.key);
        self.copy(ui.ctx(), Copied::AgentLine, helper.line());
    }

    /// Another program may have to start for it: not on the window's thread.
    fn change_agent(
        &mut self,
        ui: &Ui,
        agent: Agent,
        change: impl FnOnce(&Folders) -> Result<(), String> + Send + 'static,
    ) {
        self.agents_page.failed = None;
        let (done, working) = std::sync::mpsc::channel();
        let ctx = ui.ctx().clone();
        std::thread::spawn(move || {
            let folders = Folders::of_this_user().ok_or("no folder for this user".to_owned());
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
            Err(TryRecvError::Disconnected) => Err("it broke off".to_owned()),
            Ok(result) => result,
        };
        self.agents_page.working = None;
        let agents = &self.control.shared.agents;
        match result {
            Ok(()) => info!(agent = agent.name(), "The AI agent's settings were changed"),
            Err(error) => {
                warn!(agent = agent.name(), %error, "Could not change the AI agent's settings");
                // A disconnected one can't get in any more, so only a failed
                // Connect has something to say.
                if agents.connection(agent).is_some() {
                    agents.disconnected(agent);
                    self.agents_page.failed = Some(agent);
                }
            }
        }
    }
}

/// How it was and how it is now, in the home page's words.
fn what(made: &Made) -> String {
    let what = match made.kind {
        SCREEN_TEXT => tr("Text size"),
        SCREEN_FIT => tr("Picture"),
        _ => tr("Your iPad"),
    };
    // Put into a sentence, so as it is written and not as it is drawn.
    let written = |shown| logical(shown).unwrap_or(shown);
    let (what, after) = (written(what), value(made.kind, made.after));
    match value(made.kind, made.before) {
        Some(before) => trf(
            "{what}: {before}, now {after}",
            &[
                ("what", what),
                ("before", written(before)),
                ("after", written(after.unwrap_or_default())),
            ],
        ),
        None => trf(
            "{what}: now {after}",
            &[
                ("what", what),
                ("after", written(after.unwrap_or_default())),
            ],
        ),
    }
}

/// `None` when it wasn't known.
fn value(kind: u8, value: u8) -> Option<&'static str> {
    Some(match (kind, value) {
        (_, 0) => return None,
        (SCREEN_MODE, MODE_SECOND_SCREEN) => tr("Second screen"),
        (SCREEN_MODE, MODE_MIRROR) => tr("Mirror"),
        (SCREEN_MODE, _) => tr("Graphics tablet"),
        (SCREEN_SIDE, SIDE_LEFT) => tr("Left of your PC"),
        (SCREEN_SIDE, SIDE_RIGHT) => tr("Right of your PC"),
        (SCREEN_SIDE, SIDE_ABOVE) => tr("Above your PC"),
        (SCREEN_SIDE, SIDE_BELOW) => tr("Below your PC"),
        (SCREEN_SIDE, _) => tr("Between your monitors"),
        (SCREEN_TURN, TURN_UPRIGHT) => tr("Standing upright"),
        (SCREEN_TURN, _) => tr("Lying on its side"),
        (SCREEN_TEXT, TEXT_MORE_ROOM) => tr("More room"),
        (SCREEN_TEXT, TEXT_BIGGER) => tr("Bigger text"),
        (SCREEN_TEXT, _) => tr("Normal"),
        (_, FIT_FILL) => tr("Fill the iPad"),
        _ => tr("Show everything"),
    })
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
