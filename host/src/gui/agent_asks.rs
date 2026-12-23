//! Answers what an AI agent asks ([`crate::agents`]): how the screen is, and
//! changes, carried out as the iPad's own wishes are (`screen_asks`).

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use eternal_wire::v2::control::{
    ScreenState, Wish, FEATURE_SCREEN_CONTROLS, SCREEN_FIT, SCREEN_MODE,
};
use serde_json::{json, Value};
use tokio::sync::oneshot;
use tracing::info;

use super::{AnalyzerApp, ClientSnapshot, StatsSnapshot, StreamState};
use crate::agents::tools::{self, Ask, Outcome};
use crate::agents::{can_undo, Agent, Answer};
use crate::picture::Picture;
use crate::transport::session::ClientInfo;

/// All of one request. Agents wait a minute at most, and hear what was done
/// so far.
const TAKES: Duration = Duration::from_secs(45);

const NO_DEVICE: &str =
    "No iPad or iPhone is connected. The person has to open EternalMonitor on it first.";

/// Requests that change something, one at a time.
#[derive(Default)]
pub(super) struct AgentAsks {
    waiting: VecDeque<Job>,
}

struct Job {
    who: Who,
    device: u64,
    wishes: VecDeque<Wish>,
    /// The change on its way, and how it was before.
    going: Option<(Wish, u8)>,
    results: Vec<(Wish, Outcome)>,
    since: Option<Instant>,
}

enum Who {
    Agent(Agent, oneshot::Sender<Answer>),
    /// An agent, or the person in this window, takes back a change.
    Undo(u64, Option<oneshot::Sender<Answer>>),
}

impl Job {
    fn new(who: Who, device: u64, wishes: Vec<Wish>) -> Self {
        Self {
            who,
            device,
            wishes: wishes.into(),
            going: None,
            results: Vec::new(),
            since: None,
        }
    }
}

impl AnalyzerApp {
    /// At every pass, also while the window is minimised or in the tray.
    pub(super) fn agent_asks(&mut self, client: &ClientSnapshot) {
        let agents = self.control.shared.agents.clone();
        for call in agents.calls() {
            match call.ask {
                Ask::Status => {
                    let _ = call.reply.send(Ok(self.agent_status(client)));
                }
                Ask::Health => {
                    let _ = call.reply.send(self.agent_health(client));
                }
                Ask::Change(wishes) => match &client.info {
                    Some(info) => self.agents.waiting.push_back(Job::new(
                        Who::Agent(call.agent, call.reply),
                        info.device_id,
                        wishes,
                    )),
                    None => {
                        let _ = call.reply.send(Err(NO_DEVICE.into()));
                    }
                },
                Ask::Undo => {
                    let changes = agents.changes();
                    let last = changes
                        .iter()
                        .find(|made| made.agent == call.agent && can_undo(&changes, made.id));
                    match last {
                        Some(made) => self.undo_agents_change(made.id, Some(call.reply)),
                        None => {
                            let none = "There is no change of this agent left to undo.";
                            let _ = call.reply.send(Err(none.into()));
                        }
                    }
                }
            }
        }
        while let Some(mut job) = self.agents.waiting.pop_front() {
            // The person has just taken the permission back: what hasn't begun
            // doesn't begin.
            if job.agent().is_some_and(|agent| !agents.may_change(agent)) {
                let left = job.wishes.drain(..);
                let left = left.map(|wish| (wish, Outcome::NotPossibleNow));
                job.results.extend(left);
            }
            if !self.agent_goes_on(&mut job, client) {
                self.agents.waiting.push_front(job);
                return;
            }
            self.finish(job, client);
        }
    }

    /// Takes back the change `id`, for the agent waiting for `reply` or for
    /// the person in this window.
    pub(super) fn undo_agents_change(&mut self, id: u64, reply: Option<oneshot::Sender<Answer>>) {
        let changes = self.control.shared.agents.changes();
        let Some(made) = changes.iter().find(|made| made.id == id) else {
            return;
        };
        let back = Wish {
            number: 0,
            kind: made.kind,
            value: made.before,
        };
        let job = Job::new(Who::Undo(id, reply), made.device, vec![back]);
        self.agents.waiting.push_back(job);
    }

    /// True once `job` is over.
    fn agent_goes_on(&mut self, job: &mut Job, client: &ClientSnapshot) -> bool {
        let since = *job.since.get_or_insert_with(Instant::now);
        let late = since.elapsed() >= TAKES;
        // A change of mode restarts the stream, and the device can be away
        // for a moment.
        let info = client.info.as_ref();
        let Some(info) = info.filter(|info| info.device_id == job.device) else {
            let started = job.going.is_some() || !job.results.is_empty();
            if started && !late {
                return false;
            }
            let left = if job.going.is_some() {
                Outcome::StillChanging
            } else {
                Outcome::NotPossibleNow
            };
            job.end(left);
            return true;
        };
        loop {
            let state = self.agent_sees(info);
            if let Some((wish, before)) = job.going {
                let busy = state.busy & 1 << wish.kind != 0;
                if busy && !late {
                    return false;
                }
                let now = tools::value_of(&state, wish.kind);
                let outcome = match () {
                    _ if busy => Outcome::StillChanging,
                    _ if now == wish.value => Outcome::Done,
                    _ => Outcome::DidNotHappen,
                };
                self.agent_changed(&job.who, info, wish, before, outcome);
                job.results.push((wish, outcome));
                job.going = None;
            }
            if late {
                job.end(Outcome::StillChanging);
                return true;
            }
            let Some(wish) = job.wishes.front().copied() else {
                return true;
            };
            // What is on its way decides what is possible next.
            if state.busy & (1 << SCREEN_MODE | 1 << wish.kind) != 0 {
                return false;
            }
            job.wishes.pop_front();
            let before = tools::value_of(&state, wish.kind);
            if before == wish.value {
                job.results.push((wish, Outcome::WasSo));
            } else if !tools::possible(&state, wish) {
                job.results.push((wish, Outcome::NotPossibleNow));
            } else {
                self.carry_out(wish, info);
                job.going = Some((wish, before));
            }
        }
    }

    fn agent_changed(
        &self,
        who: &Who,
        info: &ClientInfo,
        wish: Wish,
        before: u8,
        outcome: Outcome,
    ) {
        info!(
            kind = wish.kind,
            value = wish.value,
            ?outcome,
            "An AI agent's change"
        );
        // One that is late can still happen: it is listed too.
        if !matches!(outcome, Outcome::Done | Outcome::StillChanging) {
            return;
        }
        if let Who::Agent(agent, _) = who {
            let agents = &self.control.shared.agents;
            agents.note(*agent, info.device_id, wish.kind, before, wish.value);
        }
    }

    fn finish(&mut self, job: Job, client: &ClientSnapshot) {
        let agents = self.control.shared.agents.clone();
        let reply = match job.who {
            Who::Agent(_, reply) => Some(reply),
            Who::Undo(id, reply) => {
                let back = |(_, outcome): &(Wish, Outcome)| {
                    matches!(outcome, Outcome::Done | Outcome::WasSo)
                };
                if job.results.iter().all(back) {
                    agents.undone(id);
                }
                reply
            }
        };
        let Some(reply) = reply else { return };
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
        // As the home page's own button.
        if info.feature_caps & FEATURE_SCREEN_CONTROLS == 0 {
            state.can &= !(1 << SCREEN_FIT);
        }
        state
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
            status["screen"] = tools::screen(&state);
        }
        status
    }

    fn agent_health(&mut self, client: &ClientSnapshot) -> Answer {
        if client.info.is_none() {
            return Err(NO_DEVICE.into());
        }
        let snap = StatsSnapshot::take();
        // The window rates only while it is drawn.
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

impl Job {
    /// The agent that asked for it. `None` for the person in this window.
    fn agent(&self) -> Option<Agent> {
        match &self.who {
            Who::Agent(agent, _) => Some(*agent),
            Who::Undo(..) => None,
        }
    }

    /// What wasn't finished ends as `outcome`.
    fn end(&mut self, outcome: Outcome) {
        let going = self.going.take().map(|(wish, _)| wish);
        let left = going.into_iter().chain(self.wishes.drain(..));
        self.results.extend(left.map(|wish| (wish, outcome)));
    }
}
