//! Answers what an AI agent asks ([`crate::agents`]): how the screen is, and
//! changes, carried out as the iPad's own wishes are (`screen_asks`).
//!
//! A setting can be saved and not show: the second screen failed, say. What an
//! agent hears and what the list has is what is saved.

use std::collections::VecDeque;
use std::time::Instant;

use eternal_wire::v2::control::{
    ScreenState, Wish, FEATURE_SCREEN_CONTROLS, FIT_FILL, FIT_WHOLE_PICTURE, MODE_MIRROR,
    MODE_SECOND_SCREEN, MODE_TABLET, SCREEN_FIT, SCREEN_MODE, SCREEN_SIDE, SCREEN_TEXT,
    SCREEN_TURN, TURN_SIDEWAYS, TURN_UPRIGHT,
};
use serde_json::{json, Value};
use tokio::sync::oneshot;
use tracing::info;

use super::{screen_asks, AnalyzerApp, ClientSnapshot, ScreenMode, StatsSnapshot, StreamState};
use crate::agents::tools::{self, Ask, Outcome};
use crate::agents::{can_undo, Agent, Answer, Made, ANSWERED_WITHIN};
use crate::picture::Picture;
use crate::transport::session::ClientInfo;
use crate::vdd_settings::Orientation;

const NO_DEVICE: &str =
    "No iPad or iPhone is connected. The person has to open EternalMonitor on it first.";
const BUSY: &str =
    "EternalMonitor was busy with an earlier change, so nothing of this was done. Ask again.";
const STOPPED: &str = "The person no longer lets this agent change anything. Nothing was done.";
const NOTHING_TO_UNDO: &str = "There is no change of this agent that can be undone now.";

/// Requests that change something, one at a time.
#[derive(Default)]
pub(super) struct AgentAsks {
    waiting: VecDeque<Job>,
    /// Changes an agent was refused to undo, because the person chose
    /// something else: the next time it gets the one before.
    refused: Vec<u64>,
}

struct Job {
    /// Who hears of it. `None`: the person in this window asked.
    agent: Option<(Agent, oneshot::Sender<Answer>)>,
    device: u64,
    does: Does,
    /// A person's click waits for its turn as long as it takes.
    since: Option<Instant>,
    wishes: VecDeque<Wish>,
    going: Option<Going>,
    results: Vec<(Wish, Outcome)>,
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
    wish: Wish,
    /// It is new: the setting was another before.
    new: bool,
    /// Its number in the list.
    listed: Option<u64>,
}

/// What the page has beside a change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Undo {
    Offered,
    /// It is being undone, or waits for its turn.
    Waits,
    Undone,
    Overruled,
    NotNow,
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
            let does = match call.ask {
                Ask::Status => {
                    let _ = call.reply.send(Ok(self.agent_status(client)));
                    continue;
                }
                Ask::Health => {
                    let _ = call.reply.send(self.agent_health(client));
                    continue;
                }
                Ask::Change(_) => Does::Change,
                Ask::Undo => Does::UndoLast,
            };
            let Some(info) = &client.info else {
                let _ = call.reply.send(Err(NO_DEVICE.into()));
                continue;
            };
            let wishes = match call.ask {
                Ask::Change(wishes) => wishes.into(),
                _ => VecDeque::new(),
            };
            self.agents.waiting.push_back(Job {
                agent: Some((call.agent, call.reply)),
                device: info.device_id,
                does,
                since: Some(call.asked),
                wishes,
                going: None,
                results: Vec::new(),
            });
        }
        while let Some(mut job) = self.agents.waiting.pop_front() {
            if job.not_begun() {
                self.settle_agents_changes(client);
            }
            if !self.agent_goes_on(&mut job, client) {
                self.agents.waiting.push_front(job);
                return;
            }
            self.finish(job, client);
        }
        self.settle_agents_changes(client);
    }

    /// The window is about to close for an update.
    pub(super) fn agents_hear_of_the_update(&mut self) {
        self.control.shared.agents.closes_for_update();
        for job in self.agents.waiting.drain(..) {
            if let Some((_, reply)) = job.agent {
                let _ = reply.send(Err(crate::agents::UPDATING.into()));
            }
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
            device: made.device,
            does: Does::Undo(id),
            since: None,
            wishes: VecDeque::new(),
            going: None,
            results: Vec::new(),
        });
    }

    /// What can be done about each of `changes`, and whether it is saved but
    /// not showing.
    pub(super) fn agents_undos(
        &mut self,
        changes: &[Made],
        client: &ClientSnapshot,
    ) -> Vec<(Undo, bool)> {
        let now = client.info.as_ref().map(|info| {
            let state = self.agent_sees(info);
            (info.device_id, state)
        });
        let shown = |made: &Made| {
            let state = now.as_ref().filter(|(device, _)| *device == made.device);
            state.map(|(_, state)| state)
        };
        let undo = |made: &Made| match shown(made) {
            _ if made.undone => Undo::Undone,
            _ if self.agents.undoes(made.id) => Undo::Waits,
            _ if made.overruled => Undo::Overruled,
            Some(state) if undo_is_possible(changes, made, state) => Undo::Offered,
            _ => Undo::NotNow,
        };
        let standing = self.control.shared.agents.standing_ids();
        let hidden = |made: &Made| {
            standing.contains(&made.id)
                && shown(made).is_some_and(|state| tools::value_of(state, made.kind) != made.after)
        };
        changes
            .iter()
            .map(|made| (undo(made), hidden(made)))
            .collect()
    }

    /// The person's later choice, here or on the device, takes the changes it
    /// replaced from the list of what can be undone.
    fn settle_agents_changes(&mut self, client: &ClientSnapshot) {
        let Some(info) = &client.info else { return };
        let agents = self.control.shared.agents.clone();
        for (kind, after) in agents.standing(info.device_id) {
            if self.set_for(kind, info).is_some_and(|set| set != after) {
                agents.overrule(info.device_id, kind);
            }
        }
    }

    /// Chooses what to do about `job`'s undo. The error is for the agent.
    fn begin_undo(&mut self, job: &mut Job, state: &ScreenState) -> Result<(), String> {
        let agents = self.control.shared.agents.clone();
        let changes = agents.changes();
        let here = |made: &&Made| made.device == job.device;
        let made = match (&job.does, &job.agent) {
            (Does::Undo(id), _) => changes
                .iter()
                .filter(here)
                .find(|made| made.id == *id && undo_is_possible(&changes, made, state)),
            (Does::UndoLast, Some((agent, _))) => {
                let mut own = changes.iter().filter(here).filter(|made| {
                    made.agent == *agent && !made.undone && !self.agents.refused.contains(&made.id)
                });
                let found =
                    own.find(|made| made.overruled || undo_is_possible(&changes, made, state));
                if let Some(made) = found.filter(|made| made.overruled) {
                    self.agents.refused.push(made.id);
                    return Err(format!(
                        "Somebody has chosen something else for {} since this agent changed it, so that stays. Nothing was undone. Call undo_change again for the change before.",
                        tools::name(made.kind)
                    ));
                }
                found
            }
            _ => return Ok(()),
        };
        let made = made.ok_or(NOTHING_TO_UNDO)?;
        job.does = Does::Undo(made.id);
        job.wishes = [wish(made.kind, made.before)].into();
        Ok(())
    }

    /// True once `job` is over.
    fn agent_goes_on(&mut self, job: &mut Job, client: &ClientSnapshot) -> bool {
        let since = *job.since.get_or_insert_with(Instant::now);
        let late = since.elapsed() >= ANSWERED_WITHIN;
        if job.not_begun() {
            if job.stopped(&self.control.shared.agents) {
                return job.refuse(STOPPED);
            }
            if late {
                return job.refuse(if client.info.is_some() {
                    BUSY
                } else {
                    NO_DEVICE
                });
            }
        }
        // A change of mode restarts the stream, and the device can be away
        // for a moment.
        let info = client.info.as_ref();
        let Some(info) = info.filter(|info| info.device_id == job.device) else {
            if late {
                job.end(Outcome::NotBegun);
            }
            return late;
        };
        if job.not_begun() {
            let state = self.agent_sees(info);
            // Only after a restart is it known what is possible.
            if state.busy & 1 << SCREEN_MODE != 0 {
                return false;
            }
            if let Err(why) = self.begin_undo(job, &state) {
                return job.refuse(&why);
            }
        }
        loop {
            let state = self.agent_sees(info);
            if let Some(Going { wish, new, listed }) = job.going {
                let busy = state.busy & 1 << wish.kind != 0;
                if busy && !late {
                    return false;
                }
                let shown = tools::value_of(&state, wish.kind);
                let set = self.set_for(wish.kind, info).unwrap_or(shown);
                let outcome = match () {
                    _ if busy => Outcome::StillChanging,
                    _ if shown == wish.value => Outcome::Done,
                    _ if set == wish.value => Outcome::SetNotShowing,
                    _ => Outcome::DidNotHappen,
                };
                info!(
                    kind = wish.kind,
                    value = wish.value,
                    ?outcome,
                    "An AI agent's change"
                );
                // One tried again without success has changed nothing.
                let nothing =
                    outcome == Outcome::DidNotHappen || outcome == Outcome::SetNotShowing && !new;
                if let Some(id) = listed.filter(|_| nothing) {
                    self.control.shared.agents.forget(id);
                }
                job.results.push((wish, outcome));
                job.going = None;
            }
            // Nobody waits for the rest any more, or may ask for it.
            if job.stopped(&self.control.shared.agents) {
                job.end(Outcome::Stopped);
            }
            if late {
                job.end(Outcome::NotBegun);
            }
            let Some(wish) = job.wishes.front().copied() else {
                return true;
            };
            // What is on its way decides what is possible next.
            if state.busy & (1 << SCREEN_MODE | 1 << wish.kind) != 0 {
                return false;
            }
            job.wishes.pop_front();
            let shown = tools::value_of(&state, wish.kind);
            let set = self.set_for(wish.kind, info).unwrap_or(shown);
            if shown == wish.value && set == wish.value {
                job.results.push((wish, Outcome::WasSo));
            } else if !tools::possible(&state, wish) {
                job.results.push((wish, Outcome::NotPossibleNow));
            } else {
                self.carry_out(wish, info);
                let new = set != wish.value;
                let before = if new && set != 0 { set } else { shown };
                // Listed at once, so that it is even if the device or the app
                // is gone before the end.
                let agent = job
                    .agent
                    .as_ref()
                    .filter(|_| matches!(job.does, Does::Change));
                let listed = agent.map(|(agent, _)| {
                    let agents = &self.control.shared.agents;
                    agents.note(*agent, info.device_id, wish.kind, before, wish.value)
                });
                job.going = Some(Going { wish, new, listed });
            }
        }
    }

    fn finish(&mut self, job: Job, client: &ClientSnapshot) {
        if let (Does::Undo(id), Some((wish, outcome))) = (&job.does, job.results.first()) {
            let set = client.info.as_ref().and_then(|info| {
                let here = info.device_id == job.device;
                here.then(|| self.set_for(wish.kind, info)).flatten()
            });
            let back = match set {
                Some(set) => set == wish.value,
                None => *outcome == Outcome::StillChanging,
            };
            if back {
                self.control.shared.agents.undone(*id);
            }
        }
        let Some((_, reply)) = job.agent else { return };
        let results: Vec<Value> = job
            .results
            .iter()
            .map(|(wish, outcome)| tools::result(*wish, *outcome))
            .collect();
        let status = self.agent_status(client);
        let _ = reply.send(Ok(json!({"results": results, "status": status})));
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
                let sizes = menu.text_sizes()?;
                let at = sizes.iter().position(|size| *size == menu.saved);
                at.map_or(0, |at| at as u8 + 1)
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
            "picture": match self.picture() {
                Some(Picture::Automatic) => "automatic",
                Some(Picture::Sharper) => "sharper",
                Some(Picture::Smoother) => "smoother",
                None => "own_numbers",
            },
            "device": Value::Null,
        });
        if let Some(info) = &client.info {
            let state = self.agent_sees(info);
            status["device"] = json!({
                "name_chosen_by_a_person": tools::plain_name(&info.device_name),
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

/// Whether taking back `made` would do something now.
fn undo_is_possible(changes: &[Made], made: &Made, state: &ScreenState) -> bool {
    can_undo(changes, made.id) && tools::possible(state, wish(made.kind, made.before))
}

impl AgentAsks {
    fn undoes(&self, id: u64) -> bool {
        self.waiting
            .iter()
            .any(|job| matches!(job.does, Does::Undo(undone) if undone == id))
    }
}

impl Job {
    fn not_begun(&self) -> bool {
        self.going.is_none() && self.results.is_empty()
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
        self.wishes.clear();
        if let Some((_, reply)) = self.agent.take() {
            let _ = reply.send(Err(why.into()));
        }
        true
    }

    /// What is on its way may still happen. The rest ends as `outcome`.
    fn end(&mut self, outcome: Outcome) {
        if let Some(going) = self.going.take() {
            self.results.push((going.wish, Outcome::StillChanging));
        }
        let left = self.wishes.drain(..);
        self.results.extend(left.map(|wish| (wish, outcome)));
    }
}
