//! The "Fix it" page: what goes wrong, the repair as it runs, and the report
//! when it didn't help. The repair itself is in `crate::fix`; here it is
//! shown, its questions are asked, and what it leaves to the window is done:
//! saving a setting that stays, and restarting on the other graphics card.
//!
//! Automation names: the title says how it stands, and changes in place.
//! "Stop" while it looks, "Done" once it works, "Send report", "See the
//! report" and "Don't send" when it doesn't.

use std::sync::mpsc::{Receiver, Sender};
use std::time::Instant;

use eframe::egui::{
    self, accesskit, pos2, vec2, CursorIcon, Frame, Margin, Rect, Response, RichText, ScrollArea,
    Sense, Stroke, Ui, WidgetInfo, WidgetType,
};
use tracing::{info, warn};

use super::home::{split, title};
use super::icons::{self, Icon};
use super::notices::INSTALLER_URL;
use super::theme::*;
use super::widgets::{self, Tone};
use super::{
    feedback_panel, open_windows_page, AnalyzerApp, ClientSnapshot, Page, ScreenMode,
    StatsSnapshot, ENCODER_AUTO_LABEL, ENCODER_CHOICES,
};
use crate::fix::report::{Goal, Report};
use crate::fix::stops::Stops;
use crate::fix::{
    Advice, Answer, Ask, Before, Button, Card, Kept, Line, Mark, Pc, Phase, Problem, Resume,
    ResumeStage, Sees, Session, Setting, Text, ThisPc, View,
};
use crate::gpu_preference::Change;
use crate::i18n::{tr, trf};
use crate::relaunch::Reason;
use crate::stats::PIPELINE_STATS;

/// This many stops in a minute are more than bad luck.
const FREEZES: usize = 3;
/// The mark in front of a title or a step.
const MARK: f32 = 20.0;
/// So many lines fit under a question in the window as it first opens.
const IN_SIGHT: usize = 4;

/// The page's side of a repair, kept while another page is open.
pub(super) struct FixIt {
    ctx: egui::Context,
    session: Option<Session>,
    /// The page asks what goes wrong.
    asking: bool,
    /// Where Back leads.
    from: Page,
    keep: Sender<Setting>,
    kept: Receiver<Setting>,
    /// What the app's next start has to know, as saved.
    resume: Option<Resume>,
    card: CardChange,
    /// The graphics card setting before a repair changed it, for Undo.
    before: Before,
    form: Form,
    /// The state, the newest line and the buttons drawn last.
    drawn: Drawn,
    stops: Stops,
    /// The repair has said that it works.
    done: bool,
    started: Instant,
    /// [`View::stays`] brought the page back.
    said_what_stays: bool,
}

/// How far the change to the other graphics card is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CardChange {
    None,
    /// The app restarts on the other card.
    Switching,
    /// It runs on the other card now, and that hasn't proven itself.
    Proving,
    /// The app ended before it knew. The card goes back.
    Unproven,
    /// The setting is back, and the app restarts once more.
    Back,
    /// Windows didn't take the setting back.
    Stuck,
}

/// The report the person may send.
#[derive(Default)]
struct Form {
    goal: Option<Goal>,
    names: bool,
    /// Its text by line, while it is open.
    text: Option<Vec<String>>,
    sent: bool,
}

#[derive(Default)]
struct Drawn {
    state: Option<State>,
    newest: (usize, bool),
    buttons: Vec<egui::Id>,
}

/// What the head of the page says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Looking,
    Asking,
    Works,
    NeedsYou,
    Failed,
    Sent,
    PuttingBack,
}

struct Head {
    state: State,
    title: String,
    body: String,
    /// The body only counts. Any other says what to do, or what happens.
    counts: bool,
    /// The main one first.
    buttons: Vec<(Press, Tone, &'static str)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Press {
    Leave,
    /// It is right now.
    Done,
    Answer(Answer),
    Card,
    Advice(Button),
    UndoCard,
    Goal(Goal),
    Names,
    See,
    Send,
}

impl FixIt {
    pub(super) fn new(ctx: &egui::Context, resume: Option<Resume>) -> Self {
        let (keep, kept) = std::sync::mpsc::channel();
        Self {
            ctx: ctx.clone(),
            session: None,
            asking: false,
            from: Page::Home,
            keep,
            kept,
            before: resume
                .as_ref()
                .map(|resume| resume.before.clone())
                .unwrap_or_default(),
            resume,
            card: CardChange::None,
            form: Form::default(),
            drawn: Drawn::default(),
            stops: Stops::default(),
            done: false,
            started: Instant::now(),
            said_what_stays: false,
        }
    }

    /// For settings.json.
    pub(super) fn resume(&self) -> Option<Resume> {
        self.resume.clone()
    }

    /// The iPad's picture stopped this often in the last minute, when that is
    /// often.
    pub(super) fn freezes(&mut self) -> Option<usize> {
        let stops = self.stops.last_minute(self.started.elapsed());
        (stops >= FREEZES).then_some(stops)
    }

    fn view(&self) -> Option<View> {
        self.session.as_ref().map(Session::view)
    }
}

/// Debug builds only: repairs run on this PC in memory instead of the real
/// one, until called with `None`.
#[cfg(debug_assertions)]
#[doc(hidden)]
pub fn set_fix_pc(pc: Option<crate::fix::stand_in::StandIn>) {
    *STAND_IN.lock() = pc;
}

#[cfg(debug_assertions)]
static STAND_IN: parking_lot::Mutex<Option<crate::fix::stand_in::StandIn>> =
    parking_lot::Mutex::new(None);

// ── Starting and leaving ────────────────────────────────────────────────────

impl AnalyzerApp {
    /// Opens "Fix it" and starts on `problem`. Without one the page asks
    /// what is going wrong. Back leads to the page it was called from.
    pub(super) fn fix_a_problem(&mut self, problem: Option<Problem>) {
        self.open_fix(problem, false);
    }

    /// [`Self::fix_a_problem`] from a card that already said that Windows
    /// asks for permission, or that the Microsoft Store opens.
    pub(super) fn fix_as_announced(&mut self, problem: Problem) {
        self.open_fix(Some(problem), true);
    }

    fn open_fix(&mut self, problem: Option<Problem>, agreed: bool) {
        if self.page != Page::Fix {
            self.fix.from = self.page;
            self.page = Page::Fix;
        }
        if self.fix.card != CardChange::None {
            // The app is about to restart.
            return;
        }
        // Before a repair starts over, which stops the picture itself.
        let froze = self.fix.stops.last_minute(self.fix.started.elapsed()) > 0;
        self.fix.form = Form::default();
        self.fix.said_what_stays = false;
        self.fix.asking = problem.is_none();
        self.fix.drawn = Drawn {
            // Whoever pressed a button with the keyboard goes on from it.
            buttons: self
                .fix
                .ctx
                .memory(|memory| memory.focused())
                .into_iter()
                .collect(),
            ..Drawn::default()
        };
        if let Some(problem) = problem {
            let pc = self.fix_pc();
            let ctx = self.fix.ctx.clone();
            let before = self.fix.session.take();
            self.fix.session = Some(Session::start(
                problem,
                agreed,
                froze,
                pc,
                before,
                move || ctx.request_repaint(),
            ));
        }
    }

    fn fix_pc(&self) -> Box<dyn Pc> {
        #[cfg(debug_assertions)]
        if let Some(pc) = STAND_IN.lock().as_ref() {
            pc.0.lock().keep = Some(self.fix.keep.clone());
            return pc.boxed();
        }
        Box::new(ThisPc::new(
            self.control.clone(),
            self.fix.keep.clone(),
            || {
                crate::startup::port::held()
                    .as_ref()
                    .and_then(super::port_notice::port_notice)
            },
        ))
    }

    /// Back, Stop or Done: the page closes, and what is only being tried is
    /// put back.
    pub(super) fn leave_fix(&mut self) {
        if self.page == Page::Fix {
            self.page = self.fix.from;
        }
        if let Some(session) = &mut self.fix.session {
            session.stop();
        }
        if !self.fix.done {
            // The repair itself stopped the picture.
            self.fix.stops = Stops::default();
        }
        if self.card_ran() {
            self.keep_card();
        } else if self.fix.card == CardChange::Proving {
            self.put_card_back(None, false);
        } else if self.fix.card == CardChange::Stuck {
            self.fix.card = CardChange::None;
        }
    }

    /// The picture was seen on the other graphics card, and nobody has said
    /// anything about it yet.
    fn card_ran(&self) -> bool {
        self.fix.card == CardChange::Proving
            && self
                .fix
                .view()
                .is_some_and(|view| view.ran && matches!(view.phase, Phase::Done { .. }))
    }

    /// The other graphics card stays: no start puts it back any more.
    fn keep_card(&mut self) {
        self.fix.card = CardChange::None;
        self.save_resume(None);
    }

    /// The window closes, and the page with it.
    pub(super) fn fix_exits(&mut self) {
        if self.card_ran() {
            self.keep_card();
        }
    }

    /// The app starts in the middle of a repair: it changed the graphics card
    /// EternalMonitor uses.
    pub(super) fn resume_fix(&mut self) {
        let Some(resume) = self.fix.resume.clone() else {
            return;
        };
        self.page = Page::Fix;
        match resume.stage {
            // Noted before anything else ran on the card.
            ResumeStage::Proving if crate::fix::tries_the_card() => {
                self.fix.card = CardChange::Proving;
                self.go_on(resume);
            }
            ResumeStage::Prove => {
                // Saved before anything else runs on it: an app that ends now
                // goes back to its own card at the next start.
                self.save_resume(Some(Resume {
                    stage: ResumeStage::Proving,
                    ..resume.clone()
                }));
                self.fix.card = CardChange::Proving;
                self.go_on(resume);
            }
            ResumeStage::Proving if resume.before.is_ours() => {
                warn!("EternalMonitor ended while it tried the other graphics card");
                self.fix.card = CardChange::Unproven;
            }
            // The card is back, though that couldn't be noted.
            ResumeStage::Proving => {
                self.save_resume(None);
                self.go_on(Resume {
                    stage: ResumeStage::Back,
                    ..resume
                });
            }
            ResumeStage::Back => {
                self.save_resume(None);
                self.go_on(resume);
            }
        }
    }

    fn go_on(&mut self, resume: Resume) {
        let pc = self.fix_pc();
        let ctx = self.fix.ctx.clone();
        self.fix.session = Some(Session::resume(resume, pc, move || ctx.request_repaint()));
    }

    fn save_resume(&mut self, resume: Option<Resume>) {
        if self.fix.resume != resume {
            self.fix.resume = resume;
            self.persist_settings();
        }
    }
}

// ── Behind the page ─────────────────────────────────────────────────────────

impl AnalyzerApp {
    /// What goes on whether or not the page is open.
    pub(super) fn fix_logic(&mut self) {
        while let Ok(setting) = self.fix.kept.try_recv() {
            self.keep_repair(setting);
        }

        let motion = crate::fix::motion(&self.control.shared);
        self.fix.stops.note(self.fix.started.elapsed(), motion);

        let view = self.fix.view();
        if view.as_ref().is_some_and(|view| view.stays) && !self.fix.said_what_stays {
            // Stop led away, and something is different all the same.
            self.fix.said_what_stays = true;
            self.fix.asking = false;
            if self.page != Page::Fix {
                self.fix.from = self.page;
                self.page = Page::Fix;
            }
        }
        let phase = view.as_ref().map(|view| &view.phase);
        let done = matches!(phase, Some(Phase::Done { .. }));
        if done && !self.fix.done {
            // What stopped it is repaired. From now on it counts again.
            self.fix.stops = Stops::default();
        }
        self.fix.done = done;
        match (self.fix.card, view) {
            (CardChange::Switching, view) if self.restart.failed().is_some() => {
                // This copy stays, on the card it has.
                self.restart.forget_failure();
                self.restore_card();
                self.end_card_change(view.is_some());
            }
            (CardChange::Unproven, _) => {
                if let Some(resume) = self.fix.resume.clone() {
                    self.put_card_back(Some(resume), false);
                }
            }
            // It works, and the person said what else is wrong.
            (CardChange::Proving, Some(view)) if matches!(view.phase, Phase::You(_)) => {
                self.keep_card();
            }
            (CardChange::Proving | CardChange::None, Some(view))
                if view.phase == Phase::PutCardBack =>
            {
                let report = Resume {
                    problem: view.problem,
                    lines: view.lines,
                    card: String::new(),
                    froze: view.froze,
                    before: self.fix.before.clone(),
                    stage: ResumeStage::Back,
                };
                self.put_card_back(Some(report), false);
            }
            _ => {}
        }
    }

    /// A setting that helped stays, as if the person had chosen it.
    fn keep_repair(&mut self, setting: Setting) {
        match setting {
            Setting::Fps(fps) => self.settings_fps_target = fps,
            Setting::Bitrate(bps) => self.settings_bitrate_mbps = bps as f32 / 1_000_000.0,
            Setting::Encoder(name) => {
                self.settings_encoder_choice = ENCODER_CHOICES
                    .iter()
                    .find(|(_, ffmpeg)| Some(*ffmpeg) == name.as_deref())
                    .map_or(ENCODER_AUTO_LABEL, |(label, _)| label)
                    .to_string();
            }
            Setting::Hevc(on) => self.settings_hevc_enabled = on,
            // Nothing of these is in the settings file.
            Setting::Streaming(_) | Setting::Size(_) | Setting::Firewall { .. } => return,
        }
        // Sharper and Smoother stand for their own numbers only.
        self.share_picture();
        self.persist_settings();
    }

    /// The person agreed: EternalMonitor restarts on `card`, and the next
    /// start goes on with the repair.
    fn switch_card(&mut self, card: &Card, view: &View) {
        if !self.restart_allowed() {
            return;
        }
        if let Some(session) = &self.fix.session {
            session.answer(Answer::Yes);
        }
        let value = crate::gpu_preference::read_value().ok().flatten();
        self.fix.before = Before {
            wrote: Change::Set(card.preference).apply(value.as_deref()),
            switch: self.control.shared.gpu_switch.lock().clone(),
            value,
        };
        self.fix.resume = Some(Resume {
            problem: view.problem,
            lines: view.lines.clone(),
            card: card.name.clone(),
            froze: view.froze,
            before: self.fix.before.clone(),
            stage: ResumeStage::Prove,
        });
        self.persist_settings();
        self.fix.card = CardChange::Switching;
        self.switch_graphics_card(card.preference, &card.name);
        if !self.restart.busy() {
            self.end_card_change(true);
        }
    }

    /// The card stays as it was, and the repair goes on without it.
    fn end_card_change(&mut self, answer: bool) {
        self.fix.card = CardChange::None;
        self.save_resume(None);
        if let Some(session) = self.fix.session.as_ref().filter(|_| answer) {
            session.answer(Answer::No);
        }
    }

    /// EternalMonitor's graphics card setting as it was before the repair.
    fn restore_card(&mut self) -> bool {
        let Before { value, switch, .. } = self.fix.before.clone();
        self.save_gpu(|store, record, persist| {
            crate::gpu_preference::save_change(
                store,
                record,
                &Change::Restore(value),
                switch,
                persist,
            )
        })
    }

    /// The other card didn't help, or the person stopped: the setting goes
    /// back, and EternalMonitor restarts on the card it had. `report` is what
    /// the next start shows. `asked`: the person clicked Undo. By itself it
    /// only restarts with a note that was written, so no start does it again.
    fn put_card_back(&mut self, report: Option<Resume>, asked: bool) {
        if self.restart.blocked().is_some() {
            // An update hands over. If this copy stays, this comes next.
            return;
        }
        let ours = self.fix.before.is_ours();
        let value = crate::gpu_preference::read_value().ok().flatten();
        if !ours && !(asked && value == self.fix.before.value) {
            // The person picked a card since, and that stays.
            self.fix.card = CardChange::None;
            return self.without_restart(report);
        }
        info!("Fix it puts the graphics card back");
        self.fix.card = CardChange::Back;
        self.fix.resume = report.clone().map(|resume| Resume {
            stage: ResumeStage::Back,
            ..resume
        });
        let noted = self.settings_file().save().is_ok();
        if (!ours || self.restore_card()) && (noted || asked) {
            return self.restart_now(Reason::GraphicsCard);
        }
        // The person can still undo it by hand.
        self.fix.card = CardChange::Stuck;
        self.without_restart(report);
    }

    /// The report shows now instead of after a restart.
    fn without_restart(&mut self, report: Option<Resume>) {
        self.save_resume(None);
        if let Some(resume) = report {
            self.go_on(Resume {
                stage: ResumeStage::Back,
                ..resume
            });
        }
    }
}

// ── The page ────────────────────────────────────────────────────────────────

impl AnalyzerApp {
    pub(super) fn fix_page(&mut self, ui: &mut Ui, snap: &StatsSnapshot, client: &ClientSnapshot) {
        if self.fix.asking {
            return self.what_goes_wrong(ui);
        }
        // Whether it ended is read first: its last words are in the view.
        let ended = self.fix.session.as_ref().is_none_or(Session::ended);
        let view = self.fix.view();
        let putting_back = matches!(self.fix.card, CardChange::Back | CardChange::Unproven);
        if ended && !putting_back {
            let said_no = view
                .as_ref()
                .is_none_or(|view| matches!(view.phase, Phase::Checking | Phase::Ask(_)));
            if said_no {
                return self.leave_fix();
            }
        }
        let head = match &view {
            Some(view) if !putting_back => self.head(view),
            _ => self.putting_back(),
        };

        let changed = self.fix.drawn.state != Some(head.state);
        if changed {
            let top = ui.cursor().min;
            scroll_to(ui, Rect::from_two_pos(top, top - vec2(0.0, 40.0)));
        }
        self.small_desk(ui, snap, client);
        ui.add_space(8.0);
        let mut press = None;
        let mut buttons = Vec::new();
        self.draw_head(ui, &head, &mut buttons, &mut press);
        ui.add_space(4.0);
        if let Some(view) = &view {
            match head.state {
                State::Failed => self.report_card(ui, &mut press),
                State::Sent => sent_card(ui),
                _ if view.phase == Phase::Ask(Ask::Sees) => {
                    let choices = Sees::ALL.map(|sees| (sees, tr(sees.label())));
                    let sees = self.choices(ui, choices, &mut buttons);
                    press = sees.map(|sees| Press::Answer(Answer::Sees(sees)));
                }
                _ => {
                    // A change of the state shows the page from its top.
                    let new = !changed && newest(view) != self.fix.drawn.newest;
                    list(ui, view, new);
                }
            }
            self.foot_of(ui, view, head.state, &mut buttons, &mut press);
            if matches!(head.state, State::Works | State::Failed) {
                self.gpu_error_line(ui);
            }
        }

        // Whoever uses the keyboard goes on at the main button, unless they
        // are somewhere else, as on Back.
        if changed {
            let focused = ui.memory(|memory| memory.focused());
            if focused.is_some_and(|id| self.fix.drawn.buttons.contains(&id)) {
                if let Some(main) = buttons.first() {
                    ui.memory_mut(|memory| memory.request_focus(*main));
                }
            }
        }
        self.fix.drawn = Drawn {
            state: Some(head.state),
            newest: view.as_ref().map(newest).unwrap_or_default(),
            buttons,
        };
        if let (Some(press), Some(view)) = (press, view) {
            self.pressed(ui, press, &view, client);
        }
    }

    fn what_goes_wrong(&mut self, ui: &mut Ui) {
        ui.add_space(6.0);
        widgets::wrapped(ui, tr("What's going wrong?"), title);
        ui.add_space(-6.0);
        widgets::wrapped(
            ui,
            tr("Pick the closest one. We'll check it and fix what we can."),
            muted,
        );
        ui.add_space(6.0);
        let problems = [
            (Problem::Reach, tr("My iPad can't find this PC")),
            (Problem::Cable, tr("The cable doesn't work")),
            (
                Problem::SecondScreen,
                tr("The second screen doesn't appear"),
            ),
            (
                Problem::Picture,
                tr("The picture freezes, lags or looks wrong"),
            ),
            (Problem::Unsure, tr("Something else")),
        ];
        let chosen = self.choices(ui, problems, &mut Vec::new());
        if chosen.is_some() {
            self.fix_a_problem(chosen);
        }
    }

    /// One line for each choice, and a person for whoever finds none.
    fn choices<T: Copy>(
        &mut self,
        ui: &mut Ui,
        choices: impl IntoIterator<Item = (T, &'static str)>,
        ids: &mut Vec<egui::Id>,
    ) -> Option<T> {
        let mut chosen = None;
        widgets::list_card()
            .inner_margin(Margin::symmetric(0, 0))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for (at, (what, label)) in choices.into_iter().enumerate() {
                    if at > 0 {
                        widgets::divider(ui);
                    }
                    let line = choice(ui, label);
                    ids.push(line.id);
                    if line.clicked() {
                        chosen = Some(what);
                    }
                }
            });
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let ask = tr("Rather talk to a person?");
            let response = ui.label(muted(ask));
            widgets::automation_id(&response, ask);
            if widgets::quiet_link(ui, crate::feedback::EMAIL).clicked() {
                self.open_feedback();
            }
        });
        chosen
    }

    fn head(&self, view: &View) -> Head {
        let head = |state, title: String, body: String, buttons| Head {
            state,
            title,
            body,
            counts: false,
            buttons,
        };
        let no = |to| (Press::Answer(Answer::No), Tone::Ghost, to);
        match &view.phase {
            Phase::Checking => {
                let at = view.lines.len();
                let counts = !view.finishing && self.fix.card != CardChange::Proving;
                let number = at.max(1).to_string();
                let total = (at + view.ahead.len()).max(1).to_string();
                let numbers = [("number", &*number), ("total", &*total)];
                let body = if view.finishing {
                    tr("Click Yes when Windows asks.").to_string()
                } else if self.fix.card == CardChange::Proving {
                    tr("Stop puts your graphics card back, and EternalMonitor restarts.")
                        .to_string()
                } else if view.changing {
                    trf("Step {number} of {total}.", &numbers)
                } else {
                    trf("Check {number} of {total}. You can keep working.", &numbers)
                };
                let undoes = view.lines.last().is_some_and(|line| line.result.is_some());
                let title = if view.finishing && undoes {
                    tr("Putting it back")
                } else if view.changing {
                    tr("Trying to fix it")
                } else {
                    tr("Looking for the problem")
                };
                // Nothing interrupts Windows.
                let buttons = if view.finishing {
                    Vec::new()
                } else {
                    vec![(Press::Leave, Tone::Secondary, tr("Stop"))]
                };
                Head {
                    counts,
                    ..head(State::Looking, title.into(), body, buttons)
                }
            }
            // Answered with Yes, and the restart is on its way.
            Phase::Ask(Ask::Card(_)) if self.fix.card == CardChange::Switching => head(
                State::Looking,
                tr("Trying the other graphics card").into(),
                tr("EternalMonitor opens again in a moment.").into(),
                Vec::new(),
            ),
            Phase::Ask(Ask::Permission) => head(
                State::Asking,
                tr("Windows will ask for your permission").into(),
                tr("Click Yes in the window that comes up. This goes on by itself.").into(),
                vec![
                    (Press::Answer(Answer::Yes), Tone::Primary, tr("Continue")),
                    no(tr("Not now")),
                ],
            ),
            Phase::Ask(Ask::Store) => head(
                State::Asking,
                tr("Your cable needs one free app").into(),
                tr("Windows reaches an iPad by cable through Apple Devices, from Apple.").into(),
                vec![
                    (
                        Press::Answer(Answer::Yes),
                        Tone::Primary,
                        tr("Get Apple Devices"),
                    ),
                    no(tr("Not now")),
                ],
            ),
            Phase::Ask(Ask::Connection(advice)) => {
                head(
                    State::NeedsYou,
                    advice.title.shown(),
                    advice.body.shown(),
                    vec![
                        (
                            Press::Advice(Button::Again),
                            Tone::Primary,
                            tr("Check again"),
                        ),
                        (
                            Press::Answer(Answer::Yes),
                            Tone::Ghost,
                            tr("Try to fix it anyway"),
                        ),
                    ],
                )
            }
            Phase::Ask(Ask::Card(card)) => head(
                State::Asking,
                tr("Try the other graphics card?").into(),
                trf(
                    "EternalMonitor restarts on the {card}. It goes back if that doesn't help.",
                    &[("card", &card.name)],
                ),
                vec![
                    (Press::Card, Tone::Primary, tr("Restart and try it")),
                    no(tr("Not now")),
                ],
            ),
            Phase::Ask(Ask::Sees) => head(
                State::Asking,
                tr("What do you see on your iPad?").into(),
                tr("Pick the closest one. We'll check it and fix what we can.").into(),
                Vec::new(),
            ),
            Phase::Done { title, body } => head(
                if view.stays && view.kept.is_some() {
                    State::NeedsYou
                } else {
                    State::Works
                },
                title.shown(),
                body.shown(),
                vec![(Press::Done, Tone::Primary, tr("Done"))],
            ),
            Phase::You(advice) => head(
                State::NeedsYou,
                advice.title.shown(),
                advice.body.shown(),
                advice_buttons(advice),
            ),
            Phase::Failed { .. } if self.fix.form.sent => head(
                State::Sent,
                tr("Your report is ready to send").into(),
                tr("Press Send in your email app. Thank you!").into(),
                vec![(Press::Leave, Tone::Primary, tr("Done"))],
            ),
            Phase::Failed {
                found_nothing: true,
            } => head(
                State::Failed,
                tr("Nothing is wrong on this PC").into(),
                tr("Make sure your iPad uses the same Wi-Fi. Still stuck? Send this to us and a person will look.").into(),
                Vec::new(),
            ),
            Phase::Failed { .. } => head(
                State::Failed,
                tr("We couldn't fix this one").into(),
                // Something that stays is named under the report.
                if view.kept.is_some() || self.fix.card == CardChange::Stuck {
                    tr("Send it to us and a person will look.").into()
                } else {
                    tr("Everything is back how it was. Send it to us and a person will look.")
                        .into()
                },
                Vec::new(),
            ),
            Phase::PutCardBack => self.putting_back(),
        }
    }

    fn putting_back(&self) -> Head {
        Head {
            state: State::PuttingBack,
            title: tr("Putting your graphics card back").into(),
            body: tr("EternalMonitor restarts once more.").into(),
            counts: false,
            buttons: Vec::new(),
        }
    }

    fn draw_head(
        &mut self,
        ui: &mut Ui,
        head: &Head,
        ids: &mut Vec<egui::Id>,
        press: &mut Option<Press>,
    ) {
        let width = head
            .buttons
            .iter()
            .map(|(_, _, label)| widgets::button_width(ui, None, label) + 7.0)
            .sum();
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 12.0;
            match head.state {
                State::Looking => widgets::spinner(ui, MARK),
                State::PuttingBack if self.restart.failed().is_none() => widgets::spinner(ui, MARK),
                state => {
                    let (icon, color) = match state {
                        State::Works | State::Sent => (Icon::Check, ACCENT),
                        // What it asks is answered below, not allowed.
                        State::Asking if head.buttons.is_empty() => (Icon::Help, TEXT_MUTED),
                        State::Asking => (Icon::Lock, TEXT_MUTED),
                        _ => (Icon::Warning, WARNING),
                    };
                    let (rect, _) = ui.allocate_exact_size(vec2(MARK, MARK), Sense::hover());
                    let shown = widgets::appear(ui, ui.id().with(("mark", state as u8)), 0.24);
                    icons::paint(ui.painter(), rect, icon, color.gamma_multiply(shown));
                }
            }
            split(
                ui,
                width,
                |ui| {
                    ui.push_id("fix-title", |ui| {
                        let said = widgets::wrapped(ui, &head.title, title);
                        read_out(ui, &said);
                    });
                    let said = widgets::wrapped(ui, &head.body, muted);
                    if !head.counts {
                        read_out(ui, &said);
                    }
                },
                |ui| {
                    for (what, tone, label) in &head.buttons {
                        let button = widgets::button(ui, *tone, None, label);
                        ids.push(button.id);
                        if button.clicked() {
                            *press = Some(*what);
                        }
                    }
                },
            );
        });
    }

    /// What stays, with its Undo, and the way on for whoever still sees the
    /// problem.
    fn foot_of(
        &self,
        ui: &mut Ui,
        view: &View,
        state: State,
        ids: &mut Vec<egui::Id>,
        press: &mut Option<Press>,
    ) {
        if !matches!(
            state,
            State::Works | State::NeedsYou | State::Failed | State::Sent
        ) {
            return;
        }
        let stuck = (self.fix.card == CardChange::Stuck).then_some(());
        let kept = match (&view.kept, stuck) {
            (Some(Kept::Changes(changes)), _) => {
                let note = view.stuck.then(|| tr("This couldn't be put back."));
                let changes = changes.iter().map(Text::shown).collect();
                Some((changes, Press::Answer(Answer::Undo), note))
            }
            (Some(Kept::Card(change)), _) => Some((
                vec![change.shown()],
                Press::UndoCard,
                Some(tr("Undo restarts EternalMonitor.")),
            )),
            (None, Some(())) => Some((
                vec![tr("EternalMonitor uses the other graphics card").to_string()],
                Press::UndoCard,
                Some(tr("Undo restarts EternalMonitor.")),
            )),
            (None, None) => None,
        };
        let asks = matches!(view.phase, Phase::Ask(_));
        let still = matches!(state, State::Works | State::NeedsYou) && !asks && !view.stays;
        if kept.is_none() && !still {
            return;
        }
        let link = tr("It's still not right");
        let room = if still {
            widgets::text_width(ui, link, |text| RichText::new(text).size(SMALL)) + 8.0
        } else {
            0.0
        };
        let (mut undone, mut wrong) = (None, false);
        split(
            ui,
            room,
            |ui| {
                if let Some((mut changes, undo, note)) = kept {
                    let last = changes.pop().unwrap_or_default();
                    for change in &changes {
                        let said = widgets::wrapped(ui, change, muted);
                        widgets::automation_id(&said, change);
                    }
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(10.0, 2.0);
                        let (rect, _) = ui.allocate_exact_size(vec2(16.0, 20.0), Sense::hover());
                        icons::paint(ui.painter(), rect.shrink(1.0), Icon::Undo, TEXT_MUTED);
                        let said = ui.label(muted(&last));
                        widgets::automation_id(&said, &last);
                        if widgets::quiet_link(ui, tr("Undo")).clicked() {
                            undone = Some(undo);
                        }
                        if let Some(note) = note {
                            let said = ui.label(faint(note));
                            widgets::automation_id(&said, note);
                        }
                    });
                }
            },
            |ui| {
                if still {
                    let link = widgets::quiet_link(ui, link);
                    ids.push(link.id);
                    wrong = link.clicked();
                }
            },
        );
        if undone.is_some() {
            *press = undone;
        } else if wrong {
            *press = Some(Press::Answer(Answer::StillWrong));
        }
    }

    fn pressed(&mut self, ui: &Ui, press: Press, view: &View, client: &ClientSnapshot) {
        match press {
            Press::Leave => self.leave_fix(),
            Press::Done => {
                if let Some(session) = &self.fix.session {
                    session.answer(Answer::Yes);
                }
                if self.fix.card == CardChange::Proving {
                    self.keep_card();
                }
                self.leave_fix();
            }
            Press::Answer(answer) => {
                if let Some(session) = &self.fix.session {
                    session.answer(answer);
                }
            }
            Press::Card => {
                if let Phase::Ask(Ask::Card(card)) = &view.phase {
                    self.switch_card(card, view);
                }
            }
            Press::UndoCard => {
                if self.restart_allowed() {
                    self.put_card_back(None, true);
                    if self.fix.card == CardChange::None {
                        // Nothing of the repair is left to undo.
                        self.leave_fix();
                    }
                }
            }
            Press::Advice(button) => self.follow(ui, button, view),
            Press::Goal(goal) => {
                self.fix.form.goal = Some(goal);
                self.refresh_report(view, client);
            }
            Press::Names => {
                self.fix.form.names = !self.fix.form.names;
                self.refresh_report(view, client);
            }
            Press::See => {
                self.fix.form.text = match self.fix.form.text {
                    Some(_) => None,
                    None => Some(self.report_lines(view, client)),
                };
            }
            Press::Send => {
                let report = self.report(view, client);
                info!("Fix it: the report is handed to the email app");
                // What was read is what goes.
                let read = self.fix.form.text.as_ref().map(|lines| lines.join("\n"));
                ui.ctx().copy_text(read.unwrap_or_else(|| full(&report)));
                feedback_panel::open_email(ui.ctx(), &report.email());
                self.fix.form.sent = true;
                self.finish_feedback_ask();
            }
        }
    }

    /// The one thing only the person can do.
    fn follow(&mut self, ui: &Ui, button: Button, view: &View) {
        match button {
            Button::Installer => ui.ctx().open_url(egui::OpenUrl::new_tab(INSTALLER_URL)),
            Button::Security => open_windows_page("windowsdefender://network"),
            Button::Network => open_windows_page("ms-settings:network"),
            Button::Update => self.update_this_pc(ui.ctx()),
            Button::SecondScreen | Button::Mirror => {
                let mode = if button == Button::Mirror {
                    ScreenMode::Mirror
                } else {
                    ScreenMode::Second
                };
                let running = PIPELINE_STATS.lock().pipeline_running;
                self.set_screen_mode(mode, running);
                // The home page shows how that goes.
                self.fix.from = Page::Home;
                self.leave_fix();
            }
            Button::Home => {
                self.fix.from = Page::Home;
                self.leave_fix();
            }
            Button::Again => self.fix_a_problem(Some(view.problem)),
        }
    }
}

fn advice_buttons(advice: &Advice) -> Vec<(Press, Tone, &'static str)> {
    let again = tr("Check again");
    let label = match advice.button {
        Button::Installer => tr("Download installer"),
        Button::Security => tr("Open Windows Security"),
        Button::Network => tr("Open network settings"),
        Button::Update => tr("Update EternalMonitor"),
        Button::SecondScreen => tr("Use Second screen"),
        Button::Mirror => tr("Use Mirror"),
        Button::Home => tr("Open the home page"),
        Button::Again => again,
    };
    let mut buttons = vec![(Press::Advice(advice.button), Tone::Primary, label)];
    if matches!(
        advice.button,
        Button::Installer | Button::Security | Button::Network | Button::Update
    ) {
        buttons.push((Press::Advice(Button::Again), Tone::Ghost, again));
    }
    buttons
}

// ── The list ────────────────────────────────────────────────────────────────

/// The last line's number, and whether it has a note: it grows with one.
fn newest(view: &View) -> (usize, bool) {
    let note = view.lines.last().is_some_and(|line| line.note.is_some());
    (view.lines.len(), note)
}

/// What was checked, is being checked and comes next. `new`: a line began,
/// or grew.
fn list(ui: &mut Ui, view: &View, new: bool) {
    if view.lines.is_empty() {
        return;
    }
    // It waits for an answer: nothing goes on meanwhile.
    let asks = matches!(view.phase, Phase::Ask(_));
    // The question is about the last one, which has to be in sight.
    let from = if asks {
        view.lines.len().saturating_sub(IN_SIGHT)
    } else {
        0
    };
    widgets::list_card()
        .inner_margin(Margin::symmetric(16, 0))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for (at, line) in view.lines.iter().enumerate().skip(from) {
                if at > from {
                    widgets::divider(ui);
                }
                let shown = widgets::appear(ui, ui.id().with(("line", at)), 0.24);
                let row = ui
                    .scope(|ui| {
                        ui.set_opacity(shown);
                        list_line(ui, line, asks, at + 1 == view.lines.len());
                    })
                    .response;
                if new && at + 1 == view.lines.len() {
                    scroll_to(ui, row.rect);
                }
            }
            for text in &view.ahead {
                widgets::divider(ui);
                let text = text.shown();
                row(
                    ui,
                    0.0,
                    |ui, rect| {
                        ui.painter()
                            .circle_filled(rect.center(), 3.0, BORDER_STRONG);
                    },
                    |ui| {
                        widgets::wrapped(ui, &text, |text| {
                            RichText::new(text).size(BODY).color(TEXT_FAINT)
                        });
                    },
                    |_| {},
                );
            }
        });
}

/// `newest`: its note may say what to do now.
fn list_line(ui: &mut Ui, line: &Line, asks: bool, newest: bool) {
    let small = |text: String| RichText::new(text).size(SMALL).color(TEXT_MUTED);
    let result = match &line.result {
        Some((_, result)) => result.shown(),
        None if asks => tr("Needs you").to_string(),
        None => tr("Checking").to_string(),
    };
    let width = widgets::text_width(ui, &result, small).min(ui.available_width() * 0.4) + 4.0;
    row(
        ui,
        width,
        |ui, rect| match line.result {
            None if asks => {
                ui.painter().circle_filled(rect.center(), 4.0, ACCENT);
            }
            None => {
                ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                    widgets::spinner(ui, rect.width())
                });
            }
            Some((mark, _)) => {
                let (icon, color) = match mark {
                    Mark::Good => (Icon::Check, ACCENT),
                    Mark::Bad => (Icon::Cross, WARNING),
                    Mark::Open => (Icon::Help, TEXT_FAINT),
                };
                icons::paint(ui.painter(), rect, icon, color);
            }
        },
        |ui| {
            widgets::wrapped(ui, &line.title.shown(), |text| {
                RichText::new(text).size(BODY).color(TEXT)
            });
            if let Some(note) = &line.note {
                let said = widgets::wrapped(ui, &note.shown(), small);
                if newest {
                    read_out(ui, &said);
                }
            }
        },
        |ui| {
            widgets::wrapped(ui, &result, small);
        },
    );
}

/// A screen reader says `said` when it comes or changes.
pub(super) fn read_out(ui: &Ui, said: &Response) {
    ui.ctx()
        .accesskit_node_builder(said.id, |node| node.set_live(accesskit::Live::Polite));
}

/// A mark, what it is about, and `end`, `width` wide, at the right.
fn row(
    ui: &mut Ui,
    width: f32,
    mark: impl FnOnce(&mut Ui, Rect),
    text: impl FnOnce(&mut Ui),
    end: impl FnOnce(&mut Ui),
) {
    ui.add_space(12.0);
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 14.0;
        let (rect, _) = ui.allocate_exact_size(vec2(16.0, 20.0), Sense::hover());
        let mark_rect = Rect::from_center_size(rect.center(), vec2(16.0, 16.0));
        split(ui, width, text, end);
        mark(ui, mark_rect);
    });
    ui.add_space(12.0);
}

/// Brings something new into view where the window is too low for all of it.
fn scroll_to(ui: &Ui, rect: Rect) {
    let still = widgets::moving(ui.ctx(), 1.0) == 0.0;
    let animation = if still {
        egui::style::ScrollAnimation::none()
    } else {
        ui.style().scroll_animation
    };
    ui.scroll_to_rect_animation(rect, None, animation);
}

/// One line of "What's going wrong?", as wide as its card.
fn choice(ui: &mut Ui, label: &str) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 50.0), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, label));
    widgets::automation_id(&response, label);
    let hover =
        ui.ctx()
            .animate_bool_with_time(response.id.with("hover"), response.hovered(), 0.12);
    ui.painter().rect_filled(
        rect.shrink2(vec2(1.0, 0.0)),
        10.0,
        SURFACE_RAISED.gamma_multiply(hover),
    );
    widgets::focus_ring(ui, &response, rect.shrink(4.0), 8.0);
    let galley =
        ui.painter()
            .layout_no_wrap(label.to_owned(), egui::FontId::new(BODY, medium()), TEXT);
    ui.painter().galley(
        pos2(rect.left() + 20.0, rect.center().y - galley.size().y / 2.0),
        galley,
        TEXT,
    );
    icons::paint(
        ui.painter(),
        Rect::from_center_size(rect.right_center() - vec2(26.0, 0.0), vec2(15.0, 15.0)),
        Icon::Forward,
        TEXT_MUTED.lerp_to_gamma(TEXT, hover),
    );
    response.on_hover_cursor(CursorIcon::PointingHand)
}

// ── The report ──────────────────────────────────────────────────────────────

/// The whole report with the app's recent log, for the clipboard.
fn full(report: &Report) -> String {
    report.full(crate::logging::session_log_text().as_deref())
}

fn sent_card(ui: &mut Ui) {
    widgets::card()
        .inner_margin(Margin::same(16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 4.0;
            widgets::wrapped(
            ui,
            tr("The email holds the short version. The full report is copied: paste it in too."),
            muted,
        );
            widgets::wrapped(
                ui,
                &trf(
                    "No email opened? Write to {address} and paste it there.",
                    &[("address", crate::feedback::EMAIL)],
                ),
                muted,
            );
        });
}

impl AnalyzerApp {
    /// What the person most likely wanted, until they say.
    fn goal(&self, problem: Problem) -> Goal {
        self.fix.form.goal.unwrap_or(match problem {
            Problem::Cable => Goal::Cable,
            Problem::Reach => Goal::Connect,
            _ => match self.screen_mode() {
                ScreenMode::Second => Goal::SecondScreen,
                ScreenMode::Mirror => Goal::Mirror,
                ScreenMode::Tablet => Goal::Draw,
            },
        })
    }

    fn report(&self, view: &View, client: &ClientSnapshot) -> Report {
        Report {
            goal: Some(self.goal(view.problem)),
            problem: view.problem,
            lines: view.lines.clone(),
            told: view.told.clone(),
            details: feedback_panel::details(self.platform, self.screen_mode(), client),
            names: self.fix.form.names,
        }
    }

    fn report_lines(&self, view: &View, client: &ClientSnapshot) -> Vec<String> {
        full(&self.report(view, client))
            .lines()
            .map(str::to_string)
            .collect()
    }

    fn refresh_report(&mut self, view: &View, client: &ClientSnapshot) {
        if self.fix.form.text.is_some() {
            self.fix.form.text = Some(self.report_lines(view, client));
        }
    }

    fn report_card(&mut self, ui: &mut Ui, press: &mut Option<Press>) {
        let Some(view) = self.fix.view() else {
            return;
        };
        let goal = self.goal(view.problem);
        widgets::card()
            .inner_margin(Margin::same(16))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 4.0;
                widgets::wrapped(ui, tr("What were you trying to do?"), strong);
                widgets::wrapped(
                    ui,
                    tr("Everything we checked is already in the report."),
                    muted,
                );
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
                    for each in Goal::ALL {
                        if widgets::chip(ui, each == goal, tr(each.label())).clicked() {
                            *press = Some(Press::Goal(each));
                        }
                    }
                });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    let label = tr("Include names and addresses");
                    let mut names = self.fix.form.names;
                    if widgets::toggle(ui, &mut names, label).changed() {
                        *press = Some(Press::Names);
                    }
                    let said = ui.label(muted(label));
                    widgets::automation_id(&said, label);
                });
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
                    let open = self.fix.form.text.is_some();
                    for (what, tone, label) in [
                        (Press::Send, Tone::Primary, tr("Send report")),
                        (
                            Press::See,
                            Tone::Secondary,
                            if open {
                                tr("Hide the report")
                            } else {
                                tr("See the report")
                            },
                        ),
                        (Press::Leave, Tone::Ghost, tr("Don't send")),
                    ] {
                        if widgets::button(ui, tone, None, label).clicked() {
                            *press = Some(what);
                        }
                    }
                });
                if let Some(text) = &self.fix.form.text {
                    ui.add_space(6.0);
                    report_text(ui, text);
                }
            });
    }
}

/// The report as it goes. It can be long, so only what shows is laid out.
fn report_text(ui: &mut Ui, text: &[String]) {
    Frame::new()
        .fill(CANVAS)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(8.0)
        .inner_margin(Margin::same(10))
        .show(ui, |ui| {
            let height = ui.text_style_height(&egui::TextStyle::Monospace).max(15.0);
            ui.spacing_mut().item_spacing.y = 0.0;
            ScrollArea::both()
                .id_salt("report-text")
                .max_height(220.0)
                .auto_shrink([false, true])
                .show_rows(ui, height, text.len(), |ui, rows| {
                    for line in &text[rows] {
                        ui.add_sized(
                            vec2(0.0, height),
                            egui::Label::new(mono(line.as_str(), 11.5).color(TEXT_MUTED)).extend(),
                        );
                    }
                });
        });
}
