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
            gpu_sensors: true,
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
fn preset_choices_survive_restarts_without_saving_samples_or_changing_sources() {
    use style::{Color, Detail, Limit, Preset, Statistic};
    let first = pick(&sample().readings[0]);
    let mut prefs = Preferences {
        window_readings: Some(vec![first.clone()]),
        overlay_readings: Some(vec![first.clone()]),
        ..Default::default()
    };
    prefs.style.color = Color::Cyan;
    prefs.style.details.insert(
        first.id.clone(),
        Detail {
            alias: "Main".into(),
            statistic: Statistic::Maximum,
            limit: Some(Limit::new(false, "%")),
            ..Default::default()
        },
    );
    let balanced = prefs.style.clone();
    for preset in [Preset::Thermals, Preset::Gaming, Preset::Streaming] {
        prefs.select_preset(preset);
        assert!(prefs.style.details.is_empty());
        assert!(prefs.overlay_readings.is_none());
        assert_eq!(prefs.sources, Sources::default());
        assert_eq!(
            prefs.window_readings.as_deref(),
            Some(std::slice::from_ref(&first))
        );
        prefs.style.rows = preset == Preset::Gaming;
        prefs.style.columns = if preset == Preset::Streaming { 3 } else { 2 };
        if preset == Preset::Thermals {
            prefs.overlay_readings = Some(Vec::new());
        }
    }
    let json = serde_json::to_string(&prefs).unwrap();
    assert!(!json.contains("37.4"));
    let mut restored: Preferences = serde_json::from_str(&json).unwrap();
    restored.sanitize();
    assert_eq!(restored, prefs);
    restored.select_preset(Preset::Balanced);
    assert_eq!(restored.style, balanced);
    assert_eq!(
        restored.overlay_readings.as_deref(),
        Some(std::slice::from_ref(&first))
    );
    restored.select_preset(Preset::Streaming);
    assert_eq!(restored.style.columns, 3);
    restored.select_preset(Preset::Thermals);
    assert_eq!(restored.overlay_readings, Some(Vec::new()));
    restored.select_preset(Preset::Gaming);
    assert!(restored.style.rows);
    restored.select_preset(Preset::Gaming);
    assert!(restored.style.rows);
    assert_eq!(restored.other_presets.len(), 3);
    restored.reset();
    assert_eq!(restored, Preferences::default());
}

#[test]
fn older_picks_migrate_and_damaged_inactive_presets_cannot_override_an_active_one() {
    use style::Preset;
    let mut prefs: Preferences = serde_json::from_str(
        r#"{
        "style": {"preset":"gaming","rows":true},
        "overlay_readings":[{"id":"windows/cpu","label":"CPU","source":"Windows"}]
    }"#,
    )
    .unwrap();
    assert!(prefs.other_presets.is_empty());
    let mut extra = OverlayLayout::fresh(Preset::Balanced);
    extra.style.columns = 250;
    let item = pick(&sample().readings[0]);
    extra.readings = Some(vec![item.clone(), item.clone()]);
    prefs.other_presets = vec![extra.clone(), extra, OverlayLayout::fresh(Preset::Gaming)];
    prefs.sanitize();
    assert_eq!(prefs.other_presets.len(), 1);
    prefs.select_preset(Preset::Balanced);
    assert_eq!(prefs.style.columns, 4);
    assert_eq!(prefs.overlay_readings, Some(vec![item]));
    prefs.select_preset(Preset::Gaming);
    assert!(prefs.style.rows);
    assert_eq!(prefs.overlay_readings.unwrap()[0].id, "windows/cpu");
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
fn temperature_display_round_trips_limits_and_preserves_non_temperature_values() {
    use Temperature::*;
    for (c, f) in [
        (-40.0, -40.0),
        (0.0, 32.0),
        (37.0, 98.6),
        (80.0, 176.0),
        (100.0, 212.0),
    ] {
        assert!((Fahrenheit.display("°C", c) - f).abs() < 1e-9);
        assert!((Celsius.display("°F", f) - c).abs() < 1e-9);
        assert_eq!(Fahrenheit.to_source("°C", f), c);
        assert_eq!(Celsius.to_source("°F", c), f);
    }
    for units in [Automatic, Celsius, Fahrenheit] {
        assert_eq!(units.display("MHz", 100.0), 100.0);
        assert_eq!(units.unit("MHz"), "MHz");
        assert_eq!(units.to_source("V", 1.235), 1.235);
    }
    assert_eq!(Automatic.unit("°F"), "°F");
    assert_eq!(Automatic.unit("°C"), "°C");
    assert_eq!(Celsius.unit("°F"), "°C");
    assert_eq!(Fahrenheit.unit("°C"), "°F");
}

#[test]
fn temperature_charts_do_not_exaggerate_small_changes_or_hide_large_ones() {
    let now = Instant::now();
    let span = Duration::from_secs(60);
    for (unit, change) in [("°C", 1.0), ("°F", 1.8)] {
        let mut series = Series {
            unit: unit.into(),
            points: VecDeque::from([(now - Duration::from_secs(1), 30.0), (now, 30.0 + change)]),
        };
        let small = Trend::of(&series, unit, now, span).unwrap();
        assert!(small.bounds.1 - small.bounds.0 >= 10.0 * change);
        assert_eq!(small.low, 30.0);
        assert_eq!(small.high, 30.0 + change);
        series.points.push_back((now, 30.0 + 100.0 * change));
        let large = Trend::of(&series, unit, now, span).unwrap();
        assert!(large.bounds.0 < large.low && large.bounds.1 > large.high);
    }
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

#[test]
fn presets_select_only_available_metrics_and_separate_stream_and_game_frames() {
    use style::Preset;
    let mut sample = sample();
    let mut extra = |id: &str, label: &str, source, unit: &str| {
        let mut r = reading(source, label, unit, 16.0);
        r.id = id.into();
        sample.readings.push(r);
    };
    extra("stream/fps", "Stream FPS", "EternalMonitor", "FPS");
    extra("stream/bandwidth", "Bandwidth", "EternalMonitor", "Mbps");
    extra("stream/encode-ms", "Encode time", "EternalMonitor", "ms");
    extra("rtss/frame-ms", "Avg frame time", "RTSS", "ms");
    extra("windows/ram-used", "RAM used", "Windows", "GiB");
    extra("windows/vram", "VRAM used", "Windows", "GiB");
    sample.readings[1].id = "windows/memory".into();
    sample.readings[8].id = "rtss/fps".into();
    sample.readings.reverse();
    let mut prefs = everything_on();
    prefs.sources.stream = true;
    let sources = prefs.sources;
    let dashboard = prefs.suggested(&sample, false);
    assert!(!dashboard.iter().any(|p| p.id == "windows/ram-used"));
    assert_eq!(dashboard[0].id, "rtss/fps");
    prefs.style.preset = Preset::Gaming;
    let game = prefs.suggested(&sample, true);
    assert_eq!(game.len(), 8);
    assert_eq!(labels(&game)[..2], ["Frame rate", "Avg frame time"]);
    assert!(!game.iter().any(|p| p.id.starts_with("stream/")));
    assert!(game.iter().any(|p| p.id == "windows/ram-used"));
    prefs.style.preset = Preset::Streaming;
    let stream = prefs.suggested(&sample, true);
    assert_eq!(
        labels(&stream)[..3],
        ["Stream FPS", "Bandwidth", "Encode time"]
    );
    assert!(!stream.iter().any(|p| p.id.starts_with("rtss/")));
    prefs.style.preset = Preset::Thermals;
    let cooling = prefs.suggested(&sample, true);
    assert_eq!(cooling.len(), 4);
    assert!(cooling.iter().all(|p| p.source == "HWiNFO"));
    assert_eq!(prefs.suggested(&sample, false), dashboard);
    assert_eq!(prefs.sources, sources);
    for preset in Preset::ALL {
        assert!(preset.picks(&[]).is_empty());
    }
}

#[test]
fn per_card_load_and_vram_are_selectable_without_repeating_the_system_totals() {
    let mut sample = Sample::default();
    for (id, name, unit) in [
        ("card/a/load", "First", "%"),
        ("card/a/vram", "First", "GiB"),
        ("card/b/load", "Second", "%"),
        ("gpu", "GPU", "%"),
        ("vram", "VRAM used", "GiB"),
    ] {
        let mut r = reading("Windows", name, unit, 3.0);
        r.id = format!("windows/{id}");
        sample.readings.push(r);
    }
    for overlay in [false, true] {
        let shown = automatic(&sample.readings, overlay);
        assert_eq!(shown.len(), 2);
        assert_eq!(shown[0].id, "windows/gpu");
        assert_eq!(shown[1].id, "windows/vram");
    }
    let mut prefs = Preferences {
        overlay_readings: Some(sample.readings.iter().take(3).map(pick).collect()),
        ..Preferences::default()
    };
    let view = View::default();
    let shown = view.tiles(&prefs, &sample, true);
    assert_eq!(shown[0].label, "GPU · First");
    assert_eq!(shown[1].label, format!("{} · First", tr("VRAM used")));
    assert_eq!(shown[2].label, "GPU · Second");
    prefs.sources.gpu_sensors = false;
    assert!(view.tiles(&prefs, &sample, true).is_empty());
}

#[test]
fn the_windows_thermal_controls_do_not_confuse_power_with_load() {
    use style::Preset;
    let mut sample = sample();
    sample.readings.truncate(3);
    for (kind, unit) in [
        ("power", "%"),
        ("temp", "°C"),
        ("clock", "MHz"),
        ("fan", "RPM"),
    ] {
        let mut r = reading("Windows", "GPU", unit, 42.0);
        r.id = format!("windows/card/a/{kind}");
        sample.readings.insert(0, r);
    }
    let gaming = Preset::Gaming.picks(&sample.readings);
    assert_eq!(gaming[0].id, "Windows/GPU load");
    assert_eq!(gaming[1].id, "windows/card/a/temp");
    let cooling = Preset::Thermals.picks(&sample.readings);
    assert_eq!(cooling.len(), 3);
    assert!(cooling.iter().any(|r| r.id.ends_with("/power")));
    assert!(cooling.iter().all(|r| !r.id.ends_with("/clock")));
    let mut prefs = Preferences {
        overlay_readings: Some(gaming),
        ..Default::default()
    };
    let view = View::default();
    let shown = view.tiles(&prefs, &sample, true);
    assert_eq!(shown[1].label, format!("{} · GPU", tr("GPU temp")));
    assert_eq!(shown[1].decimals, Some(1));
    prefs.sources.gpu_sensors = false;
    let basic = view.tiles(&prefs, &sample, true);
    assert!(basic.iter().any(|t| t.id == "Windows/GPU load"));
    assert!(basic.iter().all(|t| !t.id.starts_with("windows/card/")));
    prefs.sources.native = false;
    assert!(view.tiles(&prefs, &sample, true).is_empty());
}

#[test]
fn a_unit_change_starts_a_new_chart_and_never_triggers_the_old_limit() {
    let mut sample = sample();
    let mut prefs = everything_on();
    let mut view = View::default();
    view.ingest(&sample);
    let id = sample.readings[3].id.clone();
    let mut limit = style::Limit {
        below: false,
        value: 65.0,
        unit: "°C".into(),
    };
    assert!(limit.reached(Some(68.0), "°C"));
    assert!(!limit.reached(None, "°C"));
    assert!(!limit.reached(Some(65.0), "°C"));
    assert!(!limit.reached(Some(150.0), "°F"));
    limit.below = true;
    assert!(limit.reached(Some(60.0), "°C"));
    sample.readings[3].unit = "°F".into();
    sample.readings[3].value = 150.0;
    view.ingest(&sample);
    assert_eq!(view.series[&id].points.len(), 1);
    prefs.style.details.insert(
        id.clone(),
        style::Detail {
            alias: "Package".into(),
            hide_graph: true,
            limit: Some(limit),
            ..Default::default()
        },
    );
    prefs.style.columns = 2;
    prefs.style.rows = true;
    prefs.style.graphs = Some(false);
    let saved = serde_json::to_string(&prefs).unwrap();
    let mut prefs: Preferences = serde_json::from_str(&saved).unwrap();
    prefs.sanitize();
    assert_eq!(prefs.style.columns, 2);
    assert!(prefs.style.rows && !prefs.overlay_graphs() && prefs.graphs);
    assert!(prefs.style.details[&id].hide_graph);
    let name = |overlay| {
        view.tiles(&prefs, &sample, overlay)
            .into_iter()
            .find(|t| t.id == id)
            .unwrap()
            .label
    };
    assert_eq!(name(true), "Package");
    assert_eq!(name(false), "CPU Package");
}

#[test]
fn overlay_summaries_use_the_chart_span_and_require_a_current_sample() {
    use style::Statistic::*;
    let mut view = View::default();
    let start = Instant::now();
    let mut now = sample();
    now.readings.truncate(1);
    let id = now.readings[0].id.clone();
    let chosen = vec![pick(&now.readings[0])];
    let mut prefs = Preferences {
        window_readings: Some(chosen.clone()),
        overlay_readings: Some(chosen),
        ..Default::default()
    };
    for (s, value) in [
        (0, 90.0),
        (15, 10.0),
        (27, f64::NAN),
        (60, 40.0),
        (75, 25.0),
    ] {
        now.readings[0].value = value;
        view.ingest_at(&now, start + Duration::from_secs(s));
    }
    for (statistic, expected) in [
        (Latest, 25.0),
        (Minimum, 10.0),
        (Average, 25.0),
        (Maximum, 40.0),
    ] {
        prefs.style.details.entry(id.clone()).or_default().statistic = statistic;
        let shown = view.tiles(&prefs, &now, true);
        assert_eq!(shown[0].value, Some(expected));
        assert_eq!(shown[0].label, statistic.label("CPU load"));
        let live = view.tiles(&prefs, &now, false);
        assert_eq!(live[0].value, Some(25.0));
        assert_eq!(live[0].label, "CPU load");
    }
    prefs.minutes = 5;
    assert_eq!(view.tiles(&prefs, &now, true)[0].value, Some(90.0));
    now.readings.clear();
    view.ingest_at(&now, start + Duration::from_secs(76));
    assert!(view.tiles(&prefs, &now, true)[0].value.is_none());
    assert_eq!(
        Average.summarize([f64::NAN, f64::INFINITY].into_iter()),
        None
    );
}

#[test]
fn compact_rows_and_column_caps_get_room_at_each_scale() {
    let mut prefs = Preferences::default();
    assert_eq!(prefs.overlay_size(), eframe::egui::vec2(420.0, 175.0));
    prefs.style.rows = true;
    prefs.style.columns = 1;
    let size = prefs.overlay_size();
    assert!(size.x < 420.0 && size.y >= 6.0 * 33.0 + 46.0);
    prefs.style.columns = 250;
    let mut detail = style::Detail {
        alias: "a\n".repeat(90),
        ..Default::default()
    };
    detail.limit = Some(style::Limit {
        below: false,
        value: f64::NAN,
        unit: "W".into(),
    });
    prefs.style.details.insert("test".into(), detail);
    prefs.sanitize();
    assert!(prefs.style.columns <= 4);
    let clean = &prefs.style.details["test"];
    assert_eq!(clean.alias, "a".repeat(32));
    assert!(clean.limit.is_none());
    prefs.reset();
    assert_eq!(prefs.style, style::Style::default());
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
    fn four_counters_use_two_chart_rows_but_fit_in_a_short_window() {
        let mut readings = sample();
        readings.readings.truncate(3);
        readings
            .readings
            .push(reading("Windows", "VRAM", "GiB", 4.0));
        for (height, rows) in [(540.0, 2), (260.0, 1)] {
            let mut app = window(
                Preferences::default(),
                readings.clone(),
                vec2(780.0, height),
            );
            let first = app.get_by_label("CPU load: 37 %").rect();
            let last = app.get_by_label("VRAM: 4.0 GiB").rect();
            if rows == 2 {
                assert!(last.top() > first.bottom());
                picture(&mut app, "native-four");
            } else {
                assert_eq!(first.top(), last.top());
            }
            assert!(last.bottom() <= height);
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
    fn the_gear_opens_a_live_overlay_preview_and_changes_only_the_overlay() {
        let prefs = Preferences {
            overlay: true,
            ..everything_on()
        };
        let mut app = window(prefs, sample(), vec2(780.0, 1080.0));
        press(&mut app, "Overlay options");
        assert!(!app.state().prefs.overlay);
        app.get_by_label("Overlay preview");
        picture(&mut app, "overlay-options");
        switch(&mut app, "Compact rows");
        switch(&mut app, "Show graphs");
        assert!(app.state().prefs.style.rows);
        assert!(app.state().prefs.graphs && !app.state().prefs.overlay_graphs());
        press(&mut app, "Edit reading: CPU load");
        picture(&mut app, "overlay-edit");
        press(&mut app, "Hide: Frame rate");
        let prefs = &app.state().prefs;
        assert!(prefs.window_readings.is_none());
        assert!(!labels(prefs.overlay_readings.as_ref().unwrap()).contains(&"Frame rate"));
    }

    #[test]
    fn the_preset_picker_stays_after_edits_and_reset_only_affects_this_preset() {
        use style::Preset;

        let mut prefs = everything_on();
        prefs.overlay = true;
        let mut app = window(prefs, sample(), vec2(780.0, 1550.0));
        let choose = |app: &mut Harness<'_, State>, name: &str| {
            app.get_by_role_and_label(Role::ComboBox, "Preset").click();
            app.run_steps(5);
            press(app, name);
        };
        press(&mut app, "Overlay options");
        switch(&mut app, "Compact rows");
        press(&mut app, "Hide: CPU load");
        let balanced = app.state().prefs.overlay_readings.clone().unwrap();
        choose(&mut app, "Cooling");
        assert_eq!(app.state().prefs.style.preset, Preset::Thermals);
        assert!(app.state().prefs.overlay_readings.is_none());
        assert!(!app.state().prefs.style.rows);
        switch(&mut app, "Show graphs");
        press(&mut app, "Hide: CPU Package");
        let cooling = app.state().prefs.overlay_readings.clone().unwrap();
        choose(&mut app, "Balanced");
        let prefs = &app.state().prefs;
        assert_eq!(prefs.overlay_readings.as_ref(), Some(&balanced));
        assert!(prefs.style.rows && prefs.overlay_graphs());
        press(&mut app, "Reset this preset");
        assert!(app.state().prefs.overlay_readings.is_none());
        assert!(!app.state().prefs.style.rows);
        choose(&mut app, "Cooling");
        let prefs = &app.state().prefs;
        assert_eq!(prefs.overlay_readings.as_ref(), Some(&cooling));
        assert!(!prefs.overlay_graphs());
        assert!(prefs.window_readings.is_none() && prefs.graphs);
        assert_eq!(prefs.sources, everything_on().sources);
        picture(&mut app, "overlay-custom-preset");
    }

    #[test]
    fn a_reading_can_show_its_own_statistic_and_replace_an_incompatible_limit() {
        let mut prefs = Preferences {
            overlay: true,
            ..everything_on()
        };
        let id = "Windows/CPU load";
        prefs.style.details.insert(
            id.into(),
            style::Detail {
                limit: Some(style::Limit::new(false, "°C")),
                ..Default::default()
            },
        );
        let mut app = window(prefs, sample(), vec2(840.0, 1380.0));
        press(&mut app, "Overlay options");
        press(&mut app, "Edit reading: CPU load");
        app.get_by_label("Unit changed. Set a new limit.");
        for (label, option) in [
            ("Value shown", "Maximum"),
            ("Decimal places", "1"),
            ("Highlight", "Greater than"),
        ] {
            app.get_by_role_and_label(Role::ComboBox, label).click();
            app.run_steps(5);
            press(&mut app, option);
        }
        app.get_by_label("Last 1 min");
        assert!(app
            .query_by_label("Unit changed. Set a new limit.")
            .is_none());
        let chosen = &app.state().prefs.style.details[id];
        assert_eq!(chosen.statistic, style::Statistic::Maximum);
        assert_eq!(chosen.limit, Some(style::Limit::new(false, "%")));
        assert_ne!(chosen.limit.as_ref().unwrap().value, 37.4);
        assert_eq!(chosen.decimals, Some(1));
        app.get_by_label("Max · CPU load: 39.3 %");
        picture(&mut app, "overlay-statistic");
    }

    #[test]
    fn switching_to_fahrenheit_keeps_the_limit_history_and_accessible_warning() {
        let mut prefs = everything_on();
        prefs.overlay = true;
        let data = sample();
        let id = data.readings[3].id.clone();
        let limit = style::Limit {
            below: false,
            value: 65.0,
            unit: "°C".into(),
        };
        prefs.style.details.insert(
            id.clone(),
            style::Detail {
                limit: Some(limit.clone()),
                decimals: Some(1),
                ..Default::default()
            },
        );
        let mut app = window(prefs, data, vec2(860.0, 2050.0));
        app.get_by_label("CPU Package · Outside limit: 68.0 °C");
        press(&mut app, "Overlay options");
        app.get_by_role_and_label(Role::ComboBox, "Temperature unit")
            .click();
        app.run_steps(5);
        press(&mut app, "°F");
        app.get_by_label("CPU Package · Outside limit: 154.4 °F");
        press(&mut app, "Edit reading: CPU Package");
        app.get_by_label("CPU Package · Outside limit: 154.4 °F");
        assert!(app
            .query_by_label("Unit changed. Set a new limit.")
            .is_none());
        assert_eq!(app.state().view.series[&id].unit, "°C");
        assert_eq!(
            app.state().prefs.style.details[&id].limit.as_ref(),
            Some(&limit)
        );
        assert_eq!(app.state().prefs.temperature, Temperature::Fahrenheit);
        picture(&mut app, "overlay-fahrenheit");
    }

    #[test]
    fn limits_change_the_reading_visually_and_for_a_screen_reader() {
        let mut prefs = Preferences {
            overlay: true,
            ..everything_on()
        };
        prefs.style.color = style::Color::Cyan;
        prefs.style.rows = true;
        prefs.style.details.insert(
            "Windows/GPU load".into(),
            style::Detail {
                alias: "Graphics".into(),
                hide_graph: false,
                limit: Some(style::Limit {
                    below: false,
                    value: 80.0,
                    unit: "%".into(),
                }),
                ..Default::default()
            },
        );
        let mut app = window(prefs, sample(), vec2(420.0, 156.0));
        app.get_by_label("Graphics · Outside limit: 82 %");
        picture(&mut app, "overlay-rows");
        app.state_mut().view.last = Some(Instant::now() - Duration::from_secs(60));
        app.run_steps(4);
        app.get_by_label("Graphics: 82 %");
        assert!(app
            .query_by_label("Graphics · Outside limit: 82 %")
            .is_none());
    }

    #[test]
    fn a_sub_percent_power_sample_is_not_rounded_down_to_zero() {
        let mut source = sample();
        source.readings.truncate(1);
        source.readings[0].id = "windows/card/test/power".into();
        source.readings[0].label = "Radeon".into();
        source.readings[0].value = 0.4;
        let prefs = Preferences {
            overlay: true,
            ..Default::default()
        };
        let mut app = window(prefs, source, vec2(420.0, 175.0));
        app.get_by_label("Power · Radeon: 0.4 %");
        app.state_mut()
            .prefs
            .style
            .details
            .entry("windows/card/test/power".into())
            .or_default()
            .decimals = Some(2);
        app.run_steps(3);
        app.get_by_label("Power · Radeon: 0.40 %");
    }

    #[test]
    fn the_overlay_moves_locks_and_goes_back() {
        use crate::gui::dashboard::position::Position;
        let prefs = Preferences {
            overlay: true,
            position: Position::BottomRight,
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
        assert_eq!(window.state().prefs.position, Position::Free);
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
        use crate::gui::dashboard::position::Position;
        let prefs = Preferences {
            overlay: true,
            position: Position::TopLeft,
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
        assert_eq!(window.state().prefs.position, Position::TopLeft);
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
                gpu_sensors: false,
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
