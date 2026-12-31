//! Start, Stop and Restart, as Settings and the tray offer them, and the
//! home page's switch for the first two.

use eframe::egui::{pos2, Align, FontId, Label, Layout, Rect, RichText, Ui, UiBuilder};

use super::icons::Icon;
use super::theme::{medium, SMALL, TEXT_MUTED};
use super::widgets::{self, Tone, SWITCH};
use super::{desk, AnalyzerApp, StreamState};
use crate::control::SupervisorCommand;
use crate::i18n::tr;

impl AnalyzerApp {
    /// The switch in the desk's upper right corner, once an iPad has been
    /// here. Beside a long status it goes without its word.
    pub(super) fn streaming_switch(
        &mut self,
        ui: &mut Ui,
        desk: &desk::Shown,
        state: StreamState,
        attempt: u64,
    ) {
        let been_here = self.last_ipad.is_some() || self.feedback_ask.long_sessions > 0;
        if self.welcome.is_some() || !been_here {
            return;
        }
        const GAP: f32 = 8.0;
        let word = tr("Streaming");
        let font = FontId::new(SMALL, medium());
        let galley = ui.painter().layout_no_wrap(word.into(), font, TEXT_MUTED);
        let (right, middle) = (desk.outer.right() - 14.0, desk.status.center().y);
        let worded = right - SWITCH.x - GAP - galley.size().x;
        let fits = worded > desk.status.right() + 3.0 * GAP;
        let left = if fits { worded } else { right - SWITCH.x };
        let place = Rect::from_min_max(
            pos2(left, middle - SWITCH.y / 2.0),
            pos2(right, middle + SWITCH.y / 2.0),
        );
        let mut ui = ui.new_child(
            UiBuilder::new()
                .id(ui.id().with("streaming"))
                .max_rect(place)
                .layout(Layout::left_to_right(Align::Center)),
        );
        ui.spacing_mut().item_spacing.x = GAP;
        let command = state.switch_command();
        if command.is_none() {
            ui.disable();
        }
        if fits {
            let text = RichText::new(word).family(medium()).size(SMALL);
            let label = ui.add(Label::new(text.color(TEXT_MUTED)).extend());
            widgets::automation_id(&label, word);
        }
        let mut switch = widgets::switch(&mut ui, state.is_on(), word);
        widgets::automation_id(&switch, word);
        if !fits {
            switch = switch.on_hover_text(word);
        }
        if let Some(command) = command.filter(|_| switch.clicked()) {
            self.run_header_command(command, attempt);
        }
    }

    /// The home page, Settings and the tray submit the attempt the user
    /// saw. An automatic recovery may already have started a newer one.
    pub(super) fn run_header_command(&mut self, command: SupervisorCommand, attempt: u64) {
        match command {
            SupervisorCommand::Stop => self.control.request_stop(),
            SupervisorCommand::Start | SupervisorCommand::Restart => {
                let restart = command == SupervisorCommand::Restart;
                if restart {
                    self.restart_pending = false;
                }
                self.control
                    .request_pipeline_start(SupervisorCommand::StartFromHeader {
                        restart,
                        attempt,
                    });
            }
            SupervisorCommand::StartFromHeader { .. }
            | SupervisorCommand::RestartIfOn
            | SupervisorCommand::RestartStream { .. }
            | SupervisorCommand::Shutdown => unreachable!("command has no header button"),
        }
    }
}

pub(super) fn header_button(command: SupervisorCommand) -> (Icon, &'static str, Tone) {
    match command {
        SupervisorCommand::Start => (Icon::Play, tr("Start streaming"), Tone::Primary),
        SupervisorCommand::Stop => (Icon::Stop, tr("Stop"), Tone::Danger),
        SupervisorCommand::Restart => (Icon::Refresh, tr("Restart"), Tone::Secondary),
        SupervisorCommand::StartFromHeader { .. }
        | SupervisorCommand::RestartIfOn
        | SupervisorCommand::RestartStream { .. }
        | SupervisorCommand::Shutdown => {
            unreachable!("command has no header button")
        }
    }
}

impl StreamState {
    fn is_on(self) -> bool {
        !matches!(self, Self::Off | Self::ShuttingDown)
    }

    /// What a click on the switch asks for, if anything is possible now.
    fn switch_command(self) -> Option<SupervisorCommand> {
        use SupervisorCommand::{Start, Stop};
        let command = if self.is_on() { Stop } else { Start };
        self.header_commands().contains(&command).then_some(command)
    }

    pub(super) fn header_commands(self) -> &'static [SupervisorCommand] {
        use SupervisorCommand::{Restart, Start, Stop};
        match self {
            Self::Off => &[Start],
            Self::WaitingForPort => &[Stop],
            Self::Recovering | Self::Ready | Self::Streaming | Self::Paused => &[Stop, Restart],
            Self::Starting | Self::ShuttingDown => &[],
        }
    }
}

#[cfg(test)]
#[test]
fn the_stream_header_only_offers_commands_the_supervisor_accepts() {
    use crate::supervisor::{Effect, Machine, Stage, StreamStatus, SupervisorState};
    use std::time::Instant;
    use SupervisorCommand::{Restart, Start, Stop};

    let now = Instant::now();
    for (supervisor, connected, blocked, expected, commands) in [
        (
            SupervisorState::Stopped,
            true,
            false,
            StreamState::Off,
            &[Start][..],
        ),
        (
            SupervisorState::Failed {
                reason: "capture failed".into(),
                stage: Stage::Capture,
            },
            true,
            false,
            StreamState::Off,
            &[Start][..],
        ),
        (
            SupervisorState::BackingOff {
                until: now,
                attempt: 1,
            },
            true,
            false,
            StreamState::Recovering,
            &[Stop, Restart][..],
        ),
        (
            SupervisorState::WaitingForPort { next_check: now },
            false,
            false,
            StreamState::WaitingForPort,
            &[Stop][..],
        ),
        (
            SupervisorState::ShutDown,
            true,
            false,
            StreamState::ShuttingDown,
            &[][..],
        ),
        (
            SupervisorState::Running { generation: 1 },
            false,
            false,
            StreamState::Ready,
            &[Stop, Restart][..],
        ),
        (
            SupervisorState::Running { generation: 1 },
            true,
            false,
            StreamState::Streaming,
            &[Stop, Restart][..],
        ),
        (
            SupervisorState::Running { generation: 1 },
            true,
            true,
            StreamState::Paused,
            &[Stop, Restart][..],
        ),
    ] {
        let state = StreamState::from_status(StreamStatus::from(&supervisor), connected, blocked);
        assert_eq!(state, expected);
        for command in state.header_commands() {
            let mut machine = Machine::new(1);
            machine.state = supervisor.clone();
            assert_ne!(
                machine.on_command(command),
                Effect::None,
                "{supervisor:?} rejects the header's {command:?}"
            );
        }
        assert_eq!(state.header_commands(), commands);
    }
}

#[cfg(test)]
#[test]
fn the_stream_header_has_no_buttons_during_a_start_attempt() {
    use crate::control::SharedControl;
    use crate::stats::PipelineStats;
    use crate::supervisor::{finish_pipeline_effect, Effect, Machine, Stage, SupervisorState};
    use std::time::Instant;
    use SupervisorCommand::{Restart, Start, Stop};

    let now = Instant::now();
    let failed = SupervisorState::Failed {
        reason: "capture failed".into(),
        stage: Stage::Capture,
    };
    let waiting = SupervisorState::WaitingForPort { next_check: now };
    for (initial, command, port_free) in [
        (SupervisorState::Stopped, Start, true),
        (SupervisorState::Stopped, Start, false),
        (failed.clone(), Start, true),
        (SupervisorState::Running { generation: 1 }, Restart, true),
        (
            SupervisorState::BackingOff {
                until: now,
                attempt: 1,
            },
            Restart,
            true,
        ),
        (waiting, Restart, false),
        (SupervisorState::Stopped, Restart, true),
        (failed, Restart, true),
    ] {
        let shared = SharedControl::new(0, 8_000_000);
        let stats = parking_lot::Mutex::new(PipelineStats::new());
        let mut machine = Machine::new(1);
        machine.state = initial.clone();
        stats.lock().stream_status = Some((&initial).into());
        let request = SupervisorCommand::StartFromHeader {
            restart: command == Restart,
            attempt: stats.lock().stream_start_attempt,
        };
        let effect = machine.on_queued_command(request, &stats, || ());
        assert!(matches!(effect, Effect::Start | Effect::Restart));
        finish_pipeline_effect(&effect, &machine.state, &shared, &stats, &mut None, 1);

        let status = stats.lock().stream_status.unwrap();
        let header = StreamState::from_status(status, true, false);
        assert!(
            header.header_commands().is_empty(),
            "{command:?} from {initial:?} showed {header:?} before the port check (port free: {port_free})"
        );
        assert_eq!(header, StreamState::Starting);

        if port_free {
            stats.lock().reset_for_restart();
            machine.note_started(2);
        } else {
            machine.wait_for_port(now);
        }
        // A command from the previous header may still be in the FIFO.
        assert_eq!(
            machine.on_queued_command(request, &stats, || ()),
            Effect::None
        );
        assert_eq!(
            machine.on_queued_command(Stop, &stats, || ()),
            Effect::StopPipeline
        );
        assert_eq!(machine.state, SupervisorState::Stopped);
    }
}
