use super::*;

fn with_file(test: impl FnOnce(&std::path::Path)) {
    let path = std::env::temp_dir()
        .join(format!(
            "eternal-hardware-{}-{}",
            std::process::id(),
            std::thread::current().name().unwrap().replace(':', "-")
        ))
        .join("dashboard.json");
    assert!(!path.exists());
    test(&path);
    std::fs::remove_file(&path).unwrap();
    std::fs::remove_dir(path.parent().unwrap()).unwrap();
}

#[test]
fn no_sampling_before_opt_in_and_no_repeat_after_an_interrupted_offer() {
    with_file(|path| {
        let mut app = Dashboard::from_path(Some(path.to_owned()));
        app.offer_once(false);
        assert!(!path.exists());
        app.offer_once(true);
        assert!(app.offer == Offer::Showing);
        app.window(&egui::Context::default());
        assert!(app.worker.is_none());
        drop(app);
        let mut again = Dashboard::from_path(Some(path.to_owned()));
        again.offer_once(true);
        assert!(again.offer == Offer::Done);
        assert!(!again.saved.enabled);
    });
}

#[test]
fn the_dashboard_waits_for_a_visible_home_with_no_other_question() {
    with_file(|path| {
        let mut app = Dashboard::from_path(Some(path.to_owned()));
        let ctx = egui::Context::default();
        crate::gui::theme::install(&ctx, crate::i18n::Lang::En);
        let mut draw = |minimized, can_offer| {
            let mut input = egui::RawInput::default();
            input
                .viewports
                .entry(egui::ViewportId::ROOT)
                .or_default()
                .minimized = Some(minimized);
            let mut offered = false;
            ctx.run_ui(input, |ui| {
                offered = app.home(ui, can_offer);
            })
            .drop_without_applying_deltas();
            offered
        };
        assert!(!draw(true, true), "in the tray");
        assert!(!draw(false, false), "the tour still has a question");
        assert!(!path.exists());
        assert!(draw(false, true), "the first clear opportunity");
        assert!(draw(false, true), "still on screen");
        assert!(path.exists());
        assert!(!draw(false, false), "the device disconnected");
        assert!(!draw(false, true), "no second invitation");
        assert!(!app.saved.enabled);
        assert!(app.worker.is_none());
    });
}

#[test]
fn changes_from_home_persist_and_reset_does_not_ask_again() {
    with_file(|path| {
        let open = || Dashboard::from_path(Some(path.to_owned()));
        let mut app = open();
        app.choose(true);
        assert!(open().saved.enabled);
        app.saved.preferences.overlay = true;
        app.saved.preferences.interval_ms = 2400;
        app.dirty = Some(Instant::now());
        app.shutdown();
        let mut app = open();
        assert_eq!(app.saved.preferences.interval_ms, 2400);
        assert!(app.saved.preferences.overlay);
        app.choose(false);
        app.saved.preferences = Preferences::default();
        app.persist();
        let mut again = open();
        again.offer_once(true);
        assert!(again.offer == Offer::Done && !again.saved.enabled);
    });
}

#[test]
fn only_an_overlay_can_block_its_own_mouse_input() {
    let mut prefs = Preferences {
        overlay: true,
        locked: true,
        ..Default::default()
    };
    let spec = window_spec(&prefs);
    assert_eq!(spec.mouse_passthrough, Some(true));
    assert_eq!(spec.decorations, Some(false));
    assert_eq!(spec.window_level, Some(egui::WindowLevel::AlwaysOnTop));
    prefs.overlay = false;
    let full = window_spec(&prefs);
    assert_eq!(full.mouse_passthrough, Some(false));
    assert_eq!(full.decorations, Some(true));
    assert_eq!(full.window_level, Some(egui::WindowLevel::Normal));
}

#[test]
fn only_a_frame_change_reapplies_the_requested_client_size() {
    for scale in [0.75, 1.0, 1.5, 2.0] {
        let mut prefs = Preferences {
            overlay: true,
            scale,
            ..Preferences::default()
        };
        let spec = window_spec(&prefs);
        assert_eq!(
            transition_size(Some(false), &prefs, &spec),
            Some(vec2(420., 175.) * scale)
        );
        assert_eq!(transition_size(None, &prefs, &spec), None);
        assert_eq!(transition_size(Some(true), &prefs, &spec), None);
        prefs.overlay = false;
        let size = vec2(624., 421.);
        let spec = window_spec(&prefs).with_inner_size(size);
        assert_eq!(transition_size(Some(true), &prefs, &spec), Some(size));
        assert_eq!(transition_size(Some(false), &prefs, &spec), None);
    }
}

#[test]
fn a_bad_settings_file_leaves_the_host_alone_and_readings_off() {
    with_file(|path| {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"{").unwrap();
        let mut app = Dashboard::from_path(Some(path.to_owned()));
        app.offer_once(true);
        assert!(app.offer == Offer::Done && !app.saved.enabled);
        assert_eq!(std::fs::read(path).unwrap(), b"{");
    });
}

#[test]
fn turning_it_off_discards_the_worker_and_live_data() {
    with_file(|path| {
        let mut app = Dashboard::from_path(Some(path.to_owned()));
        app.saved.preferences.sources = Sources {
            native: false,
            gpu_sensors: false,
            hwinfo: false,
            rtss: false,
            stream: false,
        };
        app.choose(true);
        app.sample(Instant::now(), &egui::Context::default());
        assert!(app.worker.is_some());
        app.sample.warnings.push(sensors::Warning::Unavailable);
        app.choose(false);
        assert!(app.worker.is_none());
        assert!(app.sample.warnings.is_empty());
    });
}

#[test]
fn repaints_do_not_postpone_sampling_or_queue_duplicate_requests() {
    let mut app = Dashboard::from_path(None);
    let ctx = egui::Context::default();
    let start = app.next;
    let (requests, commands) = mpsc::channel();
    let (results, replies) = mpsc::channel();
    app.worker = Some(Worker {
        requests,
        replies,
        pending: false,
    });
    app.saved.preferences.interval_ms = 500;
    app.sample(start, &ctx);
    assert_eq!(commands.try_recv().unwrap(), Sources::default());
    results.send(Sample::default()).unwrap();
    for ms in [200, 400, 499] {
        app.sample(start + Duration::from_millis(ms), &ctx);
        assert_eq!(commands.try_recv(), Err(TryRecvError::Empty));
    }
    app.sample(start + Duration::from_millis(500), &ctx);
    assert_eq!(commands.try_recv().unwrap(), Sources::default());
    app.sample(start + Duration::from_secs(3), &ctx);
    assert_eq!(commands.try_recv(), Err(TryRecvError::Empty));
}
