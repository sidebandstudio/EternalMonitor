//! Start, Stop and Restart, as Settings and the tray offer them.

use super::icons::Icon;
use super::widgets::Tone;
use super::{AnalyzerApp, StreamState};
use crate::control::SupervisorCommand;
use crate::i18n::tr;

impl AnalyzerApp {
    /// Settings and the tray submit the attempt the user saw. An
    /// automatic recovery may already have started a newer one.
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
