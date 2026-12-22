use std::time::Instant;

use super::stand_in::{healthy, StandIn};
use super::*;

/// The engine waits for the person, or its thread is over.
fn settled(session: &Session) -> View {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let ended = session.ended();
        let view = session.view();
        if ended || view.phase != Phase::Checking {
            return view;
        }
        assert!(Instant::now() < deadline, "still checking: {view:?}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// The view once it is another one than `before`.
fn after(session: &Session, before: &View) -> View {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let view = settled(session);
        if view != *before {
            return view;
        }
        assert!(Instant::now() < deadline, "nothing changed: {view:?}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn start(pc: &StandIn, problem: Problem) -> Session {
    Session::start(problem, false, pc.boxed(), None, || {})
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
    facts.second.proven = false;
    facts.second.failure = Some("attach_timeout");
    facts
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
    let view = after(&session, &asked);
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
    assert!(matches!(view.kept, Some(Kept::Change(_))));

    // Undo asks Windows too, so it is announced as well.
    session.answer(Answer::Undo);
    let asked = after(&session, &view);
    assert_eq!(asked.phase, Phase::Ask(Ask::Permission));
    session.answer(Answer::Yes);
    let undone = after(&session, &asked);
    assert_eq!(undone.kept, None);
    assert_eq!(pc.0.lock().facts.firewall, Firewall::BlocksApp(9876));
}

#[test]
fn a_button_that_said_so_leads_straight_to_windows_question() {
    let pc = StandIn::new(blocked());
    let session = Session::start(Problem::Reach, true, pc.boxed(), None, || {});
    assert!(done(&settled(&session)));
}

/// No to Windows, or a change Windows didn't take: nothing is different.
#[test]
fn when_windows_says_no_nothing_changes() {
    for refused in [Refused::Declined, Refused::Failed] {
        let pc = StandIn::new(blocked());
        pc.0.lock().refuses = Some(refused);
        let session = Session::start(Problem::Reach, true, pc.boxed(), None, || {});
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
    after(&session, &view);
    assert_eq!(pc.0.lock().facts.stream, Stream::Off);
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
                port: Some(("Another program is in the way".into(), "Quit it.".into())),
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
        cabled_ipads: 1,
        ..healthy()
    }
}

#[test]
fn the_cable_works_once_its_app_is_installed_and_open() {
    let pc = StandIn::new(cabled());
    // An iPad that waits on a cable needs the cable, whatever was clicked.
    let session = start(&pc, Problem::Reach);
    let asked = settled(&session);
    assert_eq!(asked.phase, Phase::Ask(Ask::Store));
    assert_eq!(asked.problem, Problem::Cable);
    assert!(
        pc.0.lock().acts.is_empty(),
        "the Store waits for the button"
    );
    session.answer(Answer::Yes);
    let view = after(&session, &asked);
    assert!(done(&view), "{view:?}");
    assert_eq!(
        pc.0.lock().acts,
        [Act::OpenStore, Act::OpenAppleDevices],
        "it opens the page and the app, and installs nothing"
    );
    assert_eq!(view.kept, None);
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
    // Apple Devices never answers.
    let pc = StandIn::new(Facts {
        apple_devices: true,
        ..cabled()
    });
    pc.0.lock().opens = None;
    let view = settled(&start(&pc, Problem::Cable));
    assert_eq!(view.lines.last().unwrap().step, Step::AppleDevices);
    advice(&view);
    // The service is there, but the iPad doesn't trust this PC.
    let pc = StandIn::new(Facts {
        apple_service: true,
        ..cabled()
    });
    let view = settled(&start(&pc, Problem::Cable));
    assert_eq!(view.lines.last().unwrap().step, Step::OnCable);
    assert!(advice(&view).body.english().contains("Trust"));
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
    after(&session, &view);
    let own = Setting::Size((2732, 2048));
    assert_eq!(pc.0.lock().saved, [smaller, own]);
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

#[test]
fn a_picture_that_is_smooth_after_a_restart_needs_nothing_else() {
    let pc = StandIn::new(healthy());
    let view = settled(&start(&pc, Problem::Picture));
    assert!(done(&view), "{view:?}");
    assert_eq!(trail(&view).last(), Some(&(Step::Restart, Mark::Good)));
    assert!(pc.0.lock().saved.is_empty());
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
    let view = after(&session, &view);
    assert!(matches!(view.phase, Phase::Failed { .. }), "{view:?}");
    assert_eq!(pc.0.lock().facts.encoder_choice, None);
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

/// "It's still not right" goes on with the next thing, not back to the
/// start.
#[test]
fn still_wrong_tries_the_next_thing() {
    let pc = StandIn::new(healthy());
    let session = start(&pc, Problem::Picture);
    let first = settled(&session);
    session.answer(Answer::StillWrong);
    let second = after(&session, &first);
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

/// A weak connection is the answer when nothing on the PC helped.
#[test]
fn a_weak_connection_is_named_when_nothing_helped() {
    let mut facts = healthy();
    facts.ipad.as_mut().unwrap().link = Some((10_000, 0, 0, 2_000));
    let pc = StandIn::new(facts);
    pc.0.lock().freezes = Box::new(|_| true);
    let view = settled(&start(&pc, Problem::Picture));
    assert!(advice(&view).title.english().contains("weak"));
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
    let view = after(&session, &asked);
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
    let asked = settled(&session);
    session.answer(Answer::Yes);
    session.answer(Answer::No);
    let view = after(&session, &asked);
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
        before: Default::default(),
        stage,
    }
}

#[test]
fn after_the_restart_it_says_whether_the_card_helped() {
    for (starts, helped) in [(true, true), (false, false)] {
        let mut facts = no_second_screen();
        if starts {
            facts = healthy();
        }
        let session = Session::resume(
            restarted(ResumeStage::Prove),
            StandIn::new(facts).boxed(),
            || {},
        );
        let view = settled(&session);
        if helped {
            assert!(matches!(view.kept, Some(Kept::Card(_))), "{view:?}");
            session.answer(Answer::StillWrong);
            assert_eq!(after(&session, &view).phase, Phase::PutCardBack);
        } else {
            assert_eq!(view.phase, Phase::PutCardBack);
        }
    }
    let session = Session::resume(
        restarted(ResumeStage::Back),
        StandIn::new(healthy()).boxed(),
        || {},
    );
    assert!(matches!(settled(&session).phase, Phase::Failed { .. }));
}

// ── Stopping, and ending in the middle ──────────────────────────────────────

/// Holds the engine while it tries the smaller size.
fn trying_a_size() -> (StandIn, Session) {
    let pc = StandIn::new(no_second_screen());
    pc.0.lock().starts = Box::new(|_| false);
    let session = start(&pc, Problem::SecondScreen);
    // Time stands still from the moment the size is set.
    wait_until("the size is never tried", || {
        let mut world = pc.0.lock();
        world.held = !world.set.is_empty();
        world.held || session.ended()
    });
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
    {
        let mut world = pc.0.lock();
        world.starts = Box::new(|facts| facts.second.size == Some((2732, 2048)));
        world.held = false;
    }
    let next = Session::start(
        Problem::SecondScreen,
        false,
        pc.boxed(),
        Some(session),
        || {},
    );
    let view = settled(&next);
    assert_eq!(trail(&view).last(), Some(&(Step::StartAgain, Mark::Good)));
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
