//! Answers what an AI agent asks ([`crate::agents`]): how things are, and
//! changes. Those of the screen are carried out as the iPad's own wishes are
//! (`screen_asks`), the iPad's settings as on its page, and the buttons as on
//! theirs.
//!
//! A setting can be saved and not show: the second screen failed, say. What an
//! agent hears and what the list has is what is saved.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use eternal_wire::name;
use eternal_wire::v2::control::{
    ScreenState, Wish, DEVICE_NAME, FEATURE_SCREEN_CONTROLS, FIT_FILL, FIT_WHOLE_PICTURE,
    MODE_MIRROR, MODE_SECOND_SCREEN, MODE_TABLET, SCREEN_FIT, SCREEN_MODE, SCREEN_SIDE,
    SCREEN_TEXT, SCREEN_TURN, TURN_SIDEWAYS, TURN_UPRIGHT,
};
use serde_json::{json, Value};
use tokio::sync::oneshot;
use tracing::info;

use super::page_device::Stands;
use super::{
    screen_asks, AnalyzerApp, ClientSnapshot, Platform, ScreenMode, StatsSnapshot, StreamState,
};
use crate::agents::tools::buttons::{self, Rearrange};
use crate::agents::tools::{self, device, Ask, Outcome, Step};
use crate::agents::{is_known, later, Agent, Answer, Call, Made, What, ANSWERED_WITHIN};
use crate::deck::book::Refused;
use crate::i18n::{tr, Lang};
use crate::picture::Picture;
use crate::transport::session::ClientInfo;
use crate::vdd_settings::Orientation;

const NO_DEVICE: &str =
    "No iPad or iPhone is connected. The person has to open EternalMonitor on it first.";
const NEVER_CONNECTED: &str = "No iPad or iPhone has been connected to this computer yet.";
const BUSY: &str =
    "EternalMonitor was busy with an earlier change, so nothing of this was done. Ask again.";
const STOPPED: &str = "The person no longer lets this agent change anything. Nothing was done.";
const NO_BUTTONS: &str =
    "The buttons aren't ready yet. Nothing was changed. Ask again in a moment.";
/// Sources of buttons that haven't looked at the computer by then are left
/// out: a program can be stuck.
const SOURCES_LOOK: Duration = Duration::from_secs(5);
const NOTHING_TO_UNDO: &str = "There is no change of this agent that can be undone now.";
const ONLY_THE_PERSON: &str = "The last change of this agent added a button for a microphone, or one that records or goes live. Only the person can remove it: in EternalMonitor, Settings, Use with your AI agent, with Undo beside this change. Nothing was undone.";

/// Requests that change something, one at a time.
#[derive(Default)]
pub(super) struct AgentAsks {
    waiting: VecDeque<Job>,
    /// Questions about the buttons, until the deck knows.
    buttons: Vec<Call>,
    /// Changes an agent was refused to undo, because somebody chose something
    /// else: the next time it gets the one before.
    refused: Vec<u64>,
}

struct Job {
    /// Who hears of it. `None`: the person in this window asked.
    agent: Option<(Agent, oneshot::Sender<Answer>)>,
    /// The one it is about. `None`: it needs none.
    device: Option<u64>,
    does: Does,
    /// A person's click waits for its turn as long as it takes.
    since: Option<Instant>,
    steps: VecDeque<Step>,
    going: Option<Going>,
    results: Vec<(Step, Outcome)>,
    /// Buttons are back where they were.
    buttons: bool,
    /// Why nothing of it was done, for the agent.
    refused: Option<String>,
    /// When it was counted as a change of the agent.
    counted: Option<Instant>,
}

enum Does {
    Change,
    /// Takes back the agent's last change, chosen once it is its turn.
    UndoLast,
    /// Takes back this change.
    Undo(u64),
}

/// The change on its way.
struct Going {
    step: Step,
    /// What the list has of it, or would have if it is an Undo.
    what: What,
    /// It is new: the setting was another before.
    new: bool,
    /// How the device had it.
    before: Vec<u8>,
    /// Its number in the list.
    listed: Option<u64>,
}

/// What became of a change when it was its turn.
enum Begun {
    Over(Outcome),
    /// Something else has to end first.
    Waits,
    Going {
        new: bool,
        before: Vec<u8>,
        what: What,
    },
}

/// What the page has beside a change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Undo {
    Offered,
    /// It is being undone, or waits for its turn.
    Waits,
    Undone,
    Overruled,
    /// With the reason in a few words.
    NotNow(String),
}

fn wish(kind: u8, value: u8) -> Wish {
    Wish {
        number: 0,
        kind,
        value,
    }
}

impl AnalyzerApp {
    /// At every pass, also while the window is minimised or in the tray.
    pub(super) fn agent_asks(&mut self, client: &ClientSnapshot) {
        // From one report to the next: an agent hears of the last seconds, and
        // not of all since the window was drawn.
        self.quality
            .update(client.session_id, client.report.as_ref());
        for call in self.control.shared.agents.calls() {
            self.agent_call(call, client);
        }
        self.settle_agents_changes(client);
        for call in std::mem::take(&mut self.agents.buttons) {
            self.agents_buttons(call);
        }
        while let Some(mut job) = self.agents.waiting.pop_front() {
            if job.not_begun() {
                self.settle_agents_changes(client);
            }
            if !self.agent_goes_on(&mut job, client) {
                self.agents.waiting.push_front(job);
                break;
            }
            self.finish(job, client);
        }
        self.settle_agents_changes(client);
    }

    /// Answers `call`, or puts it where it waits for its turn.
    fn agent_call(&mut self, call: Call, client: &ClientSnapshot) {
        let connected = client.info.as_ref().map(|info| info.device_id);
        let begun = match &call.ask {
            Ask::Status => Err(Ok(self.agent_status(client))),
            Ask::Health => Err(self.agent_health(client)),
            Ask::Device(name) => {
                let known = self.agent_names(name.as_deref());
                Err(known.map(|_| self.agent_device(client)))
            }
            Ask::Buttons | Ask::Find(_) | Ask::Rearrange(_) => {
                return self.agents.buttons.push(call);
            }
            Ask::Change(wishes) => connected.ok_or(Err(NO_DEVICE.into())).map(|device| {
                let steps = wishes.iter().copied().map(Step::Screen);
                (Does::Change, Some(device), steps.collect())
            }),
            Ask::ChangeDevice(name, steps) => {
                let own = steps.iter().any(|step| matches!(step, Step::Device { .. }));
                let device = self.agent_names(Some(name)).and_then(|device| {
                    if own {
                        self.agent_reaches(client)?;
                    }
                    Ok(own.then_some(device))
                });
                let steps = steps.iter().cloned().collect();
                device
                    .map(|device| (Does::Change, device, steps))
                    .map_err(Err)
            }
            Ask::Undo => Ok((Does::UndoLast, None, VecDeque::new())),
        };
        let (does, device, steps) = match begun {
            Ok(begun) => begun,
            Err(answer) => {
                self.control.shared.agents.came(call.agent, call.asked, 0);
                let _ = call.reply.send(answer);
                return;
            }
        };
        let counted = matches!(does, Does::Change).then_some(call.asked);
        self.agents.waiting.push_back(Job {
            agent: Some((call.agent, call.reply)),
            device,
            does,
            since: Some(call.asked),
            steps,
            going: None,
            results: Vec::new(),
            buttons: false,
            refused: None,
            counted,
        });
    }

    /// The window is about to close for an update.
    pub(super) fn agents_hear_of_the_update(&mut self) {
        self.control.shared.agents.closes_for_update();
        let jobs = self.agents.waiting.drain(..);
        let jobs = jobs.filter_map(|job| job.agent.map(|(_, reply)| reply));
        let calls = self.agents.buttons.drain(..).map(|call| call.reply);
        for reply in jobs.chain(calls) {
            let _ = reply.send(Err(crate::agents::UPDATING.into()));
        }
    }

    /// The person takes back the change `id`.
    pub(super) fn undo_agents_change(&mut self, id: u64) {
        let changes = self.control.shared.agents.changes();
        let Some(made) = changes.iter().find(|made| made.id == id) else {
            return;
        };
        self.agents.waiting.push_back(Job {
            agent: None,
            device: match made.what {
                What::Screen { device, .. } | What::Device { device, .. } => Some(device),
                What::Picture { .. } | What::Buttons(_) => None,
            },
            does: Does::Undo(id),
            since: None,
            steps: VecDeque::new(),
            going: None,
            results: Vec::new(),
            buttons: false,
            refused: None,
            counted: None,
        });
    }

    /// What can be done about each of `some` of the `changes`, and whether it
    /// is saved but not showing.
    pub(super) fn agents_undos(
        &mut self,
        changes: &[Made],
        some: &[Made],
        client: &ClientSnapshot,
    ) -> Vec<(Undo, bool)> {
        let screen = self.agents_screen(client);
        let standing = self.control.shared.agents.standing();
        let undo = |made: &Made| match () {
            _ if made.undone => Undo::Undone,
            _ if self.agents.undoes(made.id) => Undo::Waits,
            _ if made.overruled => Undo::Overruled,
            _ => match self.undo_is_possible(changes, made, screen.as_ref(), client) {
                Ok(()) => Undo::Offered,
                Err(why) => Undo::NotNow(why),
            },
        };
        let hidden = |made: &Made| {
            let What::Screen {
                device,
                kind,
                after,
                ..
            } = made.what
            else {
                return false;
            };
            let state = screen.as_ref().filter(|(here, _)| *here == device);
            standing.iter().any(|standing| standing.id == made.id)
                && state.is_some_and(|(_, state)| tools::value_of(state, kind) != after)
        };
        some.iter().map(|made| (undo(made), hidden(made))).collect()
    }

    /// The connected device and how its screen is.
    fn agents_screen(&mut self, client: &ClientSnapshot) -> Option<(u64, ScreenState)> {
        let info = client.info.as_ref()?;
        Some((info.device_id, self.agent_sees(info)))
    }

    /// Whether taking back `made` would do something now. If not, why, in a few
    /// words for the page.
    fn undo_is_possible(
        &self,
        changes: &[Made],
        made: &Made,
        screen: Option<&(u64, ScreenState)>,
        client: &ClientSnapshot,
    ) -> Result<(), String> {
        let not_now = || Err(tr("Not possible now").to_owned());
        if made.undone || made.overruled || !is_known(made) {
            return not_now();
        }
        if later(changes, made).is_some() {
            return Err(tr("Undo the later change first").to_owned());
        }
        let here = client.info.as_ref().map(|info| info.device_id);
        let possible = match &made.what {
            What::Screen { device, .. } | What::Device { device, .. } if here != Some(*device) => {
                let away = self.platform.says(
                    tr("Your iPad isn't connected"),
                    tr("Your device isn't connected"),
                );
                return Err(away.to_owned());
            }
            What::Screen { kind, before, .. } => {
                screen.is_some_and(|(_, state)| tools::possible(state, wish(*kind, *before)))
            }
            What::Device { setting, .. } => self.device_says(*setting, client).is_some(),
            What::Picture { .. } => true,
            What::Buttons(what) => {
                return match self.control.shared.deck.can_take_back(what) {
                    Some(Ok(_)) => Ok(()),
                    Some(Err(why)) => Err(why.says().shown()),
                    None => Err(tr("One moment").to_owned()),
                }
            }
        };
        match possible {
            true => Ok(()),
            false => not_now(),
        }
    }

    /// The person's later choice, here or on the device, takes the changes it
    /// replaced from the list of what can be undone.
    fn settle_agents_changes(&mut self, client: &ClientSnapshot) {
        let shared = self.control.shared.clone();
        for made in shared.agents.standing() {
            // What this app itself is changing, an Undo say, is nobody else's
            // choice.
            let mut going = self
                .agents
                .waiting
                .iter()
                .filter_map(|job| job.going.as_ref());
            if going.any(|going| going.what.meets(&made.what)) {
                continue;
            }
            let info = client.info.as_ref();
            let other = match &made.what {
                What::Screen {
                    device,
                    kind,
                    after,
                    ..
                } => {
                    let here = info.filter(|info| info.device_id == *device);
                    let set = here.and_then(|info| self.set_for(*kind, info));
                    set.is_some_and(|set| set != *after)
                }
                What::Device {
                    device,
                    setting,
                    after,
                    ..
                } => {
                    let here = info.is_some_and(|info| info.device_id == *device);
                    let now = here.then(|| self.device_says(*setting, client)).flatten();
                    now.is_some_and(|(now, on_its_way)| !on_its_way && now != *after)
                }
                What::Picture { picture, .. } => self.agents_picture() != Some(*picture),
                What::Buttons(_) => false,
            };
            if other {
                shared.agents.overrule(&made.what);
            }
        }
        let touched = shared.deck.take_touched();
        let agents = &shared.agents;
        agents.settle_buttons(&touched, |changed| {
            shared.deck.is_as_left(changed) != Some(false)
        });
    }

    /// The last change of `agent` that can be undone now. If somebody else has
    /// to undo something first, the error says that to the agent, and which
    /// change to leave out the next time.
    fn last_of<'a>(
        &self,
        agent: Agent,
        changes: &'a [Made],
        screen: Option<&(u64, ScreenState)>,
        client: &ClientSnapshot,
    ) -> Result<Option<&'a Made>, (Option<u64>, String)> {
        let possible = |made: &Made| self.undo_is_possible(changes, made, screen, client).is_ok();
        let own = changes.iter().filter(|made| {
            let left_out = self.agents.refused.contains(&made.id);
            made.agent == agent && !made.undone && (!left_out || possible(made))
        });
        let here = |made: &&Made| match made.what {
            What::Screen { device, .. } | What::Device { device, .. } => {
                screen.is_some_and(|(here, _)| *here == device)
            }
            What::Picture { .. } | What::Buttons(_) => true,
        };
        for made in own.clone().filter(here) {
            let again = "Nothing was undone. Call undo_change again for the change before.";
            if made.overruled {
                return Err((Some(made.id), format!(
                    "Somebody has chosen something else for {} since this agent changed it, so that stays. {again}",
                    name_of(&made.what)
                )));
            }
            if matches!(&made.what, What::Buttons(what) if buttons::only_the_person(what)) {
                return Err((None, ONLY_THE_PERSON.into()));
            }
            if possible(made) {
                return Ok(Some(made));
            }
            if later(changes, made).is_some_and(|later| later.agent != agent) {
                return Err((Some(made.id), format!(
                    "Another agent has changed {} since, and that has to be undone first: by that agent, or by the person in the app. {again}",
                    name_of(&made.what)
                )));
            }
        }
        if screen.is_none() && own.clone().any(|made| !made.overruled) {
            return Err((None, NO_DEVICE.into()));
        }
        Ok(None)
    }

    /// Chooses what to do about `job`'s undo. The error is for the agent.
    fn begin_undo(&mut self, job: &mut Job, client: &ClientSnapshot) -> Result<(), String> {
        let shared = self.control.shared.clone();
        let changes = shared.agents.changes();
        let screen = self.agents_screen(client);
        let made = match (&job.does, &job.agent) {
            (Does::Undo(id), _) => {
                let made = changes.iter().find(|made| made.id == *id);
                made.filter(|made| {
                    self.undo_is_possible(&changes, made, screen.as_ref(), client)
                        .is_ok()
                })
            }
            (Does::UndoLast, Some((agent, _))) => {
                match self.last_of(*agent, &changes, screen.as_ref(), client) {
                    Ok(made) => made,
                    Err((next, why)) => {
                        self.agents.refused.extend(next);
                        return Err(why);
                    }
                }
            }
            _ => return Ok(()),
        };
        let made = made.ok_or(NOTHING_TO_UNDO)?;
        if let Some((agent, _)) = &job.agent {
            let changes = match &made.what {
                What::Buttons(what) => {
                    let count = shared.deck.can_take_back(what);
                    (count.map_or(0, |count| count.unwrap_or(0)), true)
                }
                _ => (1, false),
            };
            let now = Instant::now();
            shared.agents.count(*agent, changes, now)?;
            job.counted = Some(now);
        }
        job.does = Does::Undo(made.id);
        match &made.what {
            What::Screen {
                device,
                kind,
                before,
                ..
            } => {
                job.device = Some(*device);
                job.steps = [Step::Screen(wish(*kind, *before))].into();
            }
            What::Device {
                device,
                setting,
                before,
                ..
            } => {
                job.device = Some(*device);
                job.steps = [Step::Device {
                    setting: *setting,
                    value: before.clone(),
                }]
                .into();
            }
            What::Picture { picture_before, .. } => {
                job.steps = [Step::Picture(*picture_before)].into();
            }
            What::Buttons(what) => {
                let back = shared.deck.take_back(what);
                let numbers = back.map_err(|_| NOTHING_TO_UNDO)?;
                shared.agents.undone_buttons(made.id, &numbers);
                job.buttons = true;
            }
        }
        Ok(())
    }

    /// True once `job` is over.
    fn agent_goes_on(&mut self, job: &mut Job, client: &ClientSnapshot) -> bool {
        let since = *job.since.get_or_insert_with(Instant::now);
        let late = since.elapsed() >= ANSWERED_WITHIN;
        let info = client.info.as_ref();
        if job.not_begun() {
            if job.stopped(&self.control.shared.agents) {
                return job.refuse(STOPPED);
            }
            if late {
                return job.refuse(match (info, job.device) {
                    (None, Some(_)) => NO_DEVICE,
                    _ => BUSY,
                });
            }
        }
        // A change of mode restarts the stream, and the device can be away
        // for a moment.
        let away = |job: &Job| {
            job.device
                .is_some_and(|device| info.is_none_or(|info| info.device_id != device))
        };
        if away(job) {
            if late {
                job.end(Outcome::NotBegun);
            }
            return late;
        }
        if job.not_begun() {
            // Only after a restart is it known what is possible.
            let screen = self.agents_screen(client);
            if screen.is_some_and(|(_, state)| state.busy & 1 << SCREEN_MODE != 0) {
                return false;
            }
            if let Err(why) = self.begin_undo(job, client) {
                return job.refuse(&why);
            }
        }
        loop {
            if let Some(going) = job.going.take() {
                let Some(outcome) = self.step_went(&going, client, late) else {
                    job.going = Some(going);
                    return false;
                };
                let Going {
                    step, new, listed, ..
                } = going;
                info!(setting = step.name(), ?outcome, "An AI agent's change");
                // One tried again without success has changed nothing.
                let nothing =
                    outcome == Outcome::DidNotHappen || outcome == Outcome::SetNotShowing && !new;
                if let Some(id) = listed.filter(|_| nothing) {
                    self.control.shared.agents.forget(id);
                }
                job.results.push((step, outcome));
            }
            // Nobody waits for the rest any more, or may ask for it.
            if job.stopped(&self.control.shared.agents) {
                job.end(Outcome::Stopped);
            }
            if late {
                job.end(Outcome::NotBegun);
            }
            let Some(step) = job.steps.front().cloned() else {
                return true;
            };
            match self.step_begins(&step, client) {
                Begun::Waits => return false,
                Begun::Over(outcome) => job.results.push((step, outcome)),
                Begun::Going { new, before, what } => {
                    // Listed at once, so that it is even if the device or the
                    // app is gone before the end.
                    let agent = job
                        .agent
                        .as_ref()
                        .filter(|_| matches!(job.does, Does::Change));
                    let agents = &self.control.shared.agents;
                    let listed = agent.map(|(agent, _)| agents.note(*agent, what.clone()));
                    job.going = Some(Going {
                        step,
                        what,
                        new,
                        before,
                        listed,
                    });
                }
            }
            job.steps.pop_front();
        }
    }

    /// Carries out `step`, if it is possible and new.
    fn step_begins(&mut self, step: &Step, client: &ClientSnapshot) -> Begun {
        let info = client.info.as_ref();
        match step {
            Step::Screen(wish) => {
                let Some(info) = info else {
                    return Begun::Waits;
                };
                let state = self.agent_sees(info);
                // What is on its way decides what is possible next.
                if state.busy & (1 << SCREEN_MODE | 1 << wish.kind) != 0 {
                    return Begun::Waits;
                }
                let shown = tools::value_of(&state, wish.kind);
                let set = self.set_for(wish.kind, info).unwrap_or(shown);
                if shown == wish.value && set == wish.value {
                    return Begun::Over(Outcome::WasSo);
                }
                if !tools::possible(&state, *wish) {
                    return Begun::Over(Outcome::NotPossibleNow);
                }
                self.carry_out(*wish, info);
                let new = set != wish.value;
                Begun::Going {
                    new,
                    before: Vec::new(),
                    what: What::Screen {
                        device: info.device_id,
                        kind: wish.kind,
                        before: if new && set != 0 { set } else { shown },
                        after: wish.value,
                    },
                }
            }
            Step::Device { setting, value } => {
                let Some(info) = info.filter(|_| self.agent_reaches(client).is_ok()) else {
                    return Begun::Over(Outcome::NotPossibleNow);
                };
                if self.device_stands(client) == Some(Stands::Between) {
                    return Begun::Waits;
                }
                let windows = self.platform == Platform::Windows;
                let now = self.device_says(*setting, client);
                let now = now.filter(|_| device::may_be_set(*setting, windows));
                match now {
                    None => Begun::Over(Outcome::NotPossibleNow),
                    Some((_, true)) => Begun::Waits,
                    Some((now, _)) if now == *value => Begun::Over(Outcome::WasSo),
                    Some((now, _)) => {
                        self.want(*setting, value.clone());
                        Begun::Going {
                            new: true,
                            before: now.clone(),
                            what: What::Device {
                                device: info.device_id,
                                setting: *setting,
                                before: now,
                                after: value.clone(),
                            },
                        }
                    }
                }
            }
            Step::Picture(picture) => match self.agents_picture() {
                None => Begun::Over(Outcome::OwnNumbers),
                Some(now) if now == *picture => Begun::Over(Outcome::WasSo),
                Some(now) => {
                    self.set_picture(*picture);
                    Begun::Going {
                        new: true,
                        before: Vec::new(),
                        what: What::Picture {
                            picture_before: now,
                            picture: *picture,
                        },
                    }
                }
            },
        }
    }

    /// What came of the change on its way. `None` while it still is.
    fn step_went(&mut self, going: &Going, client: &ClientSnapshot, late: bool) -> Option<Outcome> {
        let info = client.info.as_ref();
        match &going.step {
            Step::Picture(_) => Some(Outcome::Done),
            Step::Screen(wish) => {
                let info = info?;
                let state = self.agent_sees(info);
                let busy = state.busy & 1 << wish.kind != 0;
                if busy && !late {
                    return None;
                }
                let shown = tools::value_of(&state, wish.kind);
                let set = self.set_for(wish.kind, info).unwrap_or(shown);
                Some(match () {
                    _ if busy => Outcome::StillChanging,
                    _ if shown == wish.value => Outcome::Done,
                    _ if set == wish.value => Outcome::SetNotShowing,
                    _ => Outcome::DidNotHappen,
                })
            }
            Step::Device { setting, value } => {
                let now = match self.device_says(*setting, client) {
                    Some((now, false)) => now,
                    _ => return late.then_some(Outcome::StillChanging),
                };
                if now == *value {
                    return Some(Outcome::Done);
                }
                // The device writes a name its own way.
                if *setting != DEVICE_NAME || now == going.before {
                    return Some(Outcome::DidNotHappen);
                }
                if let (Some(id), Some(info)) = (going.listed, info) {
                    let what = What::Device {
                        device: info.device_id,
                        setting: *setting,
                        before: going.before.clone(),
                        after: now,
                    };
                    self.control.shared.agents.correct(id, what);
                }
                Some(Outcome::Done)
            }
        }
    }

    fn finish(&mut self, job: Job, client: &ClientSnapshot) {
        if let (Does::Undo(id), Some((step, outcome))) = (&job.does, job.results.first()) {
            let set = match step {
                Step::Screen(wish) => client.info.as_ref().and_then(|info| {
                    let here = Some(info.device_id) == job.device;
                    let set = here.then(|| self.set_for(wish.kind, info)).flatten();
                    set.map(|set| set == wish.value)
                }),
                _ if *outcome == Outcome::StillChanging => None,
                _ => Some(matches!(outcome, Outcome::Done | Outcome::WasSo)),
            };
            if set.unwrap_or(*outcome == Outcome::StillChanging) {
                self.control.shared.agents.undone(*id);
            }
        }
        let Some((agent, reply)) = job.agent else {
            return;
        };
        if let Some(counted) = job.counted.filter(|_| !job.buttons) {
            let done = job.results.iter().filter(|(_, outcome)| outcome.counts());
            let agents = &self.control.shared.agents;
            agents.came(agent, counted, done.count());
        }
        if let Some(why) = job.refused {
            let _ = reply.send(Err(why));
            return;
        }
        let results = job.results.iter();
        let results: Vec<_> = results
            .map(|(step, how)| tools::result(step, *how))
            .collect();
        let mut answer = json!({"results": results, "status": self.agent_status(client)});
        let mut steps = job.results.iter().map(|(step, _)| step);
        if steps.any(|step| !matches!(step, Step::Screen(_))) {
            answer["device_settings"] = self.agent_device(client);
        }
        if job.buttons {
            answer["results"] = json!([{"setting": "buttons", "outcome": "done", "note": "Buttons that somebody has changed since stay as they are."}]);
            answer["buttons"] = buttons::pages(&self.control.shared.deck.view());
        }
        let _ = reply.send(Ok(answer));
    }

    // ── The buttons ─────────────────────────────────────────────────────────

    /// Answers `call` once the deck has looked at the computer for it.
    fn agents_buttons(&mut self, call: Call) {
        let deck = self.control.shared.deck.clone();
        let waited = call.asked.elapsed();
        if call.reply.is_closed() {
            return;
        }
        let ready = deck.ready_for_an_agent(call.asked);
        let view = deck.view();
        if view.starting && waited >= ANSWERED_WITHIN {
            self.control.shared.agents.came(call.agent, call.asked, 0);
            let _ = call.reply.send(Err(NO_BUTTONS.into()));
            return;
        }
        if view.starting || !ready && waited < SOURCES_LOOK {
            self.agents.buttons.push(call);
            return;
        }
        let answer: Answer = match &call.ask {
            Ask::Find(search) => Ok(buttons::found(&view, search)),
            Ask::Rearrange(_) if !self.control.shared.agents.may_change(call.agent) => {
                Err(STOPPED.into())
            }
            Ask::Rearrange(change) => self.agent_rearranges(call.agent, change),
            _ => Ok(buttons::pages(&view)),
        };
        if !answer
            .as_ref()
            .is_ok_and(|answer| answer["outcome"] == "done")
        {
            self.control.shared.agents.came(call.agent, call.asked, 0);
        }
        let _ = call.reply.send(answer);
    }

    fn agent_rearranges(&mut self, agent: Agent, change: &Rearrange) -> Answer {
        let shared = &self.control.shared;
        let mut full = Refused::PageFull;
        for change in change.changes(&shared.deck.view())? {
            let mut done = match shared.deck.change_for_an_agent(change) {
                Ok(done) => done,
                Err(why @ (Refused::PageFull | Refused::TooManyPages)) => {
                    full = why;
                    continue;
                }
                Err(Refused::Gone) => return Err(buttons::gone("button or page")),
                Err(why) => {
                    let why = why.says().spoken(Lang::En);
                    return Err(format!("{why} Nothing was changed."));
                }
            };
            done.buttons.retain(|button| button.before != button.after);
            let new = !done.buttons.is_empty();
            info!(
                agent = agent.name(),
                buttons = done.buttons.len(),
                "An AI agent's change"
            );
            let ids: Vec<_> = done.buttons.iter().map(|changed| changed.button).collect();
            if new {
                shared.agents.note(agent, What::Buttons(done));
            }
            let view = shared.deck.view();
            let mut answer = buttons::pages(&view);
            answer["outcome"] = if new { "done" } else { "was_already_so" }.into();
            answer["changed"] = ids.into();
            if view.unsaved {
                answer["not_saved"] = "It is gone when EternalMonitor starts again.".into();
            }
            return Ok(answer);
        }
        let why = full.says().spoken(Lang::En);
        Err(format!(
            "{why} Nothing was changed. Give another page, new_page, or fewer buttons."
        ))
    }

    // ── The device's own settings ───────────────────────────────────────────

    /// The one device there is, if `name` is how it is called.
    fn agent_names(&self, name: Option<&str>) -> Result<u64, String> {
        let known = self.last_ipad.as_ref().ok_or(NEVER_CONNECTED)?;
        let plain = |given: &str| name::of_program(given).to_lowercase();
        if name.is_some_and(|name| plain(name) != plain(&known.name)) {
            return Err(format!(
                "EternalMonitor knows no device of that name. The one that was connected last has this name, chosen by a person: {}",
                json!(name::of_program(&known.name))
            ));
        }
        Ok(known.id)
    }

    /// Why the device's own settings can't be changed now.
    fn agent_reaches(&self, client: &ClientSnapshot) -> Result<(), String> {
        let why = match self.device_stands(client) {
            Some(Stands::Live | Stands::Between) if client.info.is_some() => return Ok(()),
            None => NEVER_CONNECTED,
            Some(Stands::Buttons) => "The device shows its buttons and no picture, and keeps its settings to itself meanwhile. The person can open its menu and show the screen again.",
            Some(Stands::NotPaired) => "This computer isn't paired with the device, so its settings can be changed only on it. The person can pair them in the app.",
            Some(Stands::Older) => "The app on the device is too old for this. The person can update it.",
            Some(_) => "The device isn't connected, so only its picture can be changed. The person has to open EternalMonitor on it first.",
        };
        Err(format!("{why} Nothing was changed."))
    }

    /// How the connected device has `setting`, if it can be changed, and
    /// whether another value is on its way.
    fn device_says(&self, setting: u8, client: &ClientSnapshot) -> Option<(Vec<u8>, bool)> {
        let session = client.session_id.filter(|_| client.info.is_some())?;
        let said = self.control.shared.device_settings.said(session)?;
        let mut settings = said.settings.iter();
        let now = settings.find(|now| now.kind == setting && now.can)?;
        Some((now.value.clone(), said.wishes.contains_key(&setting)))
    }

    /// The picture chosen, unless it is made of numbers someone set.
    fn agents_picture(&self) -> Option<Picture> {
        let fixed = self.overrides.target_fps.env().is_some();
        self.picture().filter(|_| !fixed)
    }

    fn agent_device(&self, client: &ClientSnapshot) -> Value {
        let mut answer = json!({
            "connected": client.info.is_some(),
            "picture": device::picture_word(self.agents_picture()),
            "note": tools::NEVER,
        });
        let Some(known) = &self.last_ipad else {
            return answer;
        };
        answer["name_chosen_by_a_person"] = name::of_program(&known.name).into();
        let windows = self.platform == Platform::Windows;
        let session = client.session_id.filter(|_| client.info.is_some());
        let said = session.and_then(|session| self.control.shared.device_settings.said(session));
        let settings = match said.filter(|said| said.allows) {
            Some(said) => {
                let now = said.settings.iter().map(|now| (now.kind, &*now.value));
                device::settings(now, windows)
            }
            None => {
                answer["as_it_was_last"] = true.into();
                let last = known.settings.iter().map(|last| (last.kind, &*last.value));
                device::settings(last, windows)
            }
        };
        answer["settings"] = settings.into();
        if let Err(why) = self.agent_reaches(client) {
            answer["can_change_only_the_picture"] = why.replace(" Nothing was changed.", "").into();
        }
        answer
    }

    /// The screen's state as the iPad hears it, for a device of any version.
    fn agent_sees(&mut self, info: &ClientInfo) -> ScreenState {
        self.read_desk();
        let mut state = self.screen_state(info);
        // Until someone chose, it shows everything.
        if state.fit == 0 {
            state.fit = FIT_WHOLE_PICTURE;
        }
        // As the home page's own button.
        if info.feature_caps & FEATURE_SCREEN_CONTROLS == 0 {
            state.can &= !(1 << SCREEN_FIT);
        }
        state
    }

    /// How the setting `kind` is saved for the connected device `info`, which
    /// is what the next start shows. `None` when that isn't known.
    fn set_for(&self, kind: u8, info: &ClientInfo) -> Option<u8> {
        let shared = &self.control.shared;
        Some(match kind {
            SCREEN_MODE => match self.screen_mode() {
                ScreenMode::Second => MODE_SECOND_SCREEN,
                ScreenMode::Mirror => MODE_MIRROR,
                ScreenMode::Tablet => MODE_TABLET,
            },
            SCREEN_TURN => match self.settings_vdd_orientation {
                Orientation::Landscape => TURN_SIDEWAYS,
                Orientation::Portrait => TURN_UPRIGHT,
            },
            SCREEN_TEXT => {
                let menu = crate::capture::vdd_resolution_menu(shared)?;
                menu.text_sizes()?;
                menu.saved_text.map_or(0, |text| text as u8 + 1)
            }
            // On its way there it is as good as chosen.
            SCREEN_SIDE => {
                let asked = shared.desk.asked();
                let chosen = asked.or_else(|| shared.desk.chosen(info.device_id));
                chosen.map_or_else(
                    || screen_asks::side_shown(shared, info.device_id),
                    screen_asks::side_number,
                )
            }
            SCREEN_FIT if self.fills(info.device_id) == Some(true) => FIT_FILL,
            SCREEN_FIT => FIT_WHOLE_PICTURE,
            _ => return None,
        })
    }

    fn agent_status(&mut self, client: &ClientSnapshot) -> Value {
        let snap = StatsSnapshot::take();
        let stream = match StreamState::of(&snap, client) {
            StreamState::Off => "off",
            StreamState::Starting => "starting",
            StreamState::Recovering => "starting_again_after_a_problem",
            StreamState::WaitingForPort => "another_program_uses_its_connection",
            StreamState::ShuttingDown => "closing",
            StreamState::Ready => "ready_for_a_device",
            StreamState::Streaming => "showing",
            StreamState::Paused => "paused_by_the_computer",
        };
        let mut status = json!({
            "eternalmonitor": env!("CARGO_PKG_VERSION"),
            "computer": if cfg!(windows) { "Windows PC" } else { "Mac" },
            "stream": stream,
            "picture": device::picture_word(self.agents_picture()),
            "device": Value::Null,
        });
        if let Some(info) = &client.info {
            let state = self.agent_sees(info);
            status["device"] = json!({
                "name_chosen_by_a_person": name::of_program(&info.device_name),
                "connected_by": if client.on_usb() { "cable" } else { "wifi" },
            });
            let waits: Vec<_> = tools::kinds()
                .filter_map(|kind| {
                    let shown = tools::value_of(&state, kind);
                    let set = self.set_for(kind, info)?;
                    (shown != 0 && set != shown).then_some((kind, set))
                })
                .collect();
            status["screen"] = tools::screen(&state, &waits);
        }
        status
    }

    fn agent_health(&mut self, client: &ClientSnapshot) -> Answer {
        if client.info.is_none() {
            return Err(NO_DEVICE.into());
        }
        let snap = StatsSnapshot::take();
        let quality = self
            .quality
            .update(client.session_id, client.report.as_ref());
        let round = |value: f64| (value * 10.0).round() / 10.0;
        let mut health = json!({
            "connection": quality.to_lowercase(),
            "connected_by": if client.on_usb() { "cable" } else { "wifi" },
            "lost_percent": self.quality.lost_percent.map(round),
            "pictures_a_second": {
                "wanted": self.overrides.target_fps.live(self.settings_fps_target),
                "from_the_screen": round(snap.capture_fps),
                "encoded": round(snap.encode_fps),
                "sent": round(snap.transport_fps),
            },
            "megabits_a_second": {
                "used": round(snap.bandwidth_mbps),
                "at_most": round(f64::from(self.settings_bitrate_mbps)),
            },
            "encoder": super::friendly_codec(&snap.codec_name),
            "encoded_by_the_processor": snap.using_software_fallback,
            "paused_by_the_computer": client.capture_block.is_some(),
            "note": "Few pictures from the screen are normal while nothing moves on it.",
        });
        if let Some(report) = &client.report {
            let tenths = |value: u16| f64::from(value) / 10.0;
            health["pictures_a_second"]["shown_on_the_device"] =
                tenths(report.decode_fps_x10).into();
            health["round_trip_ms"] = tenths(report.rtt_ms_x10).into();
            // 0 until both clocks agree.
            if report.e2e_latency_ms_x10 > 0 {
                health["delay_ms"] = tenths(report.e2e_latency_ms_x10).into();
            }
        }
        Ok(health)
    }
}

impl AgentAsks {
    fn undoes(&self, id: u64) -> bool {
        self.waiting
            .iter()
            .any(|job| matches!(job.does, Does::Undo(undone) if undone == id))
    }
}

/// What a change was about, for an agent.
fn name_of(what: &What) -> &'static str {
    match what {
        What::Screen { kind, .. } => Step::Screen(wish(*kind, 0)).name(),
        What::Device { setting, .. } => {
            let value = Vec::new();
            Step::Device {
                setting: *setting,
                value,
            }
            .name()
        }
        What::Picture { .. } => "picture",
        What::Buttons(_) => "these buttons",
    }
}

impl Job {
    fn not_begun(&self) -> bool {
        self.going.is_none() && self.results.is_empty() && !self.buttons
    }

    /// The agent that asked is gone or gave up, or may not change anything any
    /// more.
    fn stopped(&self, agents: &crate::agents::Agents) -> bool {
        self.agent
            .as_ref()
            .is_some_and(|(agent, reply)| reply.is_closed() || !agents.may_change(*agent))
    }

    /// Nothing of it was done. It is over.
    fn refuse(&mut self, why: &str) -> bool {
        self.steps.clear();
        self.refused = Some(why.into());
        true
    }

    /// What is on its way may still happen. The rest ends as `outcome`.
    fn end(&mut self, outcome: Outcome) {
        if let Some(going) = self.going.take() {
            self.results.push((going.step, Outcome::StillChanging));
        }
        let left = self.steps.drain(..);
        self.results.extend(left.map(|step| (step, outcome)));
    }
}
