//! The PC this runs on, as [`super::Pc`]. Everything here is what the rest
//! of the app already does: the same reads, the same repairs.

use std::sync::atomic::Ordering;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use super::{
    Act, Card, Facts, Firewall, Ipad, Mode, Motion, Pc, Refused, Second, Setting, Stream, Text,
};
use crate::capture::second_screen;
use crate::control::{GuiControl, SharedControl, SupervisorCommand};
use crate::firewall::{CertainBlock, Report};
use crate::firewall_fix::{Outcome, Task};
use crate::gpu_preference::Preference;
use crate::stats::PIPELINE_STATS;
use crate::supervisor::{StreamStatus, CURRENT_GENERATION};
use crate::transport::cable::way::Order;
use crate::transport::link::LinkId;
use crate::vdd_device::DeviceState;
use crate::vdd_settings::{Size, VddMode};

pub struct ThisPc {
    control: GuiControl,
    /// Settings that stay go to the window, which has the settings file.
    keep: Sender<Setting>,
    started: Instant,
    /// The firewall's read count once it was read for the last
    /// [`Act::ReadFirewall`].
    firewall_read: u64,
    /// The iPad whose size a repair changed, the sizes it can have, and what
    /// it had before: it goes back also once that iPad has left.
    sized: Option<(u64, Vec<VddMode>, Before)>,
    /// What the window says about a program on the stream's port.
    port: fn() -> Option<(Text, Text)>,
}

/// The size an iPad had, and how that was saved.
type Before = (Option<(u32, u32)>, Option<Size>);

impl ThisPc {
    pub fn new(
        control: GuiControl,
        keep: Sender<Setting>,
        port: fn() -> Option<(Text, Text)>,
    ) -> Self {
        Self {
            control,
            keep,
            started: Instant::now(),
            firewall_read: 0,
            sized: None,
            port,
        }
    }

    fn firewall(&self) -> Firewall {
        if crate::firewall::read_count() < self.firewall_read {
            return Firewall::Unknown;
        }
        crate::firewall::latest().map_or(Firewall::Unknown, |report| does(&report))
    }

    fn second(&self) -> Second {
        let shared = &self.control.shared;
        let menu = crate::capture::vdd_resolution_menu(shared);
        let size = match &self.sized {
            // Also once another iPad is connected, or none.
            Some((device, modes, _)) => size_for(shared, *device, modes),
            None => menu.as_ref().map(|menu| menu.saved),
        };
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

/// What the firewall does to an iPad.
fn does(report: &Report) -> Firewall {
    match report.certain_block() {
        Some(CertainBlock::Rule { .. }) => Firewall::BlocksApp(report.port),
        Some(CertainBlock::AllIncoming(_)) => Firewall::BlocksAll,
        None => match report.verdict() {
            "allowed" | "off" => Firewall::Open,
            // The repair for a blocking rule adds the missing one too.
            "no_rule" => Firewall::NoRule(report.port),
            _ => Firewall::Unsure,
        },
    }
}

/// The second screen's size for the iPad `device`: chosen, or its own.
fn size_for(shared: &SharedControl, device: u64, modes: &[VddMode]) -> Option<(u32, u32)> {
    let wanted = crate::capture::wanted_among(shared, device, modes)?;
    Some((wanted.mode.width, wanted.mode.height))
}

/// How far the connected iPad got with the picture; None while there is none,
/// it is silent or it shows only its buttons.
pub(crate) fn motion(shared: &SharedControl) -> Option<Motion> {
    let (ipad, (reports, report)) = {
        let session = shared.session.lock();
        if session.only_deck() {
            return None;
        }
        let ipad = match session.client_info()?.device_id {
            // It sent no id.
            0 => session.session_id()?.into(),
            id => id,
        };
        (
            ipad,
            session.numbered_report().filter(|_| !session.on_hold())?,
        )
    };
    Some(Motion {
        ipad,
        reports,
        stream: report.stream_epoch,
        start: crate::transport::generation_of(report.stream_epoch),
        sent: PIPELINE_STATS.lock().encode_frame_count,
        arrived: report.frames_complete,
        decoding: report.decode_fps_x10 > 0,
    })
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
        let motion = motion(shared);
        let (connected, peer, report) = {
            let session = shared.session.lock();
            // One that is silent for a moment shows nothing now.
            let heard = !session.on_hold();
            (
                // One with only its buttons has no picture to repair.
                session
                    .client_info()
                    .filter(|info| heard && !info.only_deck()),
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
        #[cfg(target_os = "linux")]
        let linux = shared.linux.as_ref().map(|host| {
            let sharing_failed = host.problem.lock().is_some();
            let sharing = shared.capture_geometry.lock().is_some();
            super::LinuxDesktop {
                wayland: crate::capture::linux::wayland(),
                sharing_failed,
                sharing,
                ..Default::default()
            }
        });
        // The stats lock last, with nothing else held.
        let stats = PIPELINE_STATS.lock();
        let ipad = connected.map(|info| Ipad {
            usb: peer.is_some_and(|peer| matches!(peer.link, LinkId::Usb { .. })),
            motion,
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
            #[cfg(target_os = "linux")]
            linux: linux.map(|desktop| super::LinuxDesktop {
                advertising: stats.mdns_active,
                usb: stats.usb_service_reachable,
                ..desktop
            }),
            #[cfg(not(target_os = "linux"))]
            linux: None,
            stream: match stats.stream_status {
                Some(StreamStatus::Running) => Stream::On,
                Some(StreamStatus::Stopped) => Stream::Off,
                Some(StreamStatus::WaitingForPort) => Stream::NoPort,
                Some(_) => Stream::Changing,
                None if stats.pipeline_running => Stream::On,
                None if port.is_some() => Stream::NoPort,
                None => Stream::Off,
            },
            starts: CURRENT_GENERATION.load(Ordering::SeqCst),
            port,
            online: crate::gui::has_address(&stats.listen_addr),
            firewall,
            mismatch: crate::updates::recent_mismatch(),
            ipad,
            mode,
            cabled: stats.usb_ipads,
            reachable: stats.reached_ipads(),
            cable: stats.cable.say,
            cable_looks: stats.usb_looks,
            second,
            block,
            target_fps: shared.target_fps.load(Ordering::SeqCst),
            bitrate_bps: shared.bitrate_bps.load(Ordering::SeqCst),
            used_bps: shared.abr_current_bps.load(Ordering::SeqCst),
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

    fn card(&mut self) -> Option<String> {
        let facts = crate::gpu_preference::facts()?;
        Some(facts.running_on()?.name.clone())
    }

    fn act(&mut self, act: Act) {
        match act {
            Act::ReadFirewall => self.firewall_read = crate::firewall::recheck_now(),
            Act::RestartStream => self.control.request_restart_if_on(),
            Act::StartSecondScreen => self
                .control
                .request_pipeline_start(SupervisorCommand::RestartIfOn),
            Act::TryCable => {
                #[cfg(target_os = "linux")]
                if self.control.shared.linux.is_some() {
                    self.control.shared.cables.connect(None);
                    return;
                }
                crate::transport::cable::order(Order::TryAgain)
            }
        }
    }

    fn set(&mut self, setting: &Setting) -> Result<(), Refused> {
        let shared = &self.control.shared;
        match setting {
            Setting::Streaming(true) => self.control.send_pipeline_start(SupervisorCommand::Start),
            Setting::Streaming(false) => self.control.request_stop(),
            Setting::Fps(fps) => shared.target_fps.store(*fps, Ordering::SeqCst),
            Setting::Bitrate(bps) => {
                shared.bitrate_bps.store(*bps, Ordering::SeqCst);
                PIPELINE_STATS.lock().set_bitrate(*bps);
            }
            Setting::Encoder(name) => *shared.encoder_override.lock() = name.clone(),
            Setting::Hevc(on) => shared.hevc_enabled.store(*on, Ordering::SeqCst),
            Setting::Size(size) => {
                if self.sized.is_none() {
                    self.sized =
                        crate::capture::connected_vdd_modes(shared).map(|(device, modes)| {
                            let size = size_for(shared, device, &modes);
                            let saved = shared.vdd_resolutions.lock().saved(device);
                            (device, modes, (size, saved))
                        });
                }
                let (device, modes, before) = self.sized.as_ref().ok_or(Refused::Failed)?;
                // Saved only once it helped.
                let sharp = shared.sharp_text.is_on();
                let mut sizes = shared.vdd_resolutions.lock();
                if before.0 == Some(*size) {
                    sizes.put_back(*device, before.1);
                } else if sharp {
                    sizes.choose_exact(*device, modes, *size);
                } else {
                    sizes.choose(*device, modes, *size);
                }
                drop(sizes);
                if size_for(shared, *device, modes) != Some(*size) {
                    return Err(Refused::Failed);
                }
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
    use crate::capture::tests::connect_ipad;
    use crate::control::VddStatus;
    use crate::firewall::{judge, Profile, Rule, PRIVATE, PUBLIC};
    use std::sync::mpsc::Receiver;

    fn this_pc() -> (ThisPc, SharedControl) {
        let (pc, shared, _) = with_commands();
        (pc, shared)
    }

    fn with_commands() -> (ThisPc, SharedControl, Receiver<SupervisorCommand>) {
        let shared = SharedControl::new(9876, 15_000_000);
        let (supervisor_tx, commands) = std::sync::mpsc::channel();
        let control = GuiControl {
            shared: shared.clone(),
            supervisor_tx,
        };
        let pc = ThisPc::new(control, std::sync::mpsc::channel().0, || None);
        (pc, shared, commands)
    }

    /// Its buttons work, but it has no picture that could stop or come.
    #[test]
    fn a_device_with_nothing_but_buttons_has_no_picture_to_repair() {
        let (mut pc, shared) = this_pc();
        crate::capture::tests::connect_buttons(&shared, 7);
        assert_eq!(pc.look().ipad, None);
        connect_ipad(&shared, 7, (2420, 1668));
        assert!(pc.look().ipad.is_some());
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

    /// The iPad disconnects while a smaller size is tried for it.
    #[test]
    fn a_size_goes_back_after_the_ipad_has_left() {
        let (mut pc, shared) = this_pc();
        connect_ipad(&shared, 7, (2420, 1668));
        let size = |shared: &SharedControl| {
            let menu = crate::capture::vdd_resolution_menu(shared);
            menu.map(|menu| menu.saved)
        };
        let before = size(&shared).unwrap();
        pc.set(&Setting::Size((1210, 834))).unwrap();
        assert_eq!(size(&shared), Some((1210, 834)));
        shared.session.lock().disconnect(Instant::now());
        assert_eq!(pc.set(&Setting::Size(before)), Ok(()));
        connect_ipad(&shared, 7, (2420, 1668));
        assert_eq!(size(&shared), Some(before));
        assert_eq!(pc.set(&Setting::Size((1, 1))), Err(Refused::Failed));
    }

    /// A smaller size tried for text at the iPad's own pixels gives way to
    /// that text size again.
    #[test]
    fn a_text_size_comes_back_after_a_smaller_size_didnt_help() {
        use crate::vdd_settings::TextSize;
        let (mut pc, shared) = this_pc();
        crate::sharp_text::turn_on(&shared);
        connect_ipad(&shared, 7, (2420, 1668));
        crate::capture::pick_text_size(&shared, TextSize::Normal);
        let before = pc.second();
        assert_eq!(before.size, Some((2420, 1668)));
        let smaller = before.smaller[0];
        assert!(smaller.0 < 2420);
        let text = || crate::capture::vdd_resolution_menu(&shared).unwrap();
        pc.set(&Setting::Size(smaller)).unwrap();
        assert_eq!(text().saved, smaller);
        pc.set(&Setting::Size((2420, 1668))).unwrap();
        assert_eq!(text().saved_text, Some(TextSize::Normal));
        assert_eq!(text().saved, (2420, 1668));
    }

    /// Only turning streaming on starts a stream that is off: it may be the
    /// person who turned it off meanwhile.
    #[test]
    fn a_restart_never_turns_streaming_on() {
        for act in [Act::RestartStream, Act::StartSecondScreen] {
            let (mut pc, _, commands) = with_commands();
            pc.act(act);
            let sent: Vec<_> = commands.try_iter().collect();
            assert!(
                matches!(sent[..], [SupervisorCommand::RestartIfOn]),
                "{act:?}: {sent:?}"
            );
        }
    }

    fn judged(networks: &[u32], rules: &[(bool, u32)]) -> Report {
        let exe = std::path::Path::new("eternal-host.exe");
        let networks: Vec<Profile> = networks
            .iter()
            .map(|&bit| Profile {
                bit,
                on: true,
                block_all_inbound: false,
            })
            .collect();
        let rules: Vec<Rule> = rules
            .iter()
            .map(|&(allow, bits)| Rule::unscoped("eternal-host.exe", allow, bits))
            .collect();
        judge(&networks, &rules, exe, 9876, true, |_| None)
    }

    #[test]
    fn what_the_rules_do_to_an_ipad() {
        let both = [PRIVATE, PUBLIC];
        for (rules, what) in [
            (&[(true, PRIVATE), (true, PUBLIC)][..], Firewall::Open),
            (
                &[(false, PRIVATE), (false, PUBLIC)],
                Firewall::BlocksApp(9876),
            ),
            (&[], Firewall::NoRule(9876)),
            (&[(true, PRIVATE)], Firewall::NoRule(9876)),
            (&[(true, PRIVATE), (false, PUBLIC)], Firewall::Unsure),
        ] {
            assert_eq!(does(&judged(&both, rules)), what, "{rules:?}");
        }
    }

    #[test]
    fn the_rules_are_unknown_until_they_are_read_again() {
        let (mut pc, _) = this_pc();
        crate::firewall::set_test_report(Some(judged(&[PRIVATE], &[(true, PRIVATE)])));
        assert_eq!(pc.look().firewall, Firewall::Open);
        // Asked for, as by [`Act::ReadFirewall`], and not done yet.
        pc.firewall_read = u64::MAX;
        let now = pc.look().firewall;
        crate::firewall::set_test_report(None);
        assert_eq!(now, Firewall::Unknown);
    }

    /// Everything a repair does that starts the stream again, but for the two
    /// steps that are about the second screen.
    #[test]
    fn a_fresh_picture_leaves_a_second_screen_that_failed_alone() {
        type Does = fn(&mut ThisPc);
        let start_again: Does = |pc| pc.act(Act::RestartStream);
        let turn_on: Does = |pc| pc.set(&Setting::Streaming(true)).unwrap();
        let second_screen: Does = |pc| pc.act(Act::StartSecondScreen);
        for (does, status) in [
            (start_again, VddStatus::Failed),
            (turn_on, VddStatus::Failed),
            (second_screen, VddStatus::WaitingForClient),
        ] {
            let (mut pc, shared) = this_pc();
            *shared.capture_target.lock() = crate::control::CaptureTarget::VirtualExtended;
            *shared.vdd_status.lock() = VddStatus::Failed;
            does(&mut pc);
            assert_eq!(*shared.vdd_status.lock(), status);
        }
    }
}
