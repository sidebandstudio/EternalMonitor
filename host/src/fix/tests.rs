use std::time::Instant;

use super::stand_in::{healthy, StandIn};
use super::*;

/// The engine has heard every answer and waits for the next one, or its
/// thread is over. What it shows on its way there is never taken for it.
fn settled(session: &Session) -> View {
    wait_until("it goes on and on", || {
        session.ended() || session.link.unheard.load(Ordering::SeqCst) == -1
    });
    session.view()
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Lets a held PC's time go on until `there`.
fn passes_until(pc: &StandIn, what: &str, there: impl Fn(&super::stand_in::World) -> bool) {
    wait_until(what, || {
        if there(&pc.0.lock()) {
            return true;
        }
        pc.pass(Duration::from_millis(200));
        // The engine looks every few thousandths of a second.
        std::thread::sleep(Duration::from_millis(6));
        false
    });
}

fn start(pc: &StandIn, problem: Problem) -> Session {
    Session::start(problem, false, false, pc.boxed(), None, || {})
}

/// The steps with how each ended.
fn trail(view: &View) -> Vec<(Step, Mark)> {
    view.lines
        .iter()
        .filter_map(|line| line.result.as_ref().map(|(mark, _)| (line.step, *mark)))
        .collect()
}

fn done(view: &View) -> bool {
    matches!(view.phase, Phase::Done { .. })
}

/// No iPad, and Windows Firewall keeps it out.
fn blocked() -> Facts {
    Facts {
        ipad: None,
        firewall: Firewall::BlocksApp(9876),
        ..healthy()
    }
}

/// An iPad that mirrors because its second screen didn't start.
fn no_second_screen() -> Facts {
    let mut facts = healthy();
    facts.second.status = VddStatus::Failed;
    facts.second.proven = None;
    facts.second.failure = Some("attach_timeout");
    facts
}

/// What it says at the end.
fn title(view: &View) -> String {
    match &view.phase {
        Phase::Done { title, .. } => title.english(),
        Phase::You(advice) => advice.title.english(),
        phase => format!("{phase:?}"),
    }
}

/// What stays, as the line with Undo says it.
fn kept(view: &View) -> Vec<String> {
    match &view.kept {
        Some(Kept::Changes(changes)) => changes.iter().map(Text::english).collect(),
        Some(Kept::Card(change)) => vec![change.english()],
        None => Vec::new(),
    }
}

fn advice(view: &View) -> &Advice {
    match &view.phase {
        Phase::You(advice) => advice,
        other => panic!("not the person's turn: {other:?}"),
    }
}

// ── The iPad doesn't reach this PC ──────────────────────────────────────────

#[test]
fn a_firewall_block_is_found_announced_fixed_and_undone() {
    let pc = StandIn::new(blocked());
    let session = start(&pc, Problem::Reach);
    let asked = settled(&session);
    assert_eq!(asked.phase, Phase::Ask(Ask::Permission));
    assert!(
        pc.0.lock().set.is_empty(),
        "nothing before the person agrees"
    );
    session.answer(Answer::Yes);
    let view = settled(&session);
    assert!(done(&view), "{view:?}");
    use Mark::Good;
    assert_eq!(
        trail(&view),
        [
            (Step::Running, Good),
            (Step::Apps, Good),
            (Step::Network, Good),
            (Step::Firewall, Good)
        ]
    );
    assert_eq!(pc.0.lock().facts.firewall, Firewall::Open);
    assert!(matches!(view.kept, Some(Kept::Changes(_))));

    // Undo asks Windows too, so it is announced as well.
    session.answer(Answer::Undo);
    let asked = settled(&session);
    assert_eq!(asked.phase, Phase::Ask(Ask::Permission));
    session.answer(Answer::Yes);
    let undone = settled(&session);
    assert_eq!(undone.kept, None);
    assert_eq!(pc.0.lock().facts.firewall, Firewall::BlocksApp(9876));
}

#[test]
fn a_button_that_said_so_leads_straight_to_windows_question() {
    let pc = StandIn::new(blocked());
    let session = Session::start(Problem::Reach, true, false, pc.boxed(), None, || {});
    assert!(done(&settled(&session)));
}

/// No to Windows, or a change Windows didn't take: nothing is different.
#[test]
fn when_windows_says_no_nothing_changes() {
    for refused in [Refused::Declined, Refused::Failed] {
        let pc = StandIn::new(blocked());
        pc.0.lock().refuses = Some(refused);
        let session = Session::start(Problem::Reach, true, false, pc.boxed(), None, || {});
        let view = settled(&session);
        match refused {
            Refused::Declined => assert!(session.ended()),
            Refused::Failed => assert_eq!(advice(&view).button, Button::Installer),
        }
        let world = pc.0.lock();
        assert!(
            world.set.is_empty() && world.saved.is_empty(),
            "{refused:?}"
        );
        assert!(matches!(world.facts.firewall, Firewall::BlocksApp(_)));
    }
}

/// A stream someone turned off is on again, and off again with Undo.
#[test]
fn a_stream_that_is_off_starts_and_undo_stops_it() {
    let pc = StandIn::new(Facts {
        ipad: None,
        stream: Stream::Off,
        ..healthy()
    });
    let session = start(&pc, Problem::Reach);
    let view = settled(&session);
    assert!(done(&view), "{view:?}");
    assert_eq!(pc.0.lock().facts.stream, Stream::On);
    session.answer(Answer::Undo);
    settled(&session);
    assert_eq!(pc.0.lock().facts.stream, Stream::Off);
}

/// A stream that was off isn't the whole answer: the firewall is looked at
/// too, and both stay with one Undo.
#[test]
fn a_stream_that_starts_is_one_step_not_the_end() {
    let off = || Facts {
        stream: Stream::Off,
        ..blocked()
    };
    let pc = StandIn::new(off());
    let session = Session::start(Problem::Reach, true, false, pc.boxed(), None, || {});
    let view = settled(&session);
    assert!(title(&view).contains("Fixed"), "{view:?}");
    assert_eq!(pc.0.lock().facts.firewall, Firewall::Open);
    assert_eq!(kept(&view).len(), 2, "{view:?}");

    // No to Windows: the stream is off again.
    let pc = StandIn::new(off());
    let session = start(&pc, Problem::Reach);
    settled(&session);
    session.answer(Answer::No);
    wait_until("it goes on", || session.ended());
    assert_eq!(pc.0.lock().facts.stream, Stream::Off);

    // The person is needed: what was started for it stays, with its Undo.
    let pc = StandIn::new(Facts {
        firewall: Firewall::BlocksAll,
        ..off()
    });
    let view = settled(&start(&pc, Problem::Reach));
    assert_eq!(advice(&view).button, Button::Security);
    assert_eq!(kept(&view), ["Streaming is on"]);
}

/// A firewall that can't be read, or judged, is never "nothing is wrong".
#[test]
fn what_could_not_be_checked_is_said() {
    let unsure = Facts {
        ipad: None,
        firewall: Firewall::Unsure,
        ..healthy()
    };
    let silent = Facts {
        firewall: Firewall::Open,
        ..unsure.clone()
    };
    for (facts, reads) in [(unsure, true), (silent, false)] {
        let pc = StandIn::new(facts);
        if !reads {
            pc.0.lock().reads = None;
        }
        let view = settled(&start(&pc, Problem::Reach));
        assert_eq!(advice(&view).button, Button::Security);
        assert!(title(&view).contains("couldn't check"), "{view:?}");
        assert_eq!(trail(&view).last(), Some(&(Step::Firewall, Mark::Open)));
    }
}

/// The change worked, whatever can be read afterwards: its Undo is there.
#[test]
fn a_change_of_the_firewall_keeps_its_undo_when_it_cannot_be_read_again() {
    let pc = StandIn::new(blocked());
    let session = start(&pc, Problem::Reach);
    assert_eq!(settled(&session).phase, Phase::Ask(Ask::Permission));
    pc.0.lock().reads = None;
    session.answer(Answer::Yes);
    let view = settled(&session);
    assert!(matches!(
        pc.0.lock().set.last(),
        Some(Setting::Firewall { open: true, .. })
    ));
    assert!(title(&view).contains("couldn't check"), "{view:?}");
    assert_eq!(kept(&view), ["Windows Firewall now allows EternalMonitor"]);

    // Undo isn't called done while that can't be read either.
    session.answer(Answer::Undo);
    assert_eq!(settled(&session).phase, Phase::Ask(Ask::Permission));
    session.answer(Answer::Yes);
    let undone = settled(&session);
    assert!(undone.stuck && undone.kept.is_some(), "{undone:?}");
    pc.0.lock().reads = Some(Duration::from_millis(300));
    session.answer(Answer::Undo);
    assert_eq!(settled(&session).phase, Phase::Ask(Ask::Permission));
    session.answer(Answer::Yes);
    let undone = settled(&session);
    assert!(!undone.stuck && undone.kept.is_none(), "{undone:?}");
    assert!(title(&undone).contains("back how it was"));
}

/// Stop, right after Yes to Windows: the change can't go back without asking
/// again, so it is shown.
#[test]
fn stop_after_yes_to_windows_says_what_stays() {
    let pc = StandIn::new(blocked());
    pc.0.lock().holds = true;
    let mut session = Session::start(Problem::Reach, true, false, pc.boxed(), None, || {});
    wait_until("nothing is changed", || {
        !pc.0.lock().set.is_empty() && !session.view().finishing
    });
    session.stop();
    wait_until("nobody says so", || {
        session.view().stays && done(&session.view())
    });
    let view = session.view();
    assert_eq!(kept(&view), ["Windows Firewall now allows EternalMonitor"]);
    pc.0.lock().held = false;
    pc.0.lock().holds = false;
    session.answer(Answer::Undo);
    let asked = settled(&session);
    assert_eq!(asked.phase, Phase::Ask(Ask::Permission));
    session.answer(Answer::Yes);
    settled(&session);
    assert!(matches!(pc.0.lock().facts.firewall, Firewall::BlocksApp(_)));
}

#[test]
fn a_question_goes_once_it_is_answered() {
    let pc = StandIn::new(blocked());
    let session = Session::start(Problem::Reach, true, false, pc.boxed(), None, || {});
    assert!(done(&settled(&session)));
    session.answer(Answer::Undo);
    assert_eq!(settled(&session).phase, Phase::Ask(Ask::Permission));
    pc.0.lock().busy = true;
    session.answer(Answer::Yes);
    wait_until("it goes on", || session.view().finishing);
    let phase = session.view().phase;
    pc.0.lock().busy = false;
    assert_eq!(phase, Phase::Checking);
    assert!(done(&settled(&session)));
}

#[test]
fn a_new_repair_keeps_the_undo_of_the_one_before() {
    let pc = StandIn::new(blocked());
    let session = start(&pc, Problem::Reach);
    settled(&session);
    pc.0.lock().reads = None;
    session.answer(Answer::Yes);
    assert_eq!(kept(&settled(&session)).len(), 1);
    pc.0.lock().reads = Some(Duration::from_millis(300));
    pc.0.lock().facts.firewall = Firewall::Open;
    let next = Session::start(
        Problem::Reach,
        false,
        false,
        pc.boxed(),
        Some(session),
        || {},
    );
    let view = settled(&next);
    assert!(title(&view).contains("can reach this PC"), "{view:?}");
    assert_eq!(kept(&view), ["Windows Firewall now allows EternalMonitor"]);
    next.answer(Answer::Undo);
    settled(&next);
    next.answer(Answer::Yes);
    assert_eq!(settled(&next).kept, None);
    assert_eq!(pc.0.lock().facts.firewall, Firewall::BlocksApp(9876));
}

#[test]
fn a_missing_rule_is_only_a_guess() {
    let pc = StandIn::new(Facts {
        firewall: Firewall::NoRule(9876),
        ..blocked()
    });
    let session = Session::start(Problem::Reach, true, false, pc.boxed(), None, || {});
    let view = settled(&session);
    assert!(!title(&view).contains("Fixed"), "{view:?}");
    let note = view.lines.last().unwrap().note.clone();
    assert!(note.unwrap().english().contains("may have been"));
    assert_eq!(pc.0.lock().facts.firewall, Firewall::Open);
}

/// What the person has to do comes as one sentence with the button for it,
/// and what is certain comes before what is only likely.
#[test]
fn what_cannot_be_fixed_from_here_says_what_to_do() {
    let gone = || Facts {
        ipad: None,
        ..healthy()
    };
    let cases = [
        (
            Facts {
                stream: Stream::NoPort,
                port: Some((say("Another program is in the way"), say("Quit it."))),
                ..gone()
            },
            Step::Running,
            Button::Again,
        ),
        (
            Facts {
                mismatch: Some(OlderSide::Pc),
                ..blocked()
            },
            Step::Apps,
            Button::Update,
        ),
        (
            Facts {
                mismatch: Some(OlderSide::Ipad),
                ..gone()
            },
            Step::Apps,
            Button::Again,
        ),
        (
            Facts {
                online: false,
                ..gone()
            },
            Step::Network,
            Button::Network,
        ),
        (
            Facts {
                firewall: Firewall::BlocksAll,
                ..gone()
            },
            Step::Firewall,
            Button::Security,
        ),
    ];
    for (facts, step, button) in cases {
        let pc = StandIn::new(facts);
        let view = settled(&start(&pc, Problem::Reach));
        assert_eq!(advice(&view).button, button);
        assert_eq!(view.lines.last().unwrap().step, step);
        assert!(pc.0.lock().set.is_empty());
    }
}

/// Nothing wrong on this PC: it says so instead of claiming a repair.
#[test]
fn nothing_found_is_said_and_changes_nothing() {
    let pc = StandIn::new(Facts {
        ipad: None,
        ..healthy()
    });
    let session = start(&pc, Problem::Reach);
    let view = settled(&session);
    assert_eq!(
        view.phase,
        Phase::Failed {
            found_nothing: true
        }
    );
    assert!(pc.0.lock().set.is_empty());
}

#[test]
fn an_ipad_that_is_connected_is_no_problem() {
    let pc = StandIn::new(healthy());
    let view = settled(&start(&pc, Problem::Reach));
    assert!(done(&view));
    assert_eq!(view.lines.len(), 1);
}

// ── The cable ───────────────────────────────────────────────────────────────

fn cabled() -> Facts {
    Facts {
        ipad: None,
        cabled: 1,
        ..healthy()
    }
}

#[test]
fn a_cable_that_did_not_connect_is_tried_again() {
    let pc = StandIn::new(cabled());
    // An iPad that waits on a cable needs the cable, whatever was clicked.
    let view = settled(&start(&pc, Problem::Reach));
    assert_eq!(view.problem, Problem::Cable);
    assert!(done(&view), "{view:?}");
    assert_eq!(pc.0.lock().acts, [Act::TryCable]);
    assert_eq!(view.kept, None);
}

/// The cable's own window asks the person. The repair waits for it, and
/// ends when they choose Wi-Fi.
#[test]
fn the_window_of_the_cable_has_all_the_time_it_needs() {
    let pc = StandIn::new(Facts {
        cable: Say::Sorry,
        ..cabled()
    });
    pc.0.lock().connects = Some(Duration::from_secs(20 * 60));
    assert!(done(&settled(&start(&pc, Problem::Cable))));

    pc.0.lock().connects = None;
    pc.0.lock().facts.reachable = 0;
    let session = start(&pc, Problem::Cable);
    pc.0.lock().facts.cable = Say::Failed;
    let view = settled(&session);
    assert_eq!(view.lines.last().unwrap().step, Step::OnCable);
    advice(&view);
}

#[test]
fn a_cable_that_still_does_not_work_says_what_to_do() {
    // Not plugged in.
    let pc = StandIn::new(Facts {
        ipad: None,
        ..healthy()
    });
    let view = settled(&start(&pc, Problem::Cable));
    assert_eq!(view.lines.last().unwrap().step, Step::Plugged);
    // Windows is still looking for the driver, or the iPad is locked.
    for (cable, says) in [(Say::GettingReady, "internet"), (Say::Unlock, "Trust")] {
        let pc = StandIn::new(Facts { cable, ..cabled() });
        pc.0.lock().connects = None;
        let view = settled(&start(&pc, Problem::Cable));
        assert_eq!(view.lines.last().unwrap().step, Step::OnCable);
        assert!(advice(&view).body.english().contains(says));
    }
}

// ── The second screen ───────────────────────────────────────────────────────

#[test]
fn a_second_screen_that_starts_the_second_time_changes_no_setting() {
    let pc = StandIn::new(no_second_screen());
    let view = settled(&start(&pc, Problem::SecondScreen));
    assert!(done(&view), "{view:?}");
    assert_eq!(view.kept, None);
    let world = pc.0.lock();
    assert!(world.set.is_empty() && world.saved.is_empty());
}

/// It works when the iPad shows it, not when the PC has a picture of it.
#[test]
fn a_second_screen_that_stays_black_leads_to_the_other_format() {
    for start_facts in [healthy(), no_second_screen()] {
        let pc = StandIn::new(start_facts);
        pc.0.lock().dark = Box::new(|facts| !facts.prefers_hevc);
        let view = settled(&start(&pc, Problem::SecondScreen));
        use Mark::{Bad, Good};
        assert_eq!(
            trail(&view)[2..],
            [(Step::StartAgain, Bad), (Step::OtherFormat, Good)]
        );
        assert!(title(&view).contains("shows the picture"), "{view:?}");
    }
}

/// Nothing moves on it, so only the person can tell.
#[test]
fn a_second_screen_nobody_can_judge_is_asked_about() {
    let pc = StandIn::new(no_second_screen());
    pc.0.lock().moves = false;
    let view = settled(&start(&pc, Problem::SecondScreen));
    assert!(title(&view).contains("right now?"), "{view:?}");
}

/// The one failure nobody may repeat: the PC's own screen went dark.
#[test]
fn a_second_screen_that_turns_the_pcs_own_screen_off_is_never_started_again() {
    let mut facts = no_second_screen();
    facts.second.failure = Some("panel_lost_before");
    // Every step that starts the stream again: the picture, the port, the
    // encoder, and each of them on its way back.
    for problem in [Problem::Picture, Problem::SecondScreen, Problem::Unsure] {
        for chosen in [None, Some("libx264")] {
            for stream in [Stream::On, Stream::NoPort] {
                let pc = StandIn::new(Facts {
                    stream,
                    encoder_choice: chosen.map(Into::into),
                    encoder: chosen.unwrap_or("h264_nvenc").into(),
                    ..facts.clone()
                });
                pc.0.lock().freezes = Box::new(|_| true);
                let view = settled(&start(&pc, problem));
                assert!(!done(&view), "{view:?}");
                let world = pc.0.lock();
                assert!(!world.acts.contains(&Act::StartSecondScreen), "{view:?}");
                assert_eq!(world.facts.second.status, VddStatus::Failed);
                let restarts = view.problem == Problem::Picture || stream == Stream::NoPort;
                assert_eq!(!world.acts.is_empty(), restarts, "{view:?}");
            }
        }
    }
    // It happens in the middle of a repair: no smaller size after that.
    let pc = StandIn::new(no_second_screen());
    {
        let mut world = pc.0.lock();
        world.starts = Box::new(|_| false);
        world.fails_with = Some("panel_lost");
    }
    let view = settled(&start(&pc, Problem::SecondScreen));
    assert_eq!(advice(&view).button, Button::Mirror);
    let world = pc.0.lock();
    assert!(world.set.is_empty() && world.acts.len() == 1, "{view:?}");
}

/// It was on all the time. That it is on repairs nothing, and no other size
/// would: what the person sees decides what comes next.
#[test]
fn a_second_screen_that_is_on_leads_to_what_the_person_sees() {
    for sees in Sees::ALL {
        let pc = StandIn::new(healthy());
        let session = start(&pc, Problem::SecondScreen);
        assert_eq!(title(&settled(&session)), "Your second screen is on");
        session.answer(Answer::StillWrong);
        assert_eq!(settled(&session).phase, Phase::Ask(Ask::Sees));
        assert!(pc.0.lock().acts.is_empty() && pc.0.lock().set.is_empty());
        session.answer(Answer::Sees(sees));
        let view = settled(&session);
        let steps: Vec<Step> = view.lines.iter().map(|line| line.step).collect();
        assert_eq!(
            steps[..4],
            [Step::Running, Step::Driver, Step::StartAgain, Step::Sees]
        );
        assert!(!title(&view).contains("Fixed"), "{view:?}");
        match sees {
            Sees::Nothing => assert_eq!(steps[4..], [Step::OtherFormat]),
            Sees::Frozen => {
                assert_eq!(steps[4..], [Step::Sharing, Step::Connection, Step::Restart])
            }
            Sees::Size | Sees::Side => {
                assert_eq!(advice(&view).button, Button::Home);
                assert_eq!(steps.len(), 4);
            }
        }
        assert!(!pc.0.lock().acts.contains(&Act::StartSecondScreen));
        assert!(pc.0.lock().saved.is_empty());
    }
}

/// The smaller size works, and the text is too large now: that size stays,
/// with its Undo, until the person picks one.
#[test]
fn a_size_that_works_stays_when_something_else_is_wrong() {
    let pc = StandIn::new(no_second_screen());
    pc.0.lock().starts = Box::new(|facts| facts.second.size == Some((2048, 1536)));
    let session = start(&pc, Problem::SecondScreen);
    assert!(title(&settled(&session)).contains("second screen is back"));
    session.answer(Answer::StillWrong);
    assert_eq!(settled(&session).phase, Phase::Ask(Ask::Sees));
    session.answer(Answer::Sees(Sees::Size));
    let view = settled(&session);
    assert_eq!(advice(&view).button, Button::Home);
    assert_eq!(kept(&view), ["Second screen size is now 2048 × 1536"]);
    assert_eq!(pc.0.lock().facts.second.size, Some((2048, 1536)));
}

/// The size is saved only once the second screen shows a picture with it.
#[test]
fn a_smaller_size_is_kept_when_it_works_and_undone_with_one_click() {
    let pc = StandIn::new(no_second_screen());
    pc.0.lock().starts = Box::new(|facts| facts.second.size.is_some_and(|size| size.0 <= 2048));
    let session = start(&pc, Problem::SecondScreen);
    let view = settled(&session);
    assert!(done(&view), "{view:?}");
    let smaller = Setting::Size((2048, 1536));
    assert_eq!(pc.0.lock().saved, std::slice::from_ref(&smaller));
    assert_eq!(trail(&view).last(), Some(&(Step::SmallerSize, Mark::Good)));
    session.answer(Answer::Undo);
    settled(&session);
    let own = Setting::Size((2732, 2048));
    let world = pc.0.lock();
    assert_eq!(world.saved, [smaller, own]);
    assert_eq!(world.size_on, Some((2732, 2048)), "it starts again with it");
}

/// Nothing helps: every setting is as it was, and nothing was saved.
#[test]
fn a_second_screen_that_never_starts_leaves_everything_as_it_was() {
    let before = no_second_screen();
    let pc = StandIn::new(before.clone());
    pc.0.lock().starts = Box::new(|_| false);
    let view = settled(&start(&pc, Problem::SecondScreen));
    assert_eq!(
        view.phase,
        Phase::Failed {
            found_nothing: false
        }
    );
    use Mark::{Bad, Good};
    assert_eq!(
        trail(&view),
        [
            (Step::Running, Good),
            (Step::Driver, Good),
            (Step::StartAgain, Bad),
            (Step::SmallerSize, Bad)
        ]
    );
    let world = pc.0.lock();
    assert_eq!(world.facts.second.size, before.second.size);
    assert!(world.saved.is_empty());
}

#[test]
fn a_driver_only_setup_can_repair_is_not_started_again() {
    let broken = |change: fn(&mut Facts)| {
        let mut facts = no_second_screen();
        change(&mut facts);
        facts
    };
    let off = Some(DeviceState::Problem(22));
    let cases = [
        (
            broken(|facts| facts.second.tasks = VddTaskHealth::TasksMissing),
            off,
            Button::Installer,
        ),
        (
            no_second_screen(),
            Some(DeviceState::Missing),
            Button::Installer,
        ),
        (
            no_second_screen(),
            Some(DeviceState::Problem(52)),
            Button::Installer,
        ),
        (
            no_second_screen(),
            Some(DeviceState::Problem(43)),
            Button::Installer,
        ),
        (
            broken(|facts| facts.second.tasks = VddTaskHealth::NotResponding),
            off,
            Button::Again,
        ),
        (
            broken(|facts| facts.second.unsupported = true),
            off,
            Button::Mirror,
        ),
        // Trying again would turn the laptop's own screen off again.
        (
            broken(|facts| facts.second.failure = Some("panel_lost")),
            off,
            Button::Mirror,
        ),
        (
            broken(|facts| facts.mode = Mode::Mirror),
            off,
            Button::SecondScreen,
        ),
    ];
    for (facts, driver, button) in cases {
        let pc = StandIn::new(facts);
        pc.0.lock().driver = driver;
        let view = settled(&start(&pc, Problem::SecondScreen));
        assert_eq!(advice(&view).button, button);
        assert!(pc.0.lock().acts.is_empty(), "{button:?}");
    }
}

// ── The picture ─────────────────────────────────────────────────────────────

/// The iPad's picture stands still until the stream started again.
fn until_restarted(facts: &Facts) -> bool {
    let motion = facts.ipad.as_ref().and_then(|ipad| ipad.motion);
    motion.is_some_and(|motion| motion.stream == 1)
}

#[test]
fn a_picture_that_stopped_and_goes_on_after_a_restart_is_fixed() {
    let pc = StandIn::new(healthy());
    pc.0.lock().freezes = Box::new(until_restarted);
    let view = settled(&start(&pc, Problem::Picture));
    assert!(title(&view).contains("smooth again"), "{view:?}");
    assert_eq!(trail(&view).last(), Some(&(Step::Restart, Mark::Good)));
    assert!(pc.0.lock().saved.is_empty());

    // Home had seen it stop, though it doesn't at this moment.
    let pc = StandIn::new(healthy());
    let session = Session::start(Problem::Picture, false, true, pc.boxed(), None, || {});
    assert!(title(&settled(&session)).contains("smooth again"));
}

/// A picture that never stopped wasn't repaired. Lag and wrong colors aren't
/// measured, so the person says how it is.
#[test]
fn a_picture_that_never_stopped_is_not_called_fixed() {
    let pc = StandIn::new(healthy());
    let view = settled(&start(&pc, Problem::Picture));
    assert_eq!(title(&view), "Is the picture right now?");
}

/// Every picture reaches the iPad and it stays black: neither a restart nor
/// a lower quality is what helps.
#[test]
fn a_black_ipad_leads_to_the_other_format_first() {
    let pc = StandIn::new(healthy());
    pc.0.lock().dark = Box::new(|facts| !facts.prefers_hevc);
    let view = settled(&start(&pc, Problem::Picture));
    use Mark::Good;
    assert_eq!(
        trail(&view)[2..],
        [(Step::Connection, Good), (Step::OtherFormat, Good)]
    );
    assert!(title(&view).contains("shows the picture"), "{view:?}");

    let pc = StandIn::new(healthy());
    pc.0.lock().dark = Box::new(|_| true);
    let view = settled(&start(&pc, Problem::Picture));
    assert!(matches!(view.phase, Phase::Failed { .. }), "{view:?}");
    let steps: Vec<Step> = trail(&view).into_iter().map(|(step, _)| step).collect();
    assert!(!steps.contains(&Step::LowerQuality), "{steps:?}");
    assert!(steps.contains(&Step::Restart), "{steps:?}");
}

/// An iPad that is gone shows nothing, which says nothing about the repair.
#[test]
fn an_ipad_that_leaves_in_the_middle_is_said_and_what_was_tried_goes_back() {
    let pc = StandIn::new(healthy());
    pc.0.lock().freezes = Box::new(|_| true);
    pc.0.lock().leaves = Some(Box::new(|facts| facts.bitrate_bps < 20_000_000));
    let view = settled(&start(&pc, Problem::Picture));
    assert!(title(&view).contains("isn't connected"), "{view:?}");
    assert_eq!(view.lines.last().unwrap().step, Step::LowerQuality);
    let world = pc.0.lock();
    assert_eq!(world.facts.bitrate_bps, 20_000_000);
    assert!(world.saved.is_empty());
}

/// Lower quality doesn't help and goes back before the next thing is tried;
/// the one that helps is the only change that is saved.
#[test]
fn only_what_helped_stays() {
    let pc = StandIn::new(healthy());
    pc.0.lock().freezes = Box::new(|facts| facts.encoder != "libx264");
    let session = start(&pc, Problem::Picture);
    let view = settled(&session);
    assert!(done(&view), "{view:?}");
    use Mark::{Bad, Good};
    assert_eq!(
        trail(&view)[3..],
        [
            (Step::Restart, Bad),
            (Step::LowerQuality, Bad),
            (Step::OtherFormat, Bad),
            (Step::OtherEncoder, Good)
        ]
    );
    {
        let world = pc.0.lock();
        assert_eq!(world.facts.bitrate_bps, 20_000_000);
        assert!(!world.facts.prefers_hevc);
        assert_eq!(world.saved, [Setting::Encoder(Some("libx264".into()))]);
    }
    // The person sees more than the counts do: that goes back as well.
    session.answer(Answer::StillWrong);
    let view = settled(&session);
    assert!(matches!(view.phase, Phase::Failed { .. }), "{view:?}");
    let world = pc.0.lock();
    assert_eq!(world.facts.encoder_choice, None);
    assert_eq!(
        world.facts.encoder, "h264_nvenc",
        "the stream started again"
    );
}

/// Twice the pictures would share the smaller limit, so both go down, and both
/// come back when it didn't help.
#[test]
fn a_lower_quality_takes_twice_the_pictures_with_it() {
    let smoother = Facts {
        target_fps: 120,
        ..healthy()
    };
    let numbers = |pc: &StandIn| {
        let world = pc.0.lock();
        (world.facts.target_fps, world.facts.bitrate_bps)
    };
    let pc = StandIn::new(smoother.clone());
    pc.0.lock().freezes = Box::new(|facts| facts.bitrate_bps > 12_000_000);
    let session = start(&pc, Problem::Picture);
    assert!(done(&settled(&session)));
    assert_eq!(numbers(&pc), (60, 10_000_000));
    assert_eq!(
        pc.0.lock().saved,
        [Setting::Fps(60), Setting::Bitrate(10_000_000)]
    );

    let pc = StandIn::new(smoother);
    pc.0.lock().freezes = Box::new(|_| true);
    let session = start(&pc, Problem::Picture);
    let view = settled(&session);
    assert!(matches!(view.phase, Phase::Failed { .. }), "{view:?}");
    assert_eq!(numbers(&pc), (120, 20_000_000));
}

/// The connection already holds the stream far below its limit.
#[test]
fn a_lower_quality_starts_from_the_number_in_use() {
    for (used, lower) in [(12_000_000, Some(6_000_000)), (5_000_000, None)] {
        let pc = StandIn::new(Facts {
            used_bps: used,
            ..healthy()
        });
        pc.0.lock().freezes = Box::new(|_| true);
        settled(&start(&pc, Problem::Picture));
        let world = pc.0.lock();
        let tried = world.set.iter().find_map(|setting| match setting {
            Setting::Bitrate(bps) => Some(*bps),
            _ => None,
        });
        assert_eq!(tried, lower);
        assert_eq!(world.facts.bitrate_bps, 20_000_000);
    }
}

/// A quality below 10 Mbps is only for now: the next start has at least that,
/// or what the person had.
#[test]
fn a_very_low_quality_is_never_saved() {
    for (limit, used, tried, saved) in [
        (20_000_000, 12_000_000, 6_000_000, Some(10_000_000)),
        (8_000_000, 8_000_000, 5_000_000, None),
    ] {
        let pc = StandIn::new(Facts {
            bitrate_bps: limit,
            used_bps: used,
            ..healthy()
        });
        pc.0.lock().freezes = Box::new(move |facts| facts.bitrate_bps > tried);
        let session = start(&pc, Problem::Picture);
        let view = settled(&session);
        assert_eq!(kept(&view), ["The picture quality is lower now"]);
        {
            let world = pc.0.lock();
            assert_eq!(world.facts.bitrate_bps, tried);
            let saved: Vec<Setting> = saved.map(Setting::Bitrate).into_iter().collect();
            assert_eq!(world.saved, saved);
        }
        session.answer(Answer::Undo);
        settled(&session);
        assert_eq!(pc.0.lock().facts.bitrate_bps, limit);
    }
}

/// The graphics card has no other format: nothing changed, so nothing is
/// said or saved.
#[test]
fn a_format_this_pc_does_not_have_is_not_called_changed() {
    let pc = StandIn::new(healthy());
    pc.0.lock().no_hevc = true;
    pc.0.lock().freezes = Box::new(|facts| facts.encoder != "libx264");
    let view = settled(&start(&pc, Problem::Picture));
    let format = view
        .lines
        .iter()
        .find(|line| line.step == Step::OtherFormat);
    let result = format.and_then(|line| line.result.clone());
    assert_eq!(result, Some((Mark::Bad, say("Not possible on this PC"))));
    let world = pc.0.lock();
    assert!(!world.facts.prefers_hevc);
    assert_eq!(world.saved, [Setting::Encoder(Some("libx264".into()))]);
}

/// Only the person can tell whether it helped: nothing is saved before.
#[test]
fn what_nobody_saw_help_is_saved_once_the_person_says_so() {
    let lower = |pc: &StandIn| {
        let session = start(pc, Problem::Picture);
        assert!(done(&settled(&session)));
        session.answer(Answer::StillWrong);
        let view = settled(&session);
        assert_eq!(view.lines.last().unwrap().step, Step::LowerQuality);
        assert_eq!(kept(&view), ["The picture quality is lower now"]);
        assert!(pc.0.lock().saved.is_empty());
        session
    };
    let pc = StandIn::new(healthy());
    let mut session = lower(&pc);
    session.answer(Answer::Yes);
    session.stop();
    wait_until("it goes on", || session.ended());
    assert_eq!(pc.0.lock().saved, [Setting::Bitrate(10_000_000)]);
    assert_eq!(pc.0.lock().facts.bitrate_bps, 10_000_000);

    let pc = StandIn::new(healthy());
    let mut session = lower(&pc);
    session.stop();
    wait_until("it goes on", || session.ended());
    assert!(pc.0.lock().saved.is_empty());
    assert_eq!(pc.0.lock().facts.bitrate_bps, 20_000_000);
}

/// "It's still not right" goes on with the next thing, not back to the
/// start.
#[test]
fn still_wrong_tries_the_next_thing() {
    let pc = StandIn::new(healthy());
    let session = start(&pc, Problem::Picture);
    assert!(done(&settled(&session)));
    session.answer(Answer::StillWrong);
    let second = settled(&session);
    assert!(done(&second));
    assert_eq!(
        trail(&second)[3..],
        [(Step::Restart, Mark::Bad), (Step::LowerQuality, Mark::Good)]
    );
}

/// A screen on which nothing moves proves nothing, and that is what it says.
#[test]
fn a_still_screen_is_not_called_smooth() {
    let pc = StandIn::new(healthy());
    pc.0.lock().moves = false;
    let view = settled(&start(&pc, Problem::Picture));
    let Phase::Done { title, .. } = &view.phase else {
        panic!("{view:?}");
    };
    assert!(!title.english().contains("Fixed"));
}

/// Someone locks the PC in the middle: nothing moves then, which says nothing
/// about the picture.
#[test]
fn a_locked_pc_stops_the_clock() {
    let pc = StandIn::new(healthy());
    pc.0.lock().freezes = Box::new(until_restarted);
    pc.0.lock().held = true;
    let session = start(&pc, Problem::Picture);
    let note = |text: &str| {
        let line = session.view().lines.last().cloned();
        line.and_then(|line| line.note) == Some(say(text))
    };
    let watching = "Watching the picture for 30 seconds";
    passes_until(&pc, "it never watches the picture", |_| note(watching));
    let since = pc.0.lock().now;
    passes_until(&pc, "it watches for a while", |world| {
        world.now > since + Duration::from_secs(10)
    });
    {
        let mut world = pc.0.lock();
        world.facts.block = Some(CaptureBlock::SecureDesktop);
        world.moves = false;
    }
    let since = pc.0.lock().now;
    passes_until(&pc, "it is locked for a while", |world| {
        world.now > since + Duration::from_secs(60)
    });
    assert!(note("Your PC is locked or asks you something"));
    assert_eq!(session.view().phase, Phase::Checking);
    {
        let mut world = pc.0.lock();
        world.facts.block = None;
        world.moves = true;
        world.held = false;
    }
    let view = settled(&session);
    assert!(title(&view).contains("smooth again"), "{view:?}");
    assert_eq!(trail(&view).last(), Some(&(Step::Restart, Mark::Good)));
}

/// Windows keeps the screen from every app: no setting would help.
#[test]
fn a_locked_pc_is_not_repaired() {
    let pc = StandIn::new(Facts {
        block: Some(CaptureBlock::SecureDesktop),
        ..healthy()
    });
    let view = settled(&start(&pc, Problem::Picture));
    advice(&view);
    assert_eq!(view.lines.last().unwrap().step, Step::Sharing);
    assert!(pc.0.lock().acts.is_empty());
}

/// A weak connection is said before anything is tried, and again when nothing
/// on the PC helped.
#[test]
fn a_weak_connection_is_said_first() {
    let mut facts = healthy();
    facts.ipad.as_mut().unwrap().link = Some((10_000, 0, 0, 2_000));
    let pc = StandIn::new(facts);
    pc.0.lock().freezes = Box::new(|_| true);
    let session = start(&pc, Problem::Picture);
    let asked = settled(&session);
    assert!(
        matches!(&asked.phase, Phase::Ask(Ask::Connection(advice)) if advice.title.english().contains("weak"))
    );
    assert!(pc.0.lock().acts.is_empty() && !asked.changing);
    session.answer(Answer::Yes);
    let view = settled(&session);
    assert!(view.changing && view.lines.len() > asked.lines.len());
    assert!(advice(&view).title.english().contains("weak"));
}

// ── What is older than the change ───────────────────────────────────────────

/// The old stream runs on smoothly until the restart comes, and the new one
/// freezes.
#[test]
fn a_picture_from_before_the_restart_proves_nothing() {
    let pc = StandIn::new(healthy());
    pc.0.lock().slow = Duration::from_secs(35);
    pc.0.lock().freezes = Box::new(|facts| !until_restarted(facts));
    let view = settled(&start(&pc, Problem::Picture));
    assert_eq!(trail(&view)[3], (Step::Restart, Mark::Bad), "{view:?}");
    assert!(!title(&view).contains("Fixed"), "{view:?}");
}

/// The start from before shows a picture when the next one is on its way.
#[test]
fn a_second_screen_from_before_the_start_proves_nothing() {
    let pc = StandIn::new(no_second_screen());
    {
        let mut world = pc.0.lock();
        world.slow = Duration::from_secs(20);
        world.starts = Box::new(|_| false);
        world.held = true;
    }
    let session = start(&pc, Problem::SecondScreen);
    passes_until(&pc, "it is never started", |world| !world.acts.is_empty());
    let since = {
        let mut world = pc.0.lock();
        world.facts.second.status = VddStatus::Active;
        world.facts.second.proven = Some(1);
        world.now
    };
    passes_until(&pc, "the restart is due", |world| {
        world.now > since + Duration::from_secs(15)
    });
    assert_eq!(session.view().phase, Phase::Checking);
    pc.0.lock().held = false;
    let view = settled(&session);
    assert_eq!(trail(&view)[2], (Step::StartAgain, Mark::Bad), "{view:?}");
}

/// What is known about the cables is from before the stream started.
#[test]
fn cables_from_before_the_stream_started_prove_nothing() {
    let at_once = Duration::from_secs(1);
    for (before, now, step) in [
        ((1, true), (at_once, 0, true), Step::Plugged),
        ((0, false), (at_once, 1, true), Step::OnCable),
        // Nobody has looked again: that is no Yes either.
        ((1, true), (at_once * 60, 1, true), Step::Plugged),
    ] {
        let pc = StandIn::new(Facts {
            ipad: None,
            stream: Stream::Off,
            cabled: before.0,
            reachable: if before.1 { before.0 } else { 0 },
            ..healthy()
        });
        pc.0.lock().on_cable = Some(now);
        let view = settled(&start(&pc, Problem::Cable));
        assert_eq!(view.lines.last().unwrap().step, step, "{view:?}");
        assert_eq!(done(&view), step == Step::OnCable, "{view:?}");
    }
}

// ── What the person does meanwhile ──────────────────────────────────────────

/// A repair that stands still in `step`, right after its first change there.
fn in_the_middle(pc: &StandIn, problem: Problem, step: Step) -> Session {
    pc.0.lock().held = true;
    let session = start(pc, problem);
    passes_until(pc, "it never gets there", |world| {
        let line = session.view().lines.last().cloned();
        let there = line.is_some_and(|line| line.step == step);
        there && (!world.set.is_empty() || world.acts.len() == 1 && step == Step::StartAgain)
    });
    session
}

/// The person switches something while a repair is about it. That stays, the
/// rest goes back, and nothing is saved.
#[test]
fn what_the_person_switches_meanwhile_stays() {
    // Streaming, off: nothing turns it on again.
    let pc = StandIn::new(healthy());
    pc.0.lock().freezes = Box::new(|_| true);
    let session = in_the_middle(&pc, Problem::Picture, Step::LowerQuality);
    pc.0.lock().facts.stream = Stream::Off;
    pc.0.lock().held = false;
    let view = settled(&session);
    assert_eq!(title(&view), "Streaming is off");
    assert_eq!(advice(&view).button, Button::Again);
    {
        let world = pc.0.lock();
        assert_eq!(world.facts.stream, Stream::Off);
        assert_eq!(world.facts.bitrate_bps, 20_000_000);
        assert!(world.saved.is_empty());
    }

    // Another mode, which ends it at once.
    let pc = StandIn::new(no_second_screen());
    pc.0.lock().starts = Box::new(|_| false);
    let session = in_the_middle(&pc, Problem::SecondScreen, Step::StartAgain);
    let since = {
        let mut world = pc.0.lock();
        world.facts.mode = Mode::Mirror;
        world.held = false;
        world.now
    };
    let view = settled(&session);
    assert_eq!(title(&view), "Second screen isn't chosen");
    assert!(pc.0.lock().now < since + Duration::from_secs(2));
    assert_eq!(pc.0.lock().acts.len(), 1, "and starts nothing again");

    // Another size, and another quality, than the one on trial.
    let theirs = |pc: &StandIn, session: Session| {
        pc.0.lock().held = false;
        let view = settled(&session);
        assert_eq!(title(&view), "You changed something yourself");
        assert_eq!(view.kept, None, "{view:?}");
        assert!(pc.0.lock().saved.is_empty());
    };
    let pc = StandIn::new(no_second_screen());
    pc.0.lock().starts = Box::new(|_| false);
    let session = in_the_middle(&pc, Problem::SecondScreen, Step::SmallerSize);
    pc.0.lock().facts.second.size = Some((1366, 1024));
    theirs(&pc, session);
    assert_eq!(pc.0.lock().facts.second.size, Some((1366, 1024)));

    let pc = StandIn::new(Facts {
        target_fps: 120,
        ..healthy()
    });
    pc.0.lock().freezes = Box::new(|_| true);
    let session = in_the_middle(&pc, Problem::Picture, Step::LowerQuality);
    wait_until("both are lower", || pc.0.lock().set.len() == 2);
    pc.0.lock().facts.bitrate_bps = 30_000_000;
    theirs(&pc, session);
    assert_eq!(pc.0.lock().facts.bitrate_bps, 30_000_000);
    assert_eq!(pc.0.lock().facts.target_fps, 120, "that was the repair's");
}

/// Undo takes back what the repair did, not what the person did since.
#[test]
fn undo_leaves_what_the_person_set_since() {
    let pc = StandIn::new(healthy());
    pc.0.lock().freezes = Box::new(|facts| facts.bitrate_bps > 12_000_000);
    let session = start(&pc, Problem::Picture);
    assert!(done(&settled(&session)));
    pc.0.lock().facts.bitrate_bps = 30_000_000;
    session.answer(Answer::Undo);
    let view = settled(&session);
    assert_eq!(view.kept, None);
    assert_eq!(pc.0.lock().facts.bitrate_bps, 30_000_000);
    assert_eq!(pc.0.lock().saved, [Setting::Bitrate(10_000_000)]);
}

// ── The other graphics card ─────────────────────────────────────────────────

fn card() -> Card {
    Card {
        preference: Preference::HighPerformance,
        name: "Test graphics".into(),
    }
}

/// The restart is announced, and No goes on without it.
#[test]
fn the_other_card_waits_for_the_person() {
    let pc = StandIn::new(no_second_screen());
    {
        let mut world = pc.0.lock();
        world.starts = Box::new(|_| false);
        world.card = Some(card());
    }
    let session = start(&pc, Problem::SecondScreen);
    let asked = settled(&session);
    assert_eq!(asked.phase, Phase::Ask(Ask::Card(card())));
    session.answer(Answer::No);
    let view = settled(&session);
    assert!(matches!(view.phase, Phase::Failed { .. }), "{view:?}");
}

/// The same when the window couldn't restart the app.
#[test]
fn a_restart_that_did_not_happen_is_no_help() {
    let pc = StandIn::new(no_second_screen());
    {
        let mut world = pc.0.lock();
        world.starts = Box::new(|_| false);
        world.card = Some(card());
    }
    let session = start(&pc, Problem::SecondScreen);
    assert_eq!(settled(&session).phase, Phase::Ask(Ask::Card(card())));
    session.answer(Answer::Yes);
    session.answer(Answer::No);
    let view = settled(&session);
    assert!(matches!(view.phase, Phase::Failed { .. }), "{view:?}");
}

fn restarted(stage: ResumeStage) -> Resume {
    Resume {
        problem: Problem::SecondScreen,
        lines: vec![Line {
            step: Step::OtherCard,
            title: say("The other graphics card"),
            note: None,
            result: None,
        }],
        card: "Test graphics".into(),
        froze: false,
        before: Default::default(),
        stage,
    }
}

#[test]
fn after_the_restart_it_says_whether_the_card_helped() {
    for (starts, helped) in [(true, true), (false, false)] {
        // The failure on the card from before is still known.
        let pc = StandIn::new(no_second_screen());
        pc.0.lock().starts = Box::new(move |_| starts);
        let session = Session::resume(restarted(ResumeStage::Prove), pc.boxed(), || {});
        let view = settled(&session);
        if helped {
            assert!(title(&view).contains("second screen is back"), "{view:?}");
            assert!(view.ran);
            assert!(matches!(view.kept, Some(Kept::Card(_))), "{view:?}");
            session.answer(Answer::StillWrong);
            assert_eq!(settled(&session).phase, Phase::Ask(Ask::Sees));
            session.answer(Answer::Sees(Sees::Nothing));
            assert_eq!(settled(&session).phase, Phase::PutCardBack);
        } else {
            assert_eq!(view.phase, Phase::PutCardBack);
        }
    }
    // Windows kept the other card: whatever is seen now says nothing about it.
    let pc = StandIn::new(healthy());
    pc.0.lock().runs_on = Some("Other graphics".into());
    let session = Session::resume(restarted(ResumeStage::Prove), pc.boxed(), || {});
    let view = settled(&session);
    assert_eq!(view.phase, Phase::PutCardBack);
    assert_eq!(trail(&view), [(Step::OtherCard, Mark::Bad)]);
    let session = Session::resume(
        restarted(ResumeStage::Back),
        StandIn::new(healthy()).boxed(),
        || {},
    );
    assert!(matches!(settled(&session).phase, Phase::Failed { .. }));
}

// ── Stopping, and ending in the middle ──────────────────────────────────────

/// The engine while it tries the smaller size: time stands still from the
/// moment it is set.
fn trying_a_size() -> (StandIn, Session) {
    let pc = StandIn::new(no_second_screen());
    {
        let mut world = pc.0.lock();
        world.starts = Box::new(|_| false);
        world.holds = true;
    }
    let session = start(&pc, Problem::SecondScreen);
    wait_until("the size is never tried", || !pc.0.lock().set.is_empty());
    assert_eq!(pc.0.lock().facts.second.size, Some((2048, 1536)));
    (pc, session)
}

#[test]
fn stop_in_the_middle_puts_everything_back() {
    let (pc, mut session) = trying_a_size();
    session.stop();
    wait_until("Stop is not heard", || session.ended());
    let world = pc.0.lock();
    assert_eq!(world.facts.second.size, Some((2732, 2048)));
    assert!(world.saved.is_empty());
}

/// Closing the window or leaving the page is a Stop too.
#[test]
fn a_dropped_repair_puts_everything_back() {
    let (pc, session) = trying_a_size();
    drop(session);
    wait_until("the size stays changed", || {
        pc.0.lock().facts.second.size == Some((2732, 2048))
    });
    assert!(pc.0.lock().saved.is_empty());
}

#[test]
fn a_repair_that_fails_by_a_bug_puts_everything_back() {
    let (pc, session) = trying_a_size();
    pc.0.lock().panics = true;
    wait_until("the panic is not seen", || {
        matches!(session.view().phase, Phase::Failed { .. })
    });
    let world = pc.0.lock();
    assert_eq!(world.facts.second.size, Some((2732, 2048)));
    assert!(world.saved.is_empty());
}

/// The next repair waits until the one before it has put everything back.
#[test]
fn repairs_run_one_after_the_other() {
    let (pc, session) = trying_a_size();
    // Putting the size back takes a while.
    pc.0.lock().busy = true;
    let next = Session::start(
        Problem::SecondScreen,
        false,
        false,
        pc.boxed(),
        Some(session),
        || {},
    );
    std::thread::sleep(Duration::from_millis(200));
    assert!(next.view().lines.is_empty(), "it began: {:?}", next.view());
    {
        let mut world = pc.0.lock();
        world.starts = Box::new(|_| true);
        (world.held, world.holds, world.busy) = (false, false, false);
    }
    let view = settled(&next);
    assert_eq!(trail(&view).last(), Some(&(Step::StartAgain, Mark::Good)));
    assert_eq!(pc.0.lock().size_on, Some((2732, 2048)));
}

/// Windows doesn't take a setting back: that is named, never passed over.
#[test]
fn what_cannot_go_back_is_said() {
    let pc = StandIn::new(healthy());
    pc.0.lock().freezes = Box::new(|_| true);
    pc.0.lock().sticks_once = true;
    let session = start(&pc, Problem::Picture);
    let view = settled(&session);
    assert!(view.stuck, "{view:?}");
    assert_eq!(kept(&view), ["The picture quality is lower now"]);
    // It works the next time.
    session.answer(Answer::Undo);
    let undone = settled(&session);
    assert!(!undone.stuck && undone.kept.is_none(), "{undone:?}");
    assert_eq!(pc.0.lock().facts.bitrate_bps, 20_000_000);
}

// ── Words ───────────────────────────────────────────────────────────────────

/// Every sentence the engine can say is in the translation tables.
#[test]
fn every_sentence_has_a_translation_key() {
    let english: std::collections::BTreeMap<String, String> =
        serde_json::from_str(include_str!("../i18n/strings/en.json")).unwrap();
    let literal = regex::Regex::new(r#""([A-Z{][^"]*)""#).unwrap();
    let mut said = 0;
    for line in include_str!("run.rs").lines() {
        if ["info!", "error!", "Fix it"]
            .iter()
            .any(|log| line.contains(log))
        {
            continue;
        }
        for key in literal
            .captures_iter(line)
            .map(|found| found[1].to_string())
        {
            if ["Excellent", "Good", "Measuring", "{size}", "{} × {}"].contains(&key.as_str()) {
                continue;
            }
            said += 1;
            assert!(english.contains_key(&key), "en.json lacks {key:?}");
        }
    }
    assert!(said > 80, "only {said} sentences were found");
}

#[test]
fn linux_checks_discovery_and_never_attempts_windows_repairs() {
    for advertising in [false, true] {
        let pc = StandIn::new(Facts {
            linux: Some(LinuxDesktop {
                advertising,
                ..Default::default()
            }),
            ..blocked()
        });
        let view = settled(&start(&pc, Problem::Reach));
        let advice = advice(&view);
        let body = advice.body.english();
        // Discovery and the stream's way in are told apart: only a PC that
        // announces itself is sent to the firewall help.
        if advertising {
            assert_eq!(advice.button, Button::ConnectionCheck);
            assert!(body.contains("QR code") && body.contains("Check connection"));
            assert!(!body.contains("5353"), "{body}");
        } else {
            assert_eq!(advice.button, Button::Home);
            assert!(
                body.contains("5353") && !body.contains("firewall"),
                "{body}"
            );
        }
        let world = pc.0.lock();
        assert!(!world.acts.contains(&Act::ReadFirewall));
        assert_eq!(world.acts.contains(&Act::RestartStream), !advertising);
    }
}

#[test]
fn linux_checks_usbmuxd_and_the_portal_before_retrying() {
    let desktop = LinuxDesktop {
        wayland: true,
        ..Default::default()
    };
    let pc = StandIn::new(Facts {
        linux: Some(desktop),
        ipad: None,
        ..healthy()
    });
    let view = settled(&start(&pc, Problem::Cable));
    assert!(advice(&view).body.english().contains("usbmuxd"));
    let mut facts = healthy();
    facts.linux = Some(desktop);
    facts.second.status = VddStatus::Attaching;
    facts.second.proven = None;
    let pc = StandIn::new(facts);
    let view = settled(&start(&pc, Problem::SecondScreen));
    assert!(
        advice(&view).body.english().contains("New Virtual Output"),
        "{view:?}"
    );
    assert!(!pc.0.lock().acts.contains(&Act::StartSecondScreen));
}

#[test]
fn linux_retries_a_failed_second_screen_and_waits_for_the_ipad() {
    let pc = StandIn::new(Facts {
        linux: Some(LinuxDesktop {
            wayland: true,
            sharing_failed: true,
            ..Default::default()
        }),
        ..no_second_screen()
    });
    let view = settled(&start(&pc, Problem::SecondScreen));
    assert!(pc.0.lock().acts.contains(&Act::StartSecondScreen));
    assert!(done(&view), "{view:?}");
}
