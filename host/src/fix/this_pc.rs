//! The PC this runs on, as [`super::Pc`]. Everything here is what the rest
//! of the app already does: the same reads, the same repairs.

use std::sync::atomic::Ordering;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use super::{Act, Card, Facts, Firewall, Ipad, Mode, Motion, Pc, Refused, Second, Setting, Stream};
use crate::capture::second_screen;
use crate::control::{GuiControl, SupervisorCommand};
use crate::firewall::CertainBlock;
use crate::firewall_fix::{Outcome, Task};
use crate::gpu_preference::Preference;
use crate::stats::PIPELINE_STATS;
use crate::supervisor::StreamStatus;
use crate::transport::link::LinkId;
use crate::vdd_device::DeviceState;

pub struct ThisPc {
    control: GuiControl,
    /// Settings that stay go to the window, which has the settings file.
    keep: Sender<Setting>,
    started: Instant,
    /// The firewall's read count once it was read for the last
    /// [`Act::ReadFirewall`].
    firewall_read: u64,
    /// What the window says about a program on the stream's port.
    port: fn() -> Option<(String, String)>,
}

impl ThisPc {
    pub fn new(
        control: GuiControl,
        keep: Sender<Setting>,
        port: fn() -> Option<(String, String)>,
    ) -> Self {
        Self {
            control,
            keep,
            started: Instant::now(),
            firewall_read: 0,
            port,
        }
    }

    fn firewall(&self) -> Firewall {
        if crate::firewall::read_count() < self.firewall_read {
            return Firewall::Unknown;
        }
        let Some(report) = crate::firewall::latest() else {
            return Firewall::Unknown;
        };
        match report.certain_block() {
            Some(CertainBlock::Rule { .. }) => Firewall::BlocksApp(report.port),
            Some(CertainBlock::AllIncoming(_)) => Firewall::BlocksAll,
            None if matches!(report.verdict(), "allowed" | "off") => Firewall::Open,
            None => Firewall::Unknown,
        }
    }

    fn second(&self) -> Second {
        let shared = &self.control.shared;
        let menu = crate::capture::vdd_resolution_menu(shared);
        let size = menu.as_ref().map(|menu| menu.saved);
        let smaller = menu
            .and_then(|menu| menu.text_sizes())
            .into_iter()
            .flatten()
            .filter(|offered| size.is_some_and(|size| offered.0 < size.0))
            .collect();
        // Each lock on its own: what is asked below takes them again.
        let status = *shared.vdd_status.lock();
        let problem = *shared.vdd_problem.lock();
        Second {
            status,
            proven: second_screen::proven(shared),
            tasks: crate::vdd::task_health(),
            problem,
            failure: second_screen::notice_failure(shared),
            unsupported: second_screen::windows_unsupported(shared),
            size,
            smaller,
        }
    }
}

impl Pc for ThisPc {
    fn now(&self) -> Duration {
        self.started.elapsed()
    }

    fn sleep(&mut self, time: Duration) {
        std::thread::sleep(time);
    }

    fn look(&mut self) -> Facts {
        let shared = &self.control.shared;
        let port = (self.port)();
        let (connected, peer, report) = {
            let session = shared.session.lock();
            // One that is silent for a moment shows nothing now.
            let heard = !session.on_hold();
            (
                session.client_info().filter(|_| heard),
                session.peer(),
                session.last_report(),
            )
        };
        let mode = if shared.tablet_requested.load(Ordering::SeqCst) {
            Mode::Tablet
        } else if shared.second_screen_chosen() {
            Mode::Second
        } else {
            Mode::Mirror
        };
        let encoder_choice = shared.encoder_override.lock().clone();
        let block = *shared.capture_block.lock();
        let second = self.second();
        let firewall = self.firewall();
        // The stats lock last, with nothing else held.
        let stats = PIPELINE_STATS.lock();
        let ipad = connected.map(|info| Ipad {
            usb: peer.is_some_and(|peer| matches!(peer.link, LinkId::Usb { .. })),
            motion: report.map(|report| Motion {
                stream: report.stream_epoch,
                sent: stats.encode_frame_count,
                shown: report.frames_complete,
            }),
            link: report.map(|report| {
                (
                    report.frags_received,
                    report.frags_repaired,
                    report.frags_lost,
                    report.rtt_ms_x10,
                )
            }),
            decodes_hevc: info.decoder_caps & eternal_wire::v2::control::CAP_DECODE_HEVC != 0,
        });
        Facts {
            stream: match stats.stream_status {
                Some(StreamStatus::Running) => Stream::On,
                Some(StreamStatus::Stopped) => Stream::Off,
                Some(StreamStatus::WaitingForPort) => Stream::NoPort,
                Some(_) => Stream::Changing,
                None if stats.pipeline_running => Stream::On,
                None if port.is_some() => Stream::NoPort,
                None => Stream::Off,
            },
            port,
            online: crate::gui::has_address(&stats.listen_addr),
            firewall,
            mismatch: crate::updates::recent_mismatch(),
            ipad,
            mode,
            apple_service: stats.usb_service_reachable,
            apple_devices: stats.apple_devices_installed,
            cabled: stats.usb_devices + stats.usb_cabled_devices,
            reachable: stats.usb_devices,
            cabled_ipads: stats.usb_ipads,
            second,
            block,
            target_fps: shared.target_fps.load(Ordering::SeqCst),
            bitrate_bps: shared.bitrate_bps.load(Ordering::SeqCst),
            encoder: stats.active_encoder.clone(),
            encoder_choice,
            prefers_hevc: shared.hevc_enabled.load(Ordering::SeqCst),
        }
    }

    fn driver(&mut self) -> Option<DeviceState> {
        #[cfg(windows)]
        return crate::vdd_device::query_confirmed();
        #[cfg(not(windows))]
        None
    }

    /// The card Windows' refusal points to; for a second screen that shows
    /// nothing, the one the app isn't on. A screen of the PC itself is wired
    /// to its card, so mirroring it from another one can't help.
    fn other_card(&mut self) -> Option<Card> {
        let shared = &self.control.shared;
        if shared
            .gpu_switch
            .lock()
            .as_ref()
            .is_some_and(|switch| switch.failed)
        {
            // Another program picks the card, whatever is chosen here.
            return None;
        }
        if let Some(diagnosis) = shared.gpu_diagnosis.lock().clone() {
            return Some(Card {
                preference: diagnosis.preference?,
                name: diagnosis.screen_gpu,
            });
        }
        if !shared.second_screen_chosen() {
            return None;
        }
        let facts = crate::gpu_preference::facts().filter(|facts| facts.has_choice())?;
        let running = facts.running_on()?.id;
        [Preference::HighPerformance, Preference::PowerSaving]
            .into_iter()
            .find_map(|preference| {
                let card = facts
                    .card_for(preference)
                    .filter(|card| card.id != running)?;
                Some(Card {
                    preference,
                    name: card.name.clone(),
                })
            })
    }

    fn act(&mut self, act: Act) {
        match act {
            Act::ReadFirewall => self.firewall_read = crate::firewall::recheck_now(),
            Act::RestartStream => self.control.request_restart(),
            Act::OpenStore => {
                crate::gui::open_windows_page(crate::transport::apple_usb::APPLE_DEVICES_STORE_URL);
            }
            Act::OpenAppleDevices => {
                crate::transport::apple_usb::open_apple_devices();
            }
        }
    }

    fn set(&mut self, setting: &Setting) -> Result<(), Refused> {
        let shared = &self.control.shared;
        match setting {
            Setting::Streaming(true) => self
                .control
                .request_pipeline_start(SupervisorCommand::Start),
            Setting::Streaming(false) => self.control.request_stop(),
            Setting::Fps(fps) => shared.target_fps.store(*fps, Ordering::SeqCst),
            Setting::Bitrate(bps) => {
                shared.bitrate_bps.store(*bps, Ordering::SeqCst);
                PIPELINE_STATS.lock().set_bitrate(*bps);
            }
            Setting::Encoder(name) => *shared.encoder_override.lock() = name.clone(),
            Setting::Hevc(on) => shared.hevc_enabled.store(*on, Ordering::SeqCst),
            Setting::Size(size) => {
                let (device, modes) =
                    crate::capture::connected_vdd_modes(shared).ok_or(Refused::Failed)?;
                // Saved only once it helped.
                shared.vdd_resolutions.lock().choose(device, &modes, *size);
            }
            Setting::Firewall { port, open } => {
                let task = if *open { Task::Fix(*port) } else { Task::Undo };
                match crate::firewall_fix::run_now(task) {
                    Outcome::Fixed => {}
                    Outcome::Declined => return Err(Refused::Declined),
                    Outcome::Failed(_) => return Err(Refused::Failed),
                }
            }
        }
        Ok(())
    }

    fn save(&mut self, setting: &Setting) {
        if matches!(setting, Setting::Size(_)) {
            self.control.shared.vdd_resolutions.lock().save();
        } else {
            let _ = self.keep.send(setting.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::SharedControl;

    fn this_pc() -> (ThisPc, SharedControl) {
        let shared = SharedControl::new(9876, 15_000_000);
        let control = GuiControl {
            shared: shared.clone(),
            supervisor_tx: std::sync::mpsc::channel().0,
        };
        let pc = ThisPc::new(control, std::sync::mpsc::channel().0, || None);
        (pc, shared)
    }

    /// A look that waits for a lock it holds itself never comes back, and the
    /// stream and the window wait with it.
    #[test]
    fn a_look_comes_back_and_keeps_no_lock() {
        let (mut pc, shared) = this_pc();
        let (looked, seen) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            pc.look();
            let _ = looked.send(());
        });
        let seen = seen.recv_timeout(Duration::from_secs(10));
        assert!(seen.is_ok(), "the look never comes back");
        assert!(shared.vdd_problem.try_lock().is_some());
        assert!(shared.encoder_override.try_lock().is_some());
        assert!(shared.capture_block.try_lock().is_some());
    }
}
