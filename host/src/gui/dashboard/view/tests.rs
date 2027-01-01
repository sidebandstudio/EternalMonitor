use super::tiles::{number, Trend};
use super::*;

fn reading(source: &'static str, label: &str, unit: &str, value: f64) -> Reading {
    Reading {
        id: format!("{source}/{label}"),
        label: label.into(),
        unit: unit.into(),
        value,
        source,
    }
}

fn sample() -> Sample {
    Sample {
        readings: vec![
            reading("Windows", "CPU load", "%", 37.4),
            reading("Windows", "Memory in use", "%", 61.0),
            reading("Windows", "GPU load", "%", 82.0),
            reading("HWiNFO", "CPU Package", "°C", 68.0),
            reading("HWiNFO", "GPU Temperature", "°C", 71.0),
            reading("HWiNFO", "CPU Package Power", "W", 88.6),
            reading("HWiNFO", "Vcore", "V", 1.236),
            reading(
                "HWiNFO",
                "Chassis fan with a very long name #1",
                "RPM",
                912.0,
            ),
            reading("RTSS", "Frame rate", "FPS", 143.7),
        ],
        warnings: Vec::new(),
    }
}

fn everything_on() -> Preferences {
    Preferences {
        sources: Sources {
            native: true,
            hwinfo: true,
            rtss: true,
            stream: false,
        },
        ..Default::default()
    }
}

fn labels(picks: &[Pick]) -> Vec<&str> {
    picks.iter().map(|pick| pick.label.as_str()).collect()
}

#[test]
fn preferences_come_back_as_saved_and_take_older_files() {
    let mut prefs = everything_on();
    prefs.window_readings = Some(vec![pick(&sample().readings[0])]);
    prefs.overlay_readings = Some(Vec::new());
    let saved = serde_json::to_string(&prefs).unwrap();
    assert_eq!(serde_json::from_str::<Preferences>(&saved).unwrap(), prefs);
    let older: Preferences = serde_json::from_str(r#"{"interval_ms":2000}"#).unwrap();
    let expected = Preferences {
        interval_ms: 2000,
        ..Default::default()
    };
    assert_eq!(older, expected);
}

#[test]
fn sanitize_brings_everything_into_range() {
    let one = pick(&sample().readings[0]);
    let nameless = Pick {
        id: String::new(),
        ..one.clone()
    };
    let mut prefs = Preferences {
        interval_ms: 1,
        opacity: 0.0,
        scale: f32::NAN,
        minutes: 90,
        window_readings: Some(vec![one.clone(), nameless, one.clone()]),
        ..Default::default()
    };
    prefs.sanitize();
    assert_eq!((prefs.interval_ms, prefs.opacity), (500, 0.35));
    assert_eq!((prefs.scale, prefs.minutes), (1.0, 5));
    assert_eq!(prefs.window_readings, Some(vec![one]));
    let mut usual = Preferences::default();
    usual.sanitize();
    assert_eq!(usual, Preferences::default());
}

#[test]
fn reset_keeps_what_may_be_read_and_the_mode() {
    let mut prefs = everything_on();
    prefs.overlay = true;
    prefs.locked = true;
    prefs.minutes = 5;
    prefs.overlay_readings = Some(Vec::new());
    prefs.reset();
    let expected = Preferences {
        overlay: true,
        ..everything_on()
    };
    assert_eq!(prefs, expected);
}

#[test]
fn what_people_look_for_comes_first() {
    let readings = sample().readings;
    let overlay = automatic(&readings, true);
    assert_eq!(
        labels(&overlay),
        [
            "Frame rate",
            "CPU load",
            "GPU load",
            "CPU Package",
            "GPU Temperature",
            "Memory in use"
        ]
    );
    let many: Vec<_> = (0..300)
        .map(|n| reading("HWiNFO", &format!("Sensor {n}"), "V", 1.0))
        .chain(readings)
        .collect();
    let window = automatic(&many, false);
    assert_eq!(window.len(), 12);
    assert_eq!(labels(&window)[..6], labels(&overlay));
}

#[test]
fn a_chosen_sensor_that_is_away_keeps_its_place_without_a_number() {
    let mut now = sample();
    let mut prefs = everything_on();
    prefs.window_readings = Some(vec![pick(&now.readings[3]), pick(&now.readings[0])]);
    now.readings.remove(3);
    let tiles = View::default().tiles(&prefs, &now, false);
    assert_eq!(tiles[0].label, "CPU Package");
    assert_eq!((tiles[0].value, tiles[1].value), (None, Some(37.4)));
    // Its source is off: that is no fault to show.
    prefs.sources.hwinfo = false;
    assert_eq!(View::default().tiles(&prefs, &now, false).len(), 1);
}

#[test]
fn trends_keep_five_minutes_and_break_where_nothing_was_read() {
    let mut view = View::default();
    let start = Instant::now();
    let at = |second| start + Duration::from_secs(second);
    for second in 0..400 {
        let mut now = sample();
        if (380..385).contains(&second) {
            now.readings.clear();
        }
        view.ingest_at(&now, at(second));
    }
    let series = &view.series["Windows/CPU load"];
    assert!(series.points.len() <= 301, "{}", series.points.len());
    let minute = Duration::from_secs(60);
    let trend = Trend::of(series, "%", at(399), minute).unwrap();
    assert_eq!(trend.bounds, (0.0, 100.0));
    assert_eq!(trend.run_lengths(), [41, 15]);
    // The PC slept, and nothing marks it.
    view.ingest_at(&sample(), at(430));
    let trend = Trend::of(&view.series["Windows/CPU load"], "%", at(430), minute).unwrap();
    assert_eq!(trend.run_lengths(), [10, 15, 1]);
    // A sensor that has gone is forgotten.
    view.ingest_at(&Sample::default(), at(431));
    view.ingest_at(&Sample::default(), at(900));
    assert!(view.series.is_empty());
}

#[test]
fn broken_and_doubled_values_never_reach_a_trend() {
    let mut view = View::default();
    let mut broken = sample();
    broken.readings[0].value = f64::INFINITY;
    broken.readings.push(broken.readings[1].clone());
    let now = Instant::now();
    view.ingest_at(&broken, now);
    let minute = Duration::from_secs(60);
    let cpu = &view.series["Windows/CPU load"];
    assert!(Trend::of(cpu, "%", now, minute).is_none());
    assert_eq!(view.series["Windows/Memory in use"].points.len(), 1);
    let tiles = view.tiles(&everything_on(), &broken, true);
    let cpu = tiles.iter().find(|tile| tile.label == "CPU load").unwrap();
    assert_eq!(cpu.value, None);
}

#[test]
fn a_steady_value_is_a_level_line_with_room_around_it() {
    let mut view = View::default();
    let now = Instant::now();
    view.ingest_at(&sample(), now);
    let series = &view.series["HWiNFO/GPU Temperature"];
    let trend = Trend::of(series, "°C", now, Duration::from_secs(60)).unwrap();
    assert!(trend.bounds.0 < 71.0 && trend.bounds.1 > 71.0);
}

#[test]
fn old_numbers_do_not_pass_for_current_ones() {
    let mut view = View::default();
    let now = Instant::now();
    let prefs = everything_on();
    assert!(!view.fresh(now, &prefs));
    view.ingest_at(&sample(), now);
    assert!(view.fresh(now + Duration::from_secs(4), &prefs));
    assert!(!view.fresh(now + Duration::from_secs(6), &prefs));
    let slow = Preferences {
        interval_ms: 5000,
        ..prefs
    };
    assert!(view.fresh(now + Duration::from_secs(14), &slow));
}

#[test]
fn a_trend_uses_the_time_collected_up_to_the_chosen_window() {
    let mut view = View::default();
    let now = Instant::now();
    let minute = Duration::from_secs(60);
    for (second, span) in [(0, 5), (2, 5), (9, 9), (54, 54), (60, 60), (62, 60)] {
        let at = now + Duration::from_secs(second);
        view.ingest_at(&sample(), at);
        let trend = Trend::of(&view.series["Windows/CPU load"], "%", at, minute).unwrap();
        assert_eq!(trend.span, Duration::from_secs(span));
    }
}

#[test]
fn a_reply_with_no_readable_values_is_not_live() {
    let mut view = View::default();
    let now = Instant::now();
    let prefs = Preferences::default();
    view.ingest_at(&sample(), now);
    assert!(view.fresh(now, &prefs));
    view.ingest_at(&Sample::default(), now);
    assert!(!view.fresh(now, &prefs));
    let mut broken = sample();
    broken.readings.iter_mut().for_each(|r| r.value = f64::NAN);
    view.ingest_at(&broken, now);
    assert!(!view.fresh(now, &prefs));
    view.ingest_at(&sample(), now);
    assert!(view.fresh(now, &prefs));
}

#[test]
fn built_in_names_and_warnings_follow_the_window_language() {
    use super::super::sensors::Warning;
    use crate::i18n::{activate, active, Lang};

    let before = active();
    let mut sample = sample();
    sample.readings[1].id = "windows/memory".into();
    sample.warnings.push(Warning::RtssClosed);
    let prefs = Preferences {
        window_readings: Some(vec![pick(&sample.readings[1])]),
        ..Preferences::default()
    };
    let view = View::default();
    activate(Lang::De);
    assert_eq!(
        view.tiles(&prefs, &sample, false)[0].label,
        "Arbeitsspeicher"
    );
    assert_eq!(display_name("rtss/fps", "Frame rate"), "Bildrate");
    assert_eq!(display_name("hwinfo/42", "Memory"), "Memory");
    assert_eq!(
        full::warnings(&sample),
        [tr("Open RTSS to see the frame rate.")]
    );
    assert_ne!(
        Warning::RtssClosed.text(),
        "Open RTSS to see the frame rate."
    );
    sample.readings.clear();
    activate(Lang::Es);
    assert_eq!(view.tiles(&prefs, &sample, false)[0].label, "Memoria");
    assert_eq!(
        full::warnings(&sample),
        [tr("Open RTSS to see the frame rate.")]
    );
    activate(before);
}

#[test]
fn numbers_fit_their_units() {
    assert_eq!(number(37.4, "%"), "37");
    assert_eq!(number(1.2361, "V"), "1.236");
    assert_eq!(number(88.64, "W"), "88.6");
    assert_eq!(number(-0.2, "°C"), "0");
    assert_eq!(number(-4.6, "°C"), "-5");
    assert_eq!(number(123.4, "A"), "123");
}

// The native UI harness is a macOS dev dependency. Keep the model tests on Windows too.
#[cfg(target_os = "macos")]
mod interaction {
    use super::*;
    use crate::i18n::Lang;
    use eframe::egui::{self, accesskit::Role, vec2, Vec2};
    use egui_kittest::kittest::Queryable;
    use egui_kittest::Harness;

    struct State {
        view: View,
        prefs: Preferences,
        sample: Sample,
    }

    /// The dashboard after a minute of `sample`.
    fn window(prefs: Preferences, sample: Sample, size: Vec2) -> Harness<'static, State> {
        let mut view = View::default();
        let now = Instant::now();
        if !sample.readings.is_empty() {
            for second in (0..60u64).rev() {
                let mut then = sample.clone();
                for (at, reading) in then.readings.iter_mut().enumerate() {
                    reading.value *= 1.0 + 0.05 * ((second * (at as u64 + 1)) as f64 / 9.0).sin();
                }
                view.ingest_at(&then, now - Duration::from_secs(second));
            }
            view.ingest_at(&sample, now);
        }
        let state = State {
            view,
            prefs,
            sample,
        };
        let mut fonts = false;
        let mut window = Harness::builder().with_size(size).wgpu().build_ui_state(
            move |ui, state: &mut State| {
                if !fonts {
                    theme::install(ui.ctx(), Lang::En);
                    fonts = true;
                    return;
                }
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE.fill(theme::CANVAS))
                    .show(ui, |ui| {
                        state.view.show(ui, &mut state.prefs, &state.sample);
                    });
            },
            state,
        );
        window.run_steps(4);
        window
    }

    fn press(window: &mut Harness<'_, State>, label: &str) {
        window.get_by_label(label).click();
        window.run_steps(6);
    }

    fn switch(window: &mut Harness<'_, State>, label: &str) {
        window.get_by_role_and_label(Role::CheckBox, label).click();
        window.run_steps(6);
    }

    /// Saves a picture where `DASHBOARD_PICTURES` says, to look at.
    fn picture(window: &mut Harness<'_, State>, name: &str) {
        if let Some(dir) = std::env::var_os("DASHBOARD_PICTURES") {
            let path = std::path::Path::new(&dir).join(format!("{name}.png"));
            window.render().unwrap().save(path).unwrap();
        }
    }

    #[test]
    fn the_windows_sources_fill_the_window_with_or_without_options() {
        let mut readings = sample();
        readings.readings.truncate(3);
        let mut app = window(Preferences::default(), readings, vec2(780.0, 540.0));
        app.get_by_label("CPU load: 37 %");
        picture(&mut app, "native");
        press(&mut app, "Dashboard options");
        app.get_by_label("GPU load: 82 %");
        picture(&mut app, "native-options");
    }

    #[test]
    fn the_window_shows_its_readings_at_every_size() {
        let sizes = [
            ("window", vec2(780.0, 540.0)),
            ("smallest", vec2(380.0, 260.0)),
            ("ipad", vec2(1210.0, 834.0)),
        ];
        for (name, size) in sizes {
            let mut window = window(everything_on(), sample(), size);
            window.get_by_label("CPU load: 37 %");
            window.get_by_label("Frame rate: 144 FPS");
            picture(&mut window, name);
            press(&mut window, "Dashboard options");
            window.get_by_label("Reset the dashboard");
            // Beside the readings where there is room for both.
            let both = window.query_by_label("CPU load: 37 %").is_some();
            assert_eq!(both, size.x >= 700.0, "{name}");
            picture(&mut window, &format!("{name}-options"));
            press(&mut window, "Close the options");
            window.get_by_label("CPU load: 37 %");
        }
    }

    #[test]
    fn choosing_and_ordering_changes_only_that_mode() {
        let mut window = window(everything_on(), sample(), vec2(780.0, 2400.0));
        press(&mut window, "Dashboard options");
        press(&mut window, "Hide: Frame rate");
        press(&mut window, "Move down: CPU load");
        let state = window.state();
        let picks = labels(state.prefs.window_readings.as_ref().unwrap()).join(", ");
        assert!(picks.starts_with("GPU load, CPU load, "), "{picks}");
        assert!(!picks.contains("Frame rate"));
        assert_eq!(state.prefs.overlay_readings, None);
        press(&mut window, "Show: Frame rate");
        let picks = window.state().prefs.window_readings.clone().unwrap();
        assert_eq!(labels(&picks).last(), Some(&"Frame rate"));
        press(&mut window, "Choose for me");
        assert_eq!(window.state().prefs.window_readings, None);
    }

    #[test]
    fn a_new_view_leaves_the_options_open() {
        let mut window = window(everything_on(), sample(), vec2(780.0, 2400.0));
        press(&mut window, "Dashboard options");
        switch(&mut window, "HWiNFO");
        assert!(!window.state().prefs.sources.hwinfo);
        window.state_mut().view = View::default();
        window.run_steps(2);
        window.get_by_label("Close the options");
    }

    #[test]
    fn the_overlay_moves_locks_and_goes_back() {
        let prefs = Preferences {
            overlay: true,
            ..everything_on()
        };
        let mut window = window(prefs, sample(), vec2(420.0, 175.0));
        window.get_by_label("CPU load: 37 %");
        picture(&mut window, "overlay");

        let start = egui::pos2(200.0, 100.0);
        window.drag_at(start);
        window.step();
        let moved = |window: &Harness<'_, State>| {
            let output = &window.output().viewport_output[&egui::ViewportId::ROOT];
            output.commands.contains(&egui::ViewportCommand::StartDrag)
        };
        assert!(moved(&window));
        window.drop_at(start);
        window.run_steps(2);

        press(
            &mut window,
            "Pass clicks through the overlay. Unlock it in EternalMonitor.",
        );
        assert!(window.state().prefs.locked);
        assert!(window.query_by_label("Restore dashboard window").is_none());
        picture(&mut window, "overlay-locked");
        window.drag_at(start);
        window.step();
        assert!(!moved(&window));
        window.drop_at(start);
        window.state_mut().prefs.locked = false;
        window.run_steps(2);
        press(&mut window, "Restore dashboard window");
        assert!(!window.state().prefs.overlay);
    }

    #[test]
    fn dragging_a_small_overlay_scrolls_the_readings_and_the_bar_still_moves_it() {
        let prefs = Preferences {
            overlay: true,
            ..everything_on()
        };
        let mut window = window(prefs, sample(), vec2(260.0, 112.0));
        let moved = |window: &Harness<'_, State>| {
            let output = &window.output().viewport_output[&egui::ViewportId::ROOT];
            output.commands.contains(&egui::ViewportCommand::StartDrag)
        };
        let title = "Frame rate: 144 FPS";
        let top = window.get_by_label(title).rect().top();
        let start = egui::pos2(80.0, 85.0);
        let end = egui::pos2(80.0, 55.0);
        window.hover_at(start);
        window.step();
        window.drag_at(start);
        window.step();
        assert!(!moved(&window));
        window.hover_at(end);
        window.step();
        assert!(!moved(&window));
        window.step();
        assert!(window.get_by_label(title).rect().top() < top - 10.0);
        window.drop_at(end);
        window.run_steps(2);

        let bar = egui::pos2(100.0, 18.0);
        window.hover_at(bar);
        window.step();
        window.drag_at(bar);
        window.step();
        assert!(moved(&window));
        window.drop_at(bar);
        window.step();
    }

    #[test]
    fn nothing_to_show_says_why() {
        let nothing = Preferences {
            sources: Sources {
                native: false,
                hwinfo: false,
                rtss: false,
                stream: false,
            },
            ..Default::default()
        };
        let size = vec2(780.0, 540.0);
        let mut off = window(nothing, Sample::default(), size);
        off.get_by_label("Nothing is being read");
        picture(&mut off, "nothing-on");
        switch(&mut off, "RTSS");
        assert!(off.state().prefs.sources.rtss);
        assert!(off.query_all_by_label("Waiting for readings").count() > 0);

        let mut failed = sample();
        failed.readings.truncate(1);
        let warning = super::super::super::sensors::Warning::Partial;
        failed.warnings = vec![warning; 2];
        let mut one = window(everything_on(), failed, size);
        assert_eq!(one.query_all_by_label(warning.text()).count(), 1);
        one.get_by_label("CPU load: 37 %");
        picture(&mut one, "warning");

        let none = Preferences {
            window_readings: Some(Vec::new()),
            ..everything_on()
        };
        let mut empty = window(none, sample(), size);
        press(&mut empty, "Choose readings");
        empty.get_by_label("Find a reading to add");
    }
}
