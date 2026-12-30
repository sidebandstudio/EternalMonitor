use super::notices::{
    capture_block_notice, firewall_fix_failure, firewall_fix_offered, firewall_notice,
    nvidia_driver_notice, second_screen_notice, software_fallback_notice,
};
use super::settings_advanced::{audio_summary, usb_summary};
use super::*;
use crate::encoder::NvidiaDriverUpdate::{self, Supported, Unknown, Unsupported};

fn software_fallback_body(
    customized: bool,
    nvidia_driver_outdated: bool,
    detection_stalled: bool,
    driver_vendors: &[crate::gpu::GpuVendor],
) -> String {
    software_fallback_notice(
        customized,
        nvidia_driver_outdated.then_some(Unknown),
        detection_stalled,
        driver_vendors,
    )
    .body
}

#[test]
fn an_old_nvidia_card_leaves_the_processor_encoding_without_restart() {
    let notice = software_fallback_notice(false, Some(Unsupported), false, &[]);
    assert_eq!(
        notice.body,
        "The NVIDIA graphics card on this PC is too old to encode video. The processor encodes it instead, so the picture may lag and the PC may run hot."
    );
    assert!(!notice.offer_restart);
}

/// Going back to the recommended settings can't help with an NVIDIA driver
/// that was found too old, whatever is set.
#[test]
fn an_outdated_nvidia_driver_takes_priority_over_custom_settings() {
    for update in [Unsupported, Supported, Unknown] {
        let notice = software_fallback_notice(true, Some(update), false, &[]);
        assert_eq!(
            notice,
            software_fallback_notice(false, Some(update), false, &[])
        );
        assert!(!notice.offer_recommended_settings);
        assert_eq!(notice.offer_restart, update != Unsupported);
    }
}

#[test]
fn an_old_nvidia_card_leaves_another_card_encoding_without_restart() {
    let notice = nvidia_driver_notice(false, Some(Unsupported), "", "h264_qsv").unwrap();
    assert_eq!(
        notice.body,
        "The NVIDIA graphics card on this PC is too old to encode video. Another graphics card encodes it instead, so the picture may lag."
    );
    assert!(!notice.offer_restart);
}

fn notices_for_an_outdated_nvidia_driver(
    update: NvidiaDriverUpdate,
) -> [super::notices::EncoderNotice; 2] {
    [
        software_fallback_notice(false, Some(update), false, &[]),
        nvidia_driver_notice(false, Some(update), "", "h264_qsv").unwrap(),
    ]
}

#[test]
fn a_supported_nvidia_card_can_update_its_driver_and_restart() {
    for notice in notices_for_an_outdated_nvidia_driver(Supported) {
        assert!(notice.offer_restart);
        assert!(
            notice
                .body
                .contains("Update the NVIDIA driver to version 570 or newer, then click Restart."),
            "{}",
            notice.body,
        );
    }
}

#[test]
fn an_unknown_nvidia_card_keeps_the_conditional_update_advice() {
    for (notice, fallback) in notices_for_an_outdated_nvidia_driver(Unknown)
        .into_iter()
        .zip(["the processor", "the other graphics card"])
    {
        assert!(notice.offer_restart);
        assert!(notice.body.contains("if your graphics card supports it"));
        assert!(notice
            .body
            .ends_with(&format!("Older cards keep using {fallback}.")));
    }
}

/// A fix that failed says so in its own banner, whatever the firewall
/// reads now. One that worked, or a No to the Windows prompt, says nothing.
#[test]
fn a_failed_firewall_fix_shows_its_error_on_its_own() {
    use crate::firewall_fix::{Outcome, Progress, FAILED};
    assert_eq!(
        firewall_fix_failure(Progress::Done(Outcome::Failed(FAILED))),
        Some(FAILED)
    );
    for quiet in [
        Progress::Idle,
        Progress::Running,
        Progress::Done(Outcome::Fixed),
        Progress::Done(Outcome::Declined),
    ] {
        assert_eq!(firewall_fix_failure(quiet), None, "{quiet:?}");
    }
}

#[test]
fn the_firewall_notice_shows_only_for_a_block_it_is_sure_of() {
    use crate::firewall::{judge, Profile, Rule, PRIVATE, PUBLIC};
    let exe = std::path::Path::new(r"C:\Program Files\EternalMonitor\EternalMonitor-host.exe");
    let profile = |bit, block_all_inbound| Profile {
        bit,
        on: true,
        block_all_inbound,
    };
    let block = |profiles| Rule::unscoped(&exe.to_string_lossy().to_lowercase(), false, profiles);
    let allow = Rule::unscoped(&exe.to_string_lossy(), true, 0x7fff_ffff);
    let report = |profiles: &[Profile], rules: &[Rule], lan| {
        judge(profiles, rules, exe, 9876, lan, |_| None)
    };

    let blocked = report(
        &[profile(PUBLIC, false)],
        &[allow.clone(), block(PUBLIC)],
        true,
    );
    let (_, body) = firewall_notice(Some(&blocked), true).unwrap();
    assert!(body.contains("is blocking EternalMonitor"), "{body}");
    // This exe's own Block rule: "Fix it" removes it.
    assert!(firewall_fix_offered(Some(&blocked)));
    assert!(body.contains("A cable still works."), "{body}");
    // Not while no cable works.
    let (_, body) = firewall_notice(Some(&blocked), false).unwrap();
    assert!(!body.contains("cable"), "{body}");
    // No reading, or the last read failed.
    assert_eq!(firewall_notice(None, true), None);

    let shields = report(&[profile(PUBLIC, true)], std::slice::from_ref(&allow), true);
    let (_, body) = firewall_notice(Some(&shields), true).unwrap();
    assert!(body.contains("all incoming connections"), "{body}");
    let (_, body) = firewall_notice(Some(&shields), false).unwrap();
    assert!(!body.contains("cable"), "{body}");
    // Only the user's switch turns that off: no button.
    assert!(!firewall_fix_offered(Some(&shields)));
    assert!(!firewall_fix_offered(None));
    assert!(body.contains("Turn that off"), "{body}");
    let both = report(
        &[profile(PRIVATE, false), profile(PUBLIC, true)],
        &[block(PRIVATE)],
        true,
    );
    // One thing at a time: the rule first, which has the button. The switch
    // is named once the rule is gone.
    let (_, body) = firewall_notice(Some(&both), true).unwrap();
    assert!(body.contains("is blocking EternalMonitor"), "{body}");
    assert!(firewall_fix_offered(Some(&both)));

    // A rule for every program: Setup can't remove it, so it is only
    // logged, alone or beside this exe's own block.
    let everyone = report(
        &[profile(PUBLIC, false)],
        &[allow.clone(), Rule::unscoped("", false, PUBLIC)],
        true,
    );
    assert_eq!(firewall_notice(Some(&everyone), true), None);
    let mine_too = report(
        &[profile(PUBLIC, false)],
        &[block(PUBLIC), Rule::unscoped("", false, PUBLIC)],
        true,
    );
    assert_eq!(firewall_notice(Some(&mine_too), true), None);
    // An Allow rule that asks for IPsec may let traffic past: not shown.
    let bypass = Rule {
        secure_flags: Some(2),
        ..allow.clone()
    };
    let maybe = report(&[profile(PUBLIC, false)], &[bypass, block(PUBLIC)], true);
    assert_eq!(firewall_notice(Some(&maybe), true), None);

    // Not certain for the network an iPad uses: logged, not shown.
    let one_of_two = report(
        &[profile(PRIVATE, false), profile(PUBLIC, false)],
        &[allow.clone(), block(PUBLIC)],
        true,
    );
    assert_eq!(firewall_notice(Some(&one_of_two), true), None);
    let scoped = Rule {
        remote_addresses: Some("LocalSubnet".into()),
        ..block(PUBLIC)
    };
    assert_eq!(
        firewall_notice(
            Some(&report(&[profile(PUBLIC, false)], &[scoped], true)),
            true
        ),
        None
    );
    let no_lan = report(&[profile(PUBLIC, false)], &[block(PUBLIC)], false);
    assert_eq!(firewall_notice(Some(&no_lan), true), None);
    assert_eq!(
        firewall_notice(
            Some(&report(&[profile(PUBLIC, false)], &[allow], true)),
            true
        ),
        None
    );
    assert_eq!(
        firewall_notice(Some(&report(&[profile(PUBLIC, false)], &[], true)), true),
        None
    );
}

#[test]
fn audio_row_names_the_speakers_and_says_when_the_sound_stopped() {
    let mut audio = crate::audio::AudioStats::started("USB Audio Device");
    let (text, color) = audio_summary(Platform::Windows, &audio, true);
    assert!(text.contains("USB Audio Device"), "{text}");
    assert_eq!(color, ACCENT);

    audio.stopped("Unavailable");
    audio.error = Some("Output was removed".into());
    let (text, color) = audio_summary(Platform::Windows, &audio, true);
    assert!(!text.contains("USB Audio Device"), "{text}");
    assert!(!text.contains("Output was removed"), "for the log: {text}");
    assert_eq!(color, WARNING);

    audio.error = None;
    let (text, _) = audio_summary(Platform::Windows, &audio, false);
    assert!(text.starts_with("Off."), "{text}");

    let (text, color) = audio_summary(
        Platform::Windows,
        &crate::audio::AudioStats::default(),
        true,
    );
    assert_eq!(text, "Starts when your iPad connects.");
    assert_eq!(color, TEXT_MUTED);
}

#[test]
fn audio_row_says_why_while_another_app_has_the_output() {
    let mut audio = crate::audio::AudioStats::started("Speakers");
    audio.stopped(crate::audio::DEVICE_IN_USE_STATUS);
    let (text, color) = audio_summary(Platform::Windows, &audio, true);
    assert!(text.contains("Another app"), "{text}");
    assert_eq!(color, WARNING);

    // Gone once audio is back.
    let audio = crate::audio::AudioStats::started("Speakers");
    let (text, color) = audio_summary(Platform::Windows, &audio, true);
    assert!(text.contains("Speakers"), "{text}");
    assert_eq!(color, ACCENT);
}

#[test]
fn a_linux_usb_service_outage_is_not_a_ready_cable() {
    let summary = usb_summary(
        Platform::Linux,
        false,
        0,
        "Waiting for an iPad",
        false,
        &cable::View::default(),
    );
    assert_eq!(summary.badge, "Unavailable");
    assert!(!summary.available);
    assert!(summary.text.contains("usbmuxd"));
    assert!(summary.text.contains("Wi-Fi"));
}

#[test]
fn usb_row_says_how_the_cable_is_used() {
    let summary = |devices, state| {
        let cable = cable::View::default();
        usb_summary(Platform::Windows, true, devices, state, false, &cable)
    };
    let connected = summary(1, "Connected");
    assert!(connected.available);
    assert_eq!(connected.badge, "Connected");
    assert!(!connected.text.contains("Apple Devices"));

    // "Waiting for an iPad" must never become a whole label: UI Automation
    // reads that exact name as "no iPad connected".
    let idle = summary(0, "Waiting for an iPad");
    assert_eq!(idle.badge, "Ready");
    assert_ne!(idle.text, "Waiting for an iPad");
    assert!(idle.text.contains("Plug in your iPad"), "{}", idle.text);

    let app_closed = summary(1, "Waiting for the iPad app");
    assert!(
        app_closed.text.contains("Open EternalMonitor"),
        "{}",
        app_closed.text
    );

    let left = summary(1, crate::transport::usb::LINK_QUIET);
    assert!(left.text.contains("Use the cable"), "{}", left.text);
    assert_eq!(left.badge, "Ready");

    let unknown = summary(2, "Waiting for direct test listener");
    assert_eq!(
        unknown.text,
        "Waiting for direct test listener · 2 devices plugged in"
    );
}

#[test]
fn usb_row_follows_an_ipad_that_is_not_reached_yet() {
    use crate::transport::cable::way::{NotInstalled, Say};
    let row = |reachable, cabled, say, trying| {
        let state = "Apple device service unavailable";
        let cable = cable::View {
            say,
            trying,
            ..cable::View::default()
        };
        usb_summary(Platform::Windows, reachable, 0, state, cabled, &cable)
    };
    // Nothing has to be open or installed before an iPad is plugged in.
    // Nor does an iPad connect that nobody takes, or an iPhone that charges.
    for cabled in [false, true] {
        let nothing = row(false, cabled, Say::Nothing, false);
        assert!(nothing.available);
        assert!(
            nothing.text.contains("Plug in your iPad"),
            "{}",
            nothing.text
        );
    }
    for reachable in [false, true] {
        let trying = row(reachable, true, Say::Nothing, true);
        assert_eq!((trying.badge, trying.available), ("Checking", false));
        assert!(trying.text.contains("connecting"), "{}", trying.text);
        let not = Say::NotInstalled(NotInstalled::Offline);
        for say in [Say::Failed, Say::Sorry, Say::Unplug, not] {
            let failed = row(reachable, true, say, false);
            assert!(failed.text.contains("didn't connect"), "{}", failed.text);
            assert!(!failed.available);
        }
    }
}

#[test]
fn update_tick_uses_logic_only_when_eframe_skips_the_ui() {
    let mut viewport = egui::ViewportInfo::default();
    assert!(!update_tick_in_logic(&viewport));
    viewport.minimized = Some(true);
    assert!(update_tick_in_logic(&viewport));
    viewport.minimized = Some(false);
    viewport.occluded = Some(false);
    assert!(!update_tick_in_logic(&viewport));
    viewport.occluded = Some(true);
    assert!(update_tick_in_logic(&viewport));
}

#[test]
fn a_connected_ipad_without_a_picture_is_not_shown_as_streaming() {
    let mut snap = StatsSnapshot::take();
    snap.stream_status = Some(StreamStatus::Running);
    let mut client = ClientSnapshot {
        info: Some(ClientInfo {
            device_name: "iPad".into(),
            device_id: 1,
            screen_px: (2388, 1668),
            screen_pt: (1194, 834),
            refresh_hz: 120,
            preferred_fps: 60,
            decoder_caps: 1,
            feature_caps: 0,
            connected_at: Instant::now(),
        }),
        peer: None,
        session_id: None,
        report: None,
        capture_block: Some(CaptureBlock::UnsupportedOnThisGpu),
        permission: None,
    };
    // Capture retries this forever while heartbeats stay current.
    assert!(StreamState::of(&snap, &client) == StreamState::Paused);
    let (_, title, body) = capture_block_notice(client.capture_block, true).unwrap();
    assert!(title.contains("graphics card"), "{title}");
    assert!(body.contains("Power saving"), "{body}");

    // A device that shows only its buttons has no picture to freeze.
    let caps = |client: &mut ClientSnapshot, caps| {
        client.info.as_mut().unwrap().feature_caps = caps;
    };
    caps(&mut client, eternal_wire::v2::control::FEATURE_ONLY_DECK);
    assert!(StreamState::of(&snap, &client) == StreamState::Streaming);
    caps(&mut client, 0);

    client.capture_block = None;
    assert!(StreamState::of(&snap, &client) == StreamState::Streaming);
    assert!(capture_block_notice(None, true).is_none());
}

#[test]
fn a_stopped_stream_does_not_promise_the_picture_will_come_back() {
    let block = Some(CaptureBlock::DisplayChanging);
    assert!(capture_block_notice(block, true).is_some());
    // Stop leaves the last block recorded, but nothing retries any more.
    assert!(capture_block_notice(block, false).is_none());
}

#[test]
fn codec_names_read_as_codec_and_engine() {
    assert_eq!(friendly_codec("h264_nvenc"), "H.264 · NVENC");
    assert_eq!(friendly_codec("hevc_amf"), "HEVC · AMF");
    assert_eq!(friendly_codec("h264_qsv"), "H.264 · Quick Sync");
    assert_eq!(friendly_codec("libx264"), "H.264 · CPU");
    assert_eq!(friendly_codec("libx265"), "HEVC · CPU");
    assert_eq!(friendly_codec("h264_videotoolbox"), "H.264 · VideoToolbox");
    assert_eq!(friendly_codec(""), "Detecting encoder");
    assert_eq!(friendly_codec("mystery"), "mystery");
}

#[test]
fn uptime_switches_to_hours_after_an_hour() {
    assert_eq!(format_uptime(0.0), "0m 00s");
    assert_eq!(format_uptime(75.4), "1m 15s");
    assert_eq!(format_uptime(3.0 * 3600.0 + 125.0), "3h 02m");
}

#[test]
fn state_colors_mix_toward_the_accent() {
    assert_eq!(mix(SURFACE, ACCENT, 0), SURFACE);
    assert_eq!(mix(SURFACE, ACCENT, 100), ACCENT);
    let halfway = mix(Color32::BLACK, Color32::WHITE, 50);
    assert_eq!((halfway.r(), halfway.g(), halfway.b()), (128, 128, 128));
}

#[test]
fn chart_steps_are_round_numbers() {
    for (value, step) in [
        (0.3, 0.5),
        (0.75, 1.0),
        (1.2, 2.0),
        (2.1, 2.5),
        (3.0, 5.0),
        (7.0, 10.0),
        (12.0, 20.0),
        (15.0, 20.0),
        (26.0, 50.0),
    ] {
        let got = widgets::nice_step(value);
        assert!((got - step).abs() < 1e-4, "{value} -> {got}, want {step}");
    }
}

#[test]
fn connection_quality_is_one_plain_word() {
    assert_eq!(connection_quality(0, 0, 0, 30), "Measuring");
    assert_eq!(connection_quality(1000, 0, 0, 30), "Excellent");
    assert_eq!(connection_quality(1000, 0, 10, 300), "Good");
    assert_eq!(connection_quality(1000, 0, 40, 300), "Fair");
    assert_eq!(connection_quality(1000, 0, 200, 300), "Poor");
    assert_eq!(connection_quality(1000, 0, 0, 2000), "Poor");
}

#[test]
fn connection_rating_follows_the_latest_interval_not_the_session_total() {
    let report = |stream_epoch: u32, frags_received: u32, frags_lost: u32| ReceiverReport {
        stream_epoch,
        frags_received,
        frags_lost,
        rtt_ms_x10: 30,
        ..Default::default()
    };
    let mut meter = QualityMeter::default();
    assert_eq!(meter.update(None, None), "Measuring");
    assert_eq!(
        meter.update(Some(7), Some(&report(1, 1_000_000, 0))),
        "Excellent"
    );
    // 8,000 received and 2,000 lost since the last report is a 20% loss,
    // although the session total is still 0.2%.
    let bad = report(1, 1_008_000, 2_000);
    assert_eq!(meter.update(Some(7), Some(&bad)), "Poor");
    // The same report read again on the next frame keeps the rating.
    assert_eq!(meter.update(Some(7), Some(&bad)), "Poor");
    assert_eq!(
        meter.update(Some(7), Some(&report(1, 1_018_000, 2_000))),
        "Excellent"
    );
    // A host restart (new epoch) and a new session start from their own counters.
    assert_eq!(meter.update(Some(7), Some(&report(2, 900, 100))), "Poor");
    assert_eq!(
        meter.update(Some(7), Some(&report(2, 10_900, 100))),
        "Excellent"
    );
    assert_eq!(
        meter.update(Some(8), Some(&report(2, 9_000, 1_000))),
        "Poor"
    );
    // A quiet interval keeps the last word instead of "Measuring".
    assert_eq!(
        meter.update(Some(8), Some(&report(2, 9_000, 1_000))),
        "Poor"
    );
    let mut quiet = report(2, 9_000, 1_000);
    quiet.highest_seq = 1;
    assert_eq!(meter.update(Some(8), Some(&quiet)), "Poor");
    // Disconnecting forgets it.
    assert_eq!(meter.update(None, None), "Measuring");
}

#[test]
fn an_outdated_nvidia_driver_is_named_with_the_version_to_install() {
    let body = software_fallback_body(false, true, false, &[]);
    assert!(
        body.contains("NVIDIA driver to version 570 or newer"),
        "{body}"
    );
    assert!(body.contains("Restart"), "{body}");
    // With no generation known, the advice leaves room for older cards.
    assert!(body.contains("if your graphics card supports it"), "{body}");
    assert!(
        body.contains("Older cards keep using the processor"),
        "{body}"
    );
    for jargon in ["NVENC", "API", "libx264", "encoder", "http"] {
        assert!(!body.contains(jargon), "{body}");
    }
    assert!(!software_fallback_body(false, false, false, &[]).contains("570"));
}

/// Field case (Nov 2026): an RTX 3060 on driver 566.36 beside Intel Iris
/// Xe. NVENC refused the old driver and Quick Sync took over, so no software
/// fallback notice showed and nothing said to update the NVIDIA driver.
#[test]
fn an_outdated_nvidia_driver_is_named_when_another_graphics_card_encodes() {
    // Automatic (whichever card detection tried first: AMF that failed
    // before NVENC refused the driver, too), or an NVENC override, with
    // Quick Sync or AMF open.
    for chosen in ["", "h264_nvenc", "hevc_nvenc"] {
        for active in ["h264_qsv", "hevc_qsv", "h264_amf", "hevc_amf"] {
            let body = nvidia_driver_notice(false, Some(Unknown), chosen, active)
                .unwrap()
                .body;
            assert!(
                body.contains("NVIDIA driver to version 570 or newer"),
                "{body}"
            );
            assert!(body.contains("if your graphics card supports it"), "{body}");
            assert!(body.contains("then click Restart"), "{body}");
            assert!(body.contains("another graphics card encodes it"), "{body}");
            assert!(!body.contains("processor"), "{body}");
            for jargon in [
                "NVENC",
                "QSV",
                "Quick Sync",
                "AMF",
                "API",
                "encoder",
                "http",
            ] {
                assert!(!body.contains(jargon), "{body}");
            }
        }
    }
    // The processor encodes: the software fallback notice says it, as before.
    assert_eq!(
        nvidia_driver_notice(true, Some(Unknown), "", "h264_qsv"),
        None
    );
    assert_eq!(
        nvidia_driver_notice(true, Some(Unknown), "", "libx264"),
        None
    );
    assert!(software_fallback_body(false, true, false, &[])
        .contains("Older cards keep using the processor"));
    // NVENC refused the driver before Quick Sync or AMF opened (or while
    // the processor opens on an NVIDIA-only PC).
    assert_eq!(nvidia_driver_notice(false, Some(Unknown), "", ""), None);
    // NVENC failed for another reason.
    assert_eq!(nvidia_driver_notice(false, None, "", "h264_qsv"), None);
    // The AMD or Intel encoder chosen in Settings runs: nothing to fix. When
    // the other one runs in its place, NVIDIA's was tried and refused too.
    for (chosen, active, shown) in [
        ("h264_qsv", "h264_qsv", false),
        ("h264_qsv", "hevc_qsv", false),
        ("h264_amf", "h264_amf", false),
        ("hevc_amf", "h264_amf", false),
        ("h264_amf", "h264_qsv", true),
        ("h264_qsv", "hevc_amf", true),
    ] {
        assert_eq!(
            nvidia_driver_notice(false, Some(Unknown), chosen, active).is_some(),
            shown,
            "{chosen} chosen, {active} open"
        );
    }
}

/// The notice follows the encoder the running pipeline has open.
#[test]
fn the_nvidia_driver_notice_follows_the_open_encoder() {
    let notice = |stats: &crate::stats::PipelineStats| {
        nvidia_driver_notice(
            stats.using_software_fallback,
            stats.nvidia_driver_update(),
            &stats.encoder_override,
            &stats.active_encoder,
        )
        .is_some()
    };
    let mut stats = crate::stats::PipelineStats::default();
    stats.nvidia_driver_outdated = true;
    stats.mark_pipeline_started();
    stats.note_encoder_opened("h264_qsv");
    assert!(notice(&stats));
    // A session dropped to reopen (Quick Sync refusing a bitrate on the
    // open session) keeps the notice until the reopen returns: on Quick
    // Sync again, or on the processor while it opens in the background.
    stats.note_encoder_opened("h264_qsv");
    assert!(notice(&stats));
    stats.note_encoder_opened("libx264");
    assert!(!notice(&stats));
    stats.note_encoder_opened("h264_qsv");
    assert!(notice(&stats));
    // Stopped, then the open still going on returns.
    stats.mark_pipeline_stopped();
    assert!(!notice(&stats));
    stats.note_encoder_opened("h264_qsv");
    assert!(!notice(&stats));
}

#[test]
fn an_amd_or_intel_card_that_could_not_encode_is_named_for_its_driver_update() {
    use crate::gpu::GpuVendor::{Amd, Intel, Nvidia};
    let amd = software_fallback_body(false, false, false, &[Amd]);
    assert!(
        amd.contains("The AMD graphics driver on this PC could not start video encoding"),
        "{amd}"
    );
    assert!(
        amd.contains("Update the AMD graphics driver, then click Restart"),
        "{amd}"
    );
    let intel = software_fallback_body(false, false, false, &[Intel]);
    assert!(
        intel.contains("Update the Intel graphics driver, then click Restart"),
        "{intel}"
    );
    assert!(!intel.contains("AMD"), "{intel}");
    let both = software_fallback_body(false, false, false, &[Intel, Amd]);
    assert!(
        both.contains("Update the AMD and Intel graphics drivers, then click Restart"),
        "{both}"
    );
    for body in [&amd, &intel, &both] {
        for jargon in [
            "AMF",
            "Quick Sync",
            "QSV",
            "MFX",
            "libx264",
            "encoder",
            "http",
        ] {
            assert!(!body.contains(jargon), "{body}");
        }
    }
    // An outdated NVIDIA driver names the version to install, and custom
    // settings are still the first thing to undo.
    assert_eq!(
        software_fallback_body(false, true, false, &[Amd]),
        software_fallback_body(false, true, false, &[])
    );
    assert_eq!(
        software_fallback_body(true, false, false, &[Amd]),
        software_fallback_body(true, false, false, &[])
    );
    // No vendor named: the general advice, as before.
    assert_eq!(
        software_fallback_body(false, false, false, &[Nvidia]),
        software_fallback_body(false, false, false, &[])
    );
    assert!(software_fallback_body(false, false, false, &[]).contains("NVIDIA, AMD or Intel"));
}

#[test]
fn a_driver_that_did_not_answer_at_startup_is_named_with_a_restart() {
    let body = software_fallback_body(false, false, true, &[]);
    assert!(
        body.contains("graphics driver did not respond when EternalMonitor started"),
        "{body}"
    );
    assert!(body.contains("Click Restart"), "{body}");
    for jargon in ["DXGI", "libx264", "encoder", "timed out"] {
        assert!(!body.contains(jargon), "{body}");
    }
    // It is the reason, whatever else is true.
    assert_eq!(
        body,
        software_fallback_body(true, true, true, &[crate::gpu::GpuVendor::Amd])
    );
}

/// What macOS does to the picture is said in a Mac's words, and only while
/// the stream runs.
#[cfg(target_os = "macos")]
#[test]
fn a_mac_says_why_its_picture_waits() {
    use super::connection_check::Action;
    use super::notices::mac_capture_block_notice;
    use crate::capture::recovery::CaptureBlock;
    let mut titles = Vec::new();
    for block in [
        CaptureBlock::SecureDesktop,
        CaptureBlock::NoDisplay,
        CaptureBlock::DisplayChanging,
    ] {
        assert!(mac_capture_block_notice(Some(block), false, false).is_none());
        let (_, title, body, action) = mac_capture_block_notice(Some(block), false, true).unwrap();
        assert_eq!(action, Action::None);
        // Only a change of the display is known to end soon.
        let long = mac_capture_block_notice(Some(block), true, true).unwrap();
        assert_eq!(
            long.3 == Action::Reopen,
            block == CaptureBlock::DisplayChanging
        );
        for windows in ["PC", "Windows", "iPad", "lid"] {
            assert!(
                !title.contains(windows) && !body.contains(windows),
                "{body}"
            );
        }
        assert!(body.contains("comes back by itself"), "{body}");
        titles.push(title);
    }
    titles.dedup();
    assert_eq!(titles.len(), 3);
    assert!(mac_capture_block_notice(None, false, true).is_none());
}

#[test]
fn a_blocked_screen_is_explained_only_while_the_stream_runs() {
    use crate::capture::recovery::CaptureBlock;
    let blocks = [
        CaptureBlock::SecureDesktop,
        CaptureBlock::DisplayChanging,
        CaptureBlock::NoDisplay,
        CaptureBlock::UnsupportedOnThisGpu,
        CaptureBlock::TooManyCaptureApps,
        CaptureBlock::SessionDisconnected,
        CaptureBlock::DriverNotResponding,
    ];
    assert!(capture_block_notice(None, true).is_none());
    let mut titles = Vec::new();
    for block in blocks {
        // Stopping the stream clears the notice with the condition.
        assert!(capture_block_notice(Some(block), false).is_none());
        let (_, title, body) = capture_block_notice(Some(block), true).unwrap();
        for jargon in ["DXGI", "duplication", "capture", "HRESULT", "GPU"] {
            assert!(
                !title.contains(jargon) && !body.contains(jargon),
                "{title} {body}"
            );
        }
        titles.push(title);
    }
    titles.dedup();
    assert_eq!(titles.len(), blocks.len());
    let (_, _, gpu) = capture_block_notice(Some(CaptureBlock::UnsupportedOnThisGpu), true).unwrap();
    assert!(
        gpu.contains("Settings > System > Display > Graphics"),
        "{gpu}"
    );
    assert!(gpu.contains("open it again"), "{gpu}");
    let (_, lock, _) = capture_block_notice(Some(CaptureBlock::SecureDesktop), true).unwrap();
    assert!(lock.contains("lock screen"), "{lock}");
    let (_, stuck, body) =
        capture_block_notice(Some(CaptureBlock::DriverNotResponding), true).unwrap();
    assert_eq!(stuck, "The graphics driver isn't responding");
    assert!(body.contains("restart the PC"), "{body}");
    // A closed lid is not a display change.
    let (_, off, body) = capture_block_notice(Some(CaptureBlock::NoDisplay), true).unwrap();
    assert_eq!(off, "No display is on");
    assert!(
        body.contains("laptop lid") && body.contains("Second screen"),
        "{body}"
    );
    assert!(
        !body.contains("resolution") && !body.contains("game"),
        "{body}"
    );
}

#[test]
fn the_second_screen_notice_says_which_driver_problem_applies() {
    use crate::control::VddStatus;
    use crate::vdd::VddTaskHealth;
    for status in [
        VddStatus::Inactive,
        VddStatus::WaitingForClient,
        VddStatus::Attaching,
        VddStatus::Active,
    ] {
        for health in [
            VddTaskHealth::Ok,
            VddTaskHealth::NotResponding,
            VddTaskHealth::TasksMissing,
        ] {
            assert_eq!(second_screen_notice(status, health, None, None), None);
        }
    }
    for status in [VddStatus::Failed, VddStatus::TaskFailed] {
        // A hung driver needs a Windows restart; trying again cannot help.
        let hung = second_screen_notice(status, VddTaskHealth::NotResponding, None, None).unwrap();
        assert!(hung.body.contains("Restart the PC"), "{}", hung.body);
        assert!(!hung.retry && !hung.installer);
        // Missing driver tasks need the installer.
        let missing =
            second_screen_notice(status, VddTaskHealth::TasksMissing, None, None).unwrap();
        assert!(missing.body.contains("isn't installed"), "{}", missing.body);
        assert!(missing.retry && missing.installer);
    }
    // Without a known driver problem the earlier wording stays.
    let task = second_screen_notice(VddStatus::TaskFailed, VddTaskHealth::Ok, None, None).unwrap();
    assert!(task.body.starts_with("Part of the EternalMonitor install"));
    assert!(task.installer);
    for failure in [None, Some("attach_timeout")] {
        let slow =
            second_screen_notice(VddStatus::Failed, VddTaskHealth::Ok, None, failure).unwrap();
        assert!(slow
            .body
            .starts_with("Windows didn't add the second screen in time"));
        assert!(slow.retry && !slow.installer);
    }
}

/// Review round 3, defect 5: a second screen that attached but showed no
/// picture was said not to have been added in time.
#[test]
fn a_second_screen_without_a_picture_is_not_called_late() {
    use crate::control::VddStatus;
    use crate::vdd::VddTaskHealth;
    for failure in ["no_frames", "duplication_failed"] {
        let blank = second_screen_notice(VddStatus::Failed, VddTaskHealth::Ok, None, Some(failure))
            .unwrap();
        assert!(
            blank
                .body
                .starts_with("Windows added the second screen, but EternalMonitor couldn't get a picture from it"),
            "{}",
            blank.body
        );
        assert!(!blank.body.contains("in time"), "{}", blank.body);
        assert!(blank.retry && !blank.installer);
    }
}

#[test]
fn the_second_screen_notice_says_what_to_do_about_the_driver_device() {
    use crate::control::VddStatus;
    use crate::vdd::VddTaskHealth;
    use crate::vdd_device::VddProblem;
    let notice = |status, problem| {
        second_screen_notice(status, VddTaskHealth::Ok, Some(problem), None)
            .unwrap_or_else(|| panic!("no notice for {status:?} {problem:?}"))
    };
    for status in [VddStatus::Failed, VddStatus::TaskFailed] {
        let missing = notice(status, VddProblem::NotInstalled);
        assert!(missing.body.contains("isn't installed"), "{}", missing.body);
        assert!(missing.body.contains("EternalMonitor-Setup.exe"));
        assert!(missing.retry && missing.installer);

        // Code 52 says what Windows blocked, and that Secure Boot can stay on.
        let signature = notice(status, VddProblem::SignatureBlocked);
        assert!(signature.body.contains("signature"), "{}", signature.body);
        assert!(signature.body.contains("code 52"));
        assert!(signature
            .body
            .contains("don't need to turn off Secure Boot"));
        assert!(signature.installer);

        let error = notice(status, VddProblem::DriverError(Some(43)));
        assert!(error.body.contains("(Windows code 43)"), "{}", error.body);
        assert!(error
            .body
            .contains("Restart the PC, then run EternalMonitor-Setup.exe again"));
        assert!(error.installer);
        let unstarted = notice(status, VddProblem::DriverError(None));
        assert!(!unstarted.body.contains("code"), "{}", unstarted.body);

        let none = notice(status, VddProblem::NoDisplay);
        assert!(
            none.body.contains("didn't add the second screen"),
            "{}",
            none.body
        );
        assert!(none.retry && !none.installer);
        // The user changes the layout; EternalMonitor never does.
        let off_desktop = notice(status, VddProblem::NotExtended);
        assert!(
            off_desktop.body.contains("kept your desktop off it"),
            "{}",
            off_desktop.body
        );
        assert!(off_desktop
            .body
            .contains("Windows key + P and choose Extend"));
        assert!(off_desktop
            .body
            .contains("Extend these displays in Settings > System > Display"));
        assert!(off_desktop.retry && !off_desktop.installer);
    }
    // A hung or missing task still says so first: its fix comes before the device's.
    let hung = second_screen_notice(
        VddStatus::TaskFailed,
        VddTaskHealth::NotResponding,
        Some(VddProblem::NoDisplay),
        None,
    )
    .unwrap();
    assert!(hung.body.contains("Restart the PC"), "{}", hung.body);
    // Nothing failed: no notice, whatever was last reported.
    for status in [VddStatus::Inactive, VddStatus::Active, VddStatus::Attaching] {
        assert_eq!(
            second_screen_notice(status, VddTaskHealth::Ok, Some(VddProblem::NoDisplay), None),
            None
        );
    }
}

/// What Settings says about the second screen's size and turn is true in
/// each case: nothing to restart while it is off, and nothing about waiting
/// where it turns at once.
#[test]
fn the_second_screen_rows_say_only_what_is_true_now() {
    use super::settings_advanced::{orientation_text, second_screen_size_text};
    let waits = "when the second screen starts again";
    assert!(orientation_text(true, true, false).contains(waits));
    for text in [
        orientation_text(true, true, true),
        orientation_text(true, false, false),
        orientation_text(false, true, true),
    ] {
        assert!(!text.contains("starts again"), "{text}");
    }
    // A fixed size has its own shape: the way to turn it is to match.
    for (on, turns) in [(false, false), (true, false), (true, true)] {
        let text = orientation_text(false, on, turns);
        assert!(text.contains("Match the iPad"), "{text}");
    }
    assert!(second_screen_size_text(false, true, true, false).contains("starts again"));
    assert!(!second_screen_size_text(false, true, false, false).contains("again"));
    // Match the iPad, picked while the second screen has Windows' own sizes.
    for connected in [false, true] {
        assert!(second_screen_size_text(true, connected, true, false).contains("starts again"));
        assert!(!second_screen_size_text(true, connected, true, true).contains("again"));
    }
    // Another size needs an iPad to pick it for.
    assert!(second_screen_size_text(true, false, true, true).contains("Connect your iPad"));
    assert!(!second_screen_size_text(true, true, true, true).contains("Connect"));
}

#[test]
fn feedback_details_leave_out_names_and_addresses() {
    use crate::feedback::{body, mailto, Kind};
    let client = ClientSnapshot {
        info: Some(ClientInfo {
            device_name: "Jane Doe's iPad".into(),
            device_id: 0x5EC2E7,
            screen_px: (2420, 1668),
            screen_pt: (1210, 834),
            refresh_hz: 120,
            preferred_fps: 60,
            decoder_caps: 1,
            feature_caps: 0,
            connected_at: Instant::now(),
        }),
        peer: Some(PeerId::usb(7)),
        session_id: Some(3),
        report: None,
        capture_block: None,
        permission: None,
    };
    let details =
        super::feedback_panel::details(Platform::Windows, super::ScreenMode::Second, &client);
    let text = body(Kind::Problem, "It froze", Some(&details));
    assert!(
        text.contains("Setup: Second screen, USB, iPad 2420 × 1668 at 120 Hz"),
        "{text}"
    );
    let (url, _) = mailto(Platform::Windows, Kind::Problem, "It froze", Some(&details));
    let mut private = vec![
        "Jane".to_string(),
        "iPad Pro".to_string(),
        "5EC2E7".to_string(),
        "192.".to_string(),
        "10.0.".to_string(),
        "USB device 7".to_string(),
        detect_local_ip(9876),
    ];
    // Whatever this machine's user and computer are called.
    for var in ["USER", "USERNAME", "COMPUTERNAME", "HOSTNAME", "LOGNAME"] {
        if let Ok(value) = std::env::var(var) {
            if value.len() > 2 {
                private.push(value);
            }
        }
    }
    for secret in &private {
        assert!(!text.contains(secret.as_str()), "{secret} in {text}");
        assert!(!url.contains(secret.as_str()), "{secret} in {url}");
    }
    // Disconnected: no iPad line at all.
    let tablet =
        super::feedback_panel::details(Platform::Windows, super::ScreenMode::Tablet, &client);
    assert!(body(Kind::Idea, "", Some(&tablet)).contains("Setup: Graphics tablet, "));
    let idle = super::feedback_panel::details(
        Platform::Windows,
        super::ScreenMode::Mirror,
        &ClientSnapshot {
            info: None,
            peer: None,
            session_id: None,
            report: None,
            capture_block: None,
            permission: None,
        },
    );
    assert!(body(Kind::Idea, "", Some(&idle)).contains("Setup: Mirror, no iPad connected"));
}

/// The hybrid laptop's lost panel: Windows also leaves the display "not
/// extended", but Extend can't bring the panel back, so the notice says to
/// restart, and that Try again can take the panel again.
#[test]
fn a_lost_built_in_screen_says_to_restart_not_to_extend() {
    use crate::control::VddStatus;
    use crate::vdd::VddTaskHealth;
    use crate::vdd_device::VddProblem;
    for problem in [None, Some(VddProblem::NotExtended)] {
        let lost = second_screen_notice(
            VddStatus::Failed,
            VddTaskHealth::Ok,
            problem,
            Some("panel_lost"),
        )
        .unwrap();
        assert!(
            lost.body.starts_with(
                "Your laptop's built-in screen turned off when the second screen started"
            ),
            "{}",
            lost.body
        );
        assert!(lost.body.contains("restart the PC"), "{}", lost.body);
        assert!(!lost.body.contains("Extend"), "{}", lost.body);
        assert!(lost.retry && !lost.installer);
    }
}

/// After the restart that brought the panel back, the notice is calm: no
/// restart, only that Second screen is paused until it is chosen again.
#[test]
fn a_lost_built_in_screen_from_before_the_restart_only_says_it_is_paused() {
    use crate::control::VddStatus;
    use crate::vdd::VddTaskHealth;
    use crate::vdd_device::VddProblem;
    for problem in [None, Some(VddProblem::NotExtended)] {
        let paused = second_screen_notice(
            VddStatus::Failed,
            VddTaskHealth::Ok,
            problem,
            Some("panel_lost_before"),
        )
        .unwrap();
        assert_eq!(
            paused.body,
            "Second screen is paused on this laptop because it turned off the built-in screen last time. Click Try again to use it."
        );
        assert!(paused.retry && !paused.installer);
    }
}

/// Review r3 of #260: a cause found after a failed Windows 10 start (the
/// driver tasks stop responding or go missing, or the device names a
/// problem) removes every "needs Windows 11" text at once: the notice is
/// the one 0.3.4 gave that failure, and neither it nor the iPad says
/// Windows 10. Until then both do.
#[test]
fn a_cause_found_after_a_windows_10_failure_removes_every_windows_10_text() {
    use super::notices::WINDOWS_10_NOTE;
    use crate::capture::second_screen::{
        notice_failure, set_task_health, windows_10_start_failed, windows_notice,
    };
    use crate::vdd::VddTaskHealth;
    use crate::vdd_device::VddProblem;
    for reason in ["attach_timeout", "enable_failed"] {
        for (problem, health) in [
            (None, VddTaskHealth::NotResponding),
            (None, VddTaskHealth::TasksMissing),
            (Some(VddProblem::NotExtended), VddTaskHealth::Ok),
            (Some(VddProblem::NotInstalled), VddTaskHealth::Ok),
            (Some(VddProblem::SignatureBlocked), VddTaskHealth::Ok),
            (Some(VddProblem::DriverError(Some(43))), VddTaskHealth::Ok),
        ] {
            let case = format!("{reason} {problem:?} {health:?}");
            let shared = crate::control::SharedControl::new(9876, 15_000_000);
            windows_10_start_failed(&shared, reason);
            let status = *shared.vdd_status.lock();
            let texts = |health, problem| {
                let notice =
                    second_screen_notice(status, health, problem, notice_failure(&shared)).unwrap();
                (notice, windows_notice(&shared, std::time::Instant::now()))
            };
            let (notice, ipad) = texts(VddTaskHealth::Ok, None);
            assert!(notice.body.starts_with(WINDOWS_10_NOTE), "{case}");
            assert!(ipad, "{case}");

            *shared.vdd_problem.lock() = problem;
            set_task_health(&shared, health);
            let (notice, ipad) = texts(health, problem);
            assert!(!notice.body.contains("Windows 10"), "{case}");
            assert_eq!(
                Some(notice),
                second_screen_notice(status, health, problem, Some(reason)),
                "{case}"
            );
            assert!(!ipad, "{case}");
        }
    }
}

/// On Windows 10 without the driver Second screen isn't tried: the notice
/// says it works on some of these PCs, with no Try again. After
/// a start that failed with the driver, the notice says the same with Try
/// again.
#[test]
fn windows_10_says_second_screen_works_on_some_pcs() {
    use super::notices::{add_later_retry, WINDOWS_10_NOTE};
    use crate::control::VddStatus;
    use crate::vdd::VddTaskHealth;
    let windows_10 = Some(crate::capture::second_screen::WINDOWS_10);
    for status in [VddStatus::Failed, VddStatus::TaskFailed] {
        for health in [VddTaskHealth::Ok, VddTaskHealth::TasksMissing] {
            let mut notice = second_screen_notice(status, health, None, windows_10).unwrap();
            assert!(notice.body.starts_with(WINDOWS_10_NOTE), "{}", notice.body);
            assert!(!notice.retry && !notice.installer);
            // A failure saved by an earlier version doesn't offer a retry.
            let before = notice.body.clone();
            add_later_retry(&mut notice, true);
            assert_eq!(notice.body, before);
        }
    }
    assert!(WINDOWS_10_NOTE.contains("works on some Windows 10 PCs"));
    // A start that failed on Windows 10 with the driver: the same words,
    // with Try again, and that it tries again by itself after a saved one.
    let failed = Some(crate::capture::second_screen::WINDOWS_10_FAILED);
    for status in [VddStatus::Failed, VddStatus::TaskFailed] {
        let mut notice = second_screen_notice(status, VddTaskHealth::Ok, None, failed).unwrap();
        assert!(notice.body.starts_with(WINDOWS_10_NOTE), "{}", notice.body);
        assert!(notice.body.contains("Write to us"), "{}", notice.body);
        assert!(notice.retry && !notice.installer);
        add_later_retry(&mut notice, true);
        assert!(notice.body.ends_with("tries again by itself later."));
        // With no monitor, or no cause known: still Windows 10.
        let no_display = second_screen_notice(
            status,
            VddTaskHealth::Ok,
            Some(crate::vdd_device::VddProblem::NoDisplay),
            failed,
        )
        .unwrap();
        assert!(no_display.body.starts_with(WINDOWS_10_NOTE));
        // A more specific cause keeps the notice 0.3.4 gave it: Extend, a
        // reinstall, a restart.
        use crate::vdd_device::VddProblem;
        let reason = if status == VddStatus::Failed {
            "attach_timeout"
        } else {
            "enable_failed"
        };
        for (health, problem) in [
            (VddTaskHealth::NotResponding, None),
            (VddTaskHealth::TasksMissing, None),
            (VddTaskHealth::Ok, Some(VddProblem::NotExtended)),
            (VddTaskHealth::Ok, Some(VddProblem::NotInstalled)),
            (VddTaskHealth::Ok, Some(VddProblem::SignatureBlocked)),
            (VddTaskHealth::Ok, Some(VddProblem::DriverError(Some(43)))),
            (VddTaskHealth::Ok, Some(VddProblem::DriverError(None))),
        ] {
            let notice = second_screen_notice(status, health, problem, failed);
            assert_eq!(
                notice,
                second_screen_notice(status, health, problem, Some(reason)),
                "{status:?} {health:?} {problem:?}"
            );
            assert!(!notice.unwrap().body.contains("Windows 10"));
        }
    }

    // Nothing of it on Windows 11.
    let attach = second_screen_notice(
        VddStatus::Failed,
        VddTaskHealth::Ok,
        None,
        Some("attach_timeout"),
    )
    .unwrap();
    assert!(!attach.body.contains("Windows 10") && attach.retry);
}

/// A second screen failure remembered for this PC is tried again later by
/// itself; the notice says so beside Try again.
#[test]
fn a_remembered_second_screen_failure_says_it_tries_again_later() {
    use super::notices::add_later_retry;
    use crate::control::VddStatus;
    use crate::vdd::VddTaskHealth;
    for failure in ["attach_timeout", "no_frames", "hardware_rule"] {
        let notice = || {
            second_screen_notice(VddStatus::Failed, VddTaskHealth::Ok, None, Some(failure)).unwrap()
        };
        let mut later = notice();
        add_later_retry(&mut later, true);
        assert!(later.body.starts_with(&notice().body), "{}", later.body);
        assert!(later.body.ends_with("tries again by itself later."));
        assert!(later.retry);
        let mut now = notice();
        add_later_retry(&mut now, false);
        assert_eq!(now, notice());
    }
    // A manifest rule tried nothing: the notice doesn't say it failed.
    let rule = second_screen_notice(
        VddStatus::Failed,
        VddTaskHealth::Ok,
        None,
        Some("hardware_rule"),
    )
    .unwrap();
    assert!(
        rule.body.starts_with("On PCs like this one"),
        "{}",
        rule.body
    );
    assert!(rule.retry && !rule.installer);
    // A notice without Try again (restart the PC) is left alone.
    let mut hung =
        second_screen_notice(VddStatus::Failed, VddTaskHealth::NotResponding, None, None).unwrap();
    add_later_retry(&mut hung, true);
    assert!(!hung.body.contains("later"), "{}", hung.body);
}

#[test]
fn the_hybrid_notice_names_the_card_and_never_loops() {
    use super::notices::{
        gpu_choice_body, gpu_notice, gpu_overridden_body, gpu_switch_body, gpu_switch_button,
        GpuNotice,
    };
    use crate::gpu_preference::{Diagnosis, Preference, SwitchRecord};
    let diagnosis = Diagnosis {
        screen_gpu: "AMD Radeon 780M Graphics".into(),
        app_gpu: "NVIDIA GeForce RTX 5060 Laptop GPU".into(),
        preference: Some(Preference::PowerSaving),
    };
    assert_eq!(
        gpu_notice(Some(&diagnosis), None),
        GpuNotice::Switch {
            gpu: "AMD Radeon 780M Graphics".into(),
            app_gpu: "NVIDIA GeForce RTX 5060 Laptop GPU".into(),
            preference: Preference::PowerSaving,
        }
    );
    assert_eq!(
        gpu_switch_button("AMD Radeon(TM) 780M Graphics"),
        "Use the AMD Radeon 780M"
    );
    let body = gpu_switch_body(&diagnosis.screen_gpu, &diagnosis.app_gpu);
    assert!(
        body.contains("connected to the AMD Radeon 780M Graphics"),
        "{body}"
    );
    assert!(body.contains("running on the NVIDIA"), "{body}");
    assert!(body.contains("restarts"), "{body}");
    assert!(body.contains("Settings > Advanced"), "{body}");
    // A switch that was made and did not help: no second switch, but what
    // overrides it and an undo.
    let mut record = SwitchRecord::new(None, None, Preference::PowerSaving, &diagnosis.screen_gpu);
    record.checking = false;
    record.failed = true;
    let notice = gpu_notice(Some(&diagnosis), Some(&record));
    assert!(matches!(notice, GpuNotice::Overridden { .. }), "{notice:?}");
    let overridden = gpu_overridden_body("AMD Radeon 780M Graphics", Some(&diagnosis.app_gpu));
    assert!(
        overridden.contains("NVIDIA app or NVIDIA Control Panel"),
        "{overridden}"
    );
    assert!(
        overridden.contains("\"Let Windows decide\""),
        "{overridden}"
    );
    assert!(
        overridden.contains("\"Integrated graphics\""),
        "{overridden}"
    );
    assert!(
        overridden.contains("Restart EternalMonitor"),
        "{overridden}"
    );
    // Needing the NVIDIA card: its own setting.
    let to_nvidia = gpu_overridden_body("NVIDIA GeForce RTX 5080", Some("AMD Radeon(TM) Graphics"));
    assert!(
        to_nvidia.contains("High-performance NVIDIA processor"),
        "{to_nvidia}"
    );
    // An AMD card in the way: AMD's app, not NVIDIA's.
    let amd = gpu_overridden_body("Intel(R) Iris(R) Xe Graphics", Some("AMD Radeon RX 7600S"));
    assert!(
        amd.contains("AMD Software") && !amd.contains("NVIDIA"),
        "{amd}"
    );
    // No certain preference: the card is named for Windows Settings.
    let third = Diagnosis {
        preference: None,
        ..diagnosis.clone()
    };
    assert_eq!(
        gpu_notice(Some(&third), None),
        GpuNotice::Choose {
            gpu: "AMD Radeon 780M Graphics".into()
        }
    );
    assert!(
        gpu_choice_body("AMD Radeon 780M Graphics").contains("pick the AMD Radeon 780M Graphics")
    );
    // Already on the screen's card, or no card found: the general steps.
    let same = Diagnosis {
        app_gpu: diagnosis.screen_gpu.clone(),
        preference: None,
        ..diagnosis
    };
    assert_eq!(gpu_notice(Some(&same), None), GpuNotice::Plain);
    assert_eq!(gpu_notice(None, None), GpuNotice::Plain);
    // A switch that worked leaves nothing to say.
    record.failed = false;
    assert_eq!(gpu_notice(None, Some(&record)), GpuNotice::Plain);
}

#[test]
fn advanced_names_each_cards_choice_in_plain_words() {
    use super::settings_advanced::{
        drawing_status_lines, gpu_option_label, graphics_card_description, short_gpu_name,
        window_drawing_label, wiring_lines,
    };
    use crate::gpu_preference::{Adapter, GpuFacts, Preference};
    use crate::troubleshooting::WindowDrawing;
    let facts = GpuFacts {
        adapters: vec![
            Adapter {
                id: (0, 2),
                name: "NVIDIA GeForce RTX 5060 Laptop GPU".into(),
            },
            Adapter {
                id: (0, 1),
                name: "AMD Radeon(TM) 780M Graphics".into(),
            },
        ],
        power_saving: Some((0, 1)),
        high_performance: Some((0, 2)),
        screens: vec![
            (r"\\.\DISPLAY1".into(), (0, 1)),
            (r"\\.\DISPLAY2".into(), (0, 2)),
            (r"\\.\DISPLAY9".into(), (0, 7)),
        ],
    };
    assert_eq!(gpu_option_label(&facts, Preference::Automatic), "Automatic");
    assert_eq!(
        gpu_option_label(&facts, Preference::PowerSaving),
        "Power saving (AMD Radeon 780M)"
    );
    assert_eq!(
        gpu_option_label(&facts, Preference::HighPerformance),
        "High performance (NVIDIA GeForce RTX 5060 Laptop)"
    );
    assert_eq!(
        short_gpu_name("Intel(R) UHD Graphics 620"),
        "Intel UHD Graphics 620"
    );
    assert_eq!(
        wiring_lines(&facts),
        [
            "EternalMonitor runs on the NVIDIA GeForce RTX 5060 Laptop GPU now.",
            "DISPLAY1 is connected to the AMD Radeon(TM) 780M Graphics.",
            "DISPLAY2 is connected to the NVIDIA GeForce RTX 5060 Laptop GPU.",
        ]
    );
    assert!(graphics_card_description(Some(&facts)).contains("On a laptop"));
    let single = GpuFacts {
        adapters: vec![facts.adapters[0].clone()],
        power_saving: Some((0, 2)),
        high_performance: Some((0, 2)),
        screens: Vec::new(),
    };
    assert!(graphics_card_description(Some(&single)).contains("one graphics card"));
    assert!(wiring_lines(&single).is_empty());
    // Two cards whose ranks Windows can't settle: no choice offered, but the
    // wiring still shows and the text points at Windows Settings.
    let uncertain = GpuFacts {
        power_saving: None,
        high_performance: None,
        ..facts.clone()
    };
    assert!(graphics_card_description(Some(&uncertain)).contains("Windows Settings"));
    assert_eq!(wiring_lines(&uncertain).len(), 3);
    for drawing in [
        WindowDrawing::Automatic,
        WindowDrawing::Dx12,
        WindowDrawing::Vulkan,
        WindowDrawing::Warp,
    ] {
        assert!(!window_drawing_label(drawing).contains("WGPU"));
    }
    let status = super::renderer::Status {
        choice: WindowDrawing::Vulkan,
        chosen_failed: true,
        backend: Some("DirectX 12".into()),
        ..Default::default()
    };
    assert_eq!(
        drawing_status_lines(&status, WindowDrawing::Vulkan),
        [
            "In use: DirectX 12.",
            "Vulkan didn't start last time, so EternalMonitor chose by itself."
        ]
    );
    // A new choice made this run replaces the old one's story.
    assert_eq!(drawing_status_lines(&status, WindowDrawing::Dx12).len(), 1);
}

mod sign_in_start {
    use super::super::sign_in::{Command, SignIn, GRACE};
    use std::cell::Cell;
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    const FOCUSED: Option<bool> = Some(true);
    const UNFOCUSED: Option<bool> = Some(false);
    const MINIMISED: Option<bool> = Some(true);
    const SHOWN: Option<bool> = Some(false);

    /// A sign-in start and a later launch's show request it hears.
    fn start() -> (SignIn, Rc<Cell<bool>>) {
        let asked = Rc::new(Cell::new(false));
        let requests = Rc::clone(&asked);
        (SignIn::new(Box::new(move || requests.take())), asked)
    }

    /// The window as eframe shows it: hidden for its first frame, then
    /// shown and activated.
    fn first_frames(sign_in: &mut SignIn, t0: Instant) {
        sign_in.observe(t0, 0, UNFOCUSED, SHOWN);
        sign_in.observe(t0 + Duration::from_millis(20), 1, FOCUSED, SHOWN);
    }

    fn after(t0: Instant, millis: u64) -> Instant {
        t0 + Duration::from_millis(millis)
    }

    /// Minimised at t0 + 4 s, as when drawing is confirmed with nothing to show.
    fn minimised(t0: Instant) -> SignIn {
        let (mut sign_in, _) = start();
        first_frames(&mut sign_in, t0);
        assert_eq!(sign_in.decide(after(t0, 3000), false, false), None);
        assert_eq!(
            sign_in.decide(after(t0, 4000), true, false),
            Some(Command::Minimise)
        );
        sign_in.observe(after(t0, 4100), 200, UNFOCUSED, MINIMISED);
        assert!(sign_in.in_grace());
        sign_in
    }

    #[test]
    fn it_minimises_once_drawing_with_nothing_to_show() {
        let t0 = Instant::now();
        let mut sign_in = minimised(t0);
        assert_eq!(sign_in.decide(after(t0, 4200), true, false), None);
        assert!(!sign_in.done());
    }

    #[test]
    fn something_on_screen_at_the_decision_keeps_it_up() {
        let t0 = Instant::now();
        let (mut sign_in, _) = start();
        first_frames(&mut sign_in, t0);
        // Something before the proof waits: it may be gone by then.
        assert_eq!(sign_in.decide(after(t0, 1000), false, true), None);
        assert_eq!(sign_in.decide(after(t0, 4000), true, true), None);
        assert!(sign_in.done());
        assert_eq!(sign_in.decide(after(t0, 5000), true, false), None);
    }

    #[test]
    fn a_notice_in_the_grace_brings_it_back_once() {
        let t0 = Instant::now();
        let mut sign_in = minimised(t0);
        let edge = 4000 + GRACE.as_millis() as u64;
        assert_eq!(
            sign_in.decide(after(t0, edge - 1), true, true),
            Some(Command::Restore)
        );
        assert!(sign_in.done());
        assert_eq!(sign_in.decide(after(t0, edge - 1), true, true), None);
    }

    #[test]
    fn after_the_grace_a_notice_brings_nothing_back() {
        let t0 = Instant::now();
        let mut sign_in = minimised(t0);
        let edge = 4000 + GRACE.as_millis() as u64;
        assert_eq!(sign_in.decide(after(t0, edge), true, false), None);
        assert!(sign_in.done());
        assert_eq!(sign_in.decide(after(t0, edge + 1), true, true), None);
    }

    #[test]
    fn a_window_the_user_restored_in_the_grace_is_left_alone() {
        let t0 = Instant::now();
        let mut sign_in = minimised(t0);
        sign_in.observe(after(t0, 9000), 201, FOCUSED, SHOWN);
        assert!(sign_in.done());
        assert_eq!(sign_in.decide(after(t0, 10000), true, true), None);
        // Minimised again by the user: still nothing pops up.
        sign_in.observe(after(t0, 11000), 300, UNFOCUSED, MINIMISED);
        assert_eq!(sign_in.decide(after(t0, 12000), true, true), None);
    }

    #[test]
    fn a_later_launch_keeps_the_window_up() {
        let t0 = Instant::now();
        let (mut sign_in, asked) = start();
        first_frames(&mut sign_in, t0);
        asked.set(true);
        sign_in.observe(after(t0, 2000), 60, FOCUSED, SHOWN);
        assert!(sign_in.done());
        assert_eq!(sign_in.decide(after(t0, 4000), true, false), None);
        // In the grace too: the later launch restores it, and it stays.
        let (mut sign_in, asked) = start();
        first_frames(&mut sign_in, t0);
        assert_eq!(
            sign_in.decide(after(t0, 4000), true, false),
            Some(Command::Minimise)
        );
        sign_in.observe(after(t0, 4100), 200, UNFOCUSED, MINIMISED);
        asked.set(true);
        sign_in.observe(after(t0, 6000), 200, UNFOCUSED, MINIMISED);
        assert!(sign_in.done());
        assert_eq!(sign_in.decide(after(t0, 7000), true, true), None);
    }

    #[test]
    fn focus_the_user_gives_keeps_the_window_up_but_its_own_activation_does_not() {
        let t0 = Instant::now();
        let (mut sign_in, _) = start();
        first_frames(&mut sign_in, t0);
        // Activated a little late, as eframe shows the window: not the user.
        sign_in.observe(after(t0, 100), 3, UNFOCUSED, SHOWN);
        sign_in.observe(after(t0, 300), 6, FOCUSED, SHOWN);
        assert!(!sign_in.done());
        // The user clicks another window, then this one's taskbar button.
        sign_in.observe(after(t0, 2000), 50, UNFOCUSED, SHOWN);
        sign_in.observe(after(t0, 2500), 60, FOCUSED, SHOWN);
        assert!(sign_in.done());
        assert_eq!(sign_in.decide(after(t0, 4000), true, false), None);
    }

    #[test]
    fn a_restore_before_the_decision_keeps_the_window_up() {
        let t0 = Instant::now();
        let (mut sign_in, _) = start();
        first_frames(&mut sign_in, t0);
        // The user minimises it, then restores it from the taskbar.
        sign_in.observe(after(t0, 1500), 40, UNFOCUSED, MINIMISED);
        assert!(!sign_in.done());
        sign_in.observe(after(t0, 2500), 41, FOCUSED, SHOWN);
        assert!(sign_in.done());
        assert_eq!(sign_in.decide(after(t0, 4000), true, false), None);
    }

    #[test]
    fn a_click_or_key_press_keeps_the_window_up() {
        let t0 = Instant::now();
        let (mut sign_in, _) = start();
        first_frames(&mut sign_in, t0);
        sign_in.user_input();
        assert_eq!(sign_in.decide(after(t0, 4000), true, false), None);
        assert!(sign_in.done());
    }
}

/// At a sign-in start, only a warning or error banner keeps the window up
/// or brings it back; update news and the feedback ask do not.
#[test]
fn only_warning_and_error_banners_need_the_user() {
    let ctx = egui::Context::default();
    theme::install(&ctx, i18n::Lang::En);
    let drawn = |color: Option<egui::Color32>| {
        let mut shown = false;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1000.0, 640.0),
            )),
            ..Default::default()
        };
        ctx.run_ui(input, |ui| {
            if let Some(color) = color {
                widgets::banner(ui, color, Icon::Warning, "Title", "Body", 0.0, |_| {});
            }
            shown = widgets::warning_shown(ui.ctx());
        })
        .drop_without_applying_deltas();
        shown
    };
    // The fonts are in from the second pass.
    assert!(!drawn(None));
    assert!(!drawn(Some(ACCENT)), "update news, the feedback ask");
    assert!(drawn(Some(WARNING)));
    assert!(drawn(Some(DANGER)));
    // Only for the pass that drew it.
    assert!(!drawn(None));
}

#[test]
fn a_segmented_choice_keeps_its_pill_when_the_page_moves() {
    #[derive(Clone, Copy)]
    struct Place {
        space_above: f32,
        notice_above: bool,
        space_left: f32,
    }

    let ctx = egui::Context::default();
    theme::install(&ctx, i18n::Lang::En);
    let options = [(0, "Landscape"), (1, "Portrait")];
    let top = Place {
        space_above: 100.0,
        notice_above: false,
        space_left: 0.0,
    };
    let scrolled = Place {
        space_above: 60.0,
        ..top
    };
    let under_notice = Place {
        notice_above: true,
        ..top
    };
    let moved_right = Place {
        space_left: 50.0,
        ..top
    };
    let mut time = 0.0;
    let mut pill_x = |place: Place, mut value: i32| -> f32 {
        pill_x_a_second_later(&ctx, &mut time, |ui| {
            if place.notice_above {
                ui.label("Notice");
            }
            ui.add_space(place.space_above);
            ui.horizontal(|ui| {
                ui.add_space(place.space_left);
                widgets::segmented(ui, "orientation", &mut value, &options);
            });
        })
    };

    let landscape = pill_x(top, 0);
    pill_x(scrolled, 1);
    let portrait = pill_x(scrolled, 1);
    assert!(portrait > landscape);
    assert_eq!(pill_x(top, 1), portrait);

    pill_x(under_notice, 0);
    pill_x(under_notice, 0);
    assert_eq!(pill_x(top, 0), landscape);

    assert_eq!(pill_x(moved_right, 0), landscape + 50.0);
}

#[test]
fn a_segmented_pill_stays_in_the_control_when_an_option_goes_away() {
    let ctx = egui::Context::default();
    theme::install(&ctx, i18n::Lang::En);
    let with_auto = [(0, "Automatic"), (1, "Auto"), (2, "BGRA"), (3, "YUV420")];
    let without_auto = [(0, "Automatic"), (2, "BGRA"), (3, "YUV420")];
    let mut time = 0.0;
    let mut pill_x = |options: &[(i32, &str)], mut value: i32| -> f32 {
        pill_x_a_second_later(&ctx, &mut time, |ui| {
            widgets::segmented(ui, "encoder-input", &mut value, options);
        })
    };

    pill_x(&with_auto, 1);
    pill_x(&with_auto, 3);
    let once_auto_is_gone = pill_x(&without_auto, 3);
    assert_eq!(once_auto_is_gone, pill_x(&without_auto, 3));
}

#[test]
fn keyboard_focus_stays_on_its_segment_when_an_option_goes_away() {
    let ctx = egui::Context::default();
    theme::install(&ctx, i18n::Lang::En);
    let with_auto = [(0, "Automatic"), (1, "Auto"), (2, "BGRA"), (3, "YUV420")];
    let without_auto = [(0, "Automatic"), (2, "BGRA"), (3, "YUV420")];
    let mut value = 1;
    let mut time = 0.0;
    let mut press = |key: Option<egui::Key>, value: &mut i32| {
        time += 1.0;
        let events = key
            .map(|key| egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            })
            .into_iter()
            .collect();
        let input = egui::RawInput {
            time: Some(time),
            events,
            ..Default::default()
        };
        let options: &[(i32, &str)] = if *value == 1 {
            &with_auto
        } else {
            &without_auto
        };
        ctx.run_ui(input, |ui| {
            widgets::segmented(ui, "encoder-input", value, options);
        })
        .drop_without_applying_deltas();
    };

    press(None, &mut value);
    // Tab to Automatic, Auto, then BGRA, and choose it.
    for _ in 0..3 {
        press(Some(egui::Key::Tab), &mut value);
    }
    press(Some(egui::Key::Enter), &mut value);
    assert_eq!(value, 2);
    // Auto is gone, so BGRA moves into Auto's place. Enter again keeps BGRA.
    press(None, &mut value);
    press(Some(egui::Key::Enter), &mut value);
    assert_eq!(value, 2);
}

fn pill_x_a_second_later(
    ctx: &egui::Context,
    time: &mut f64,
    draw: impl FnMut(&mut egui::Ui),
) -> f32 {
    *time += 1.0;
    let input = egui::RawInput {
        time: Some(*time),
        ..Default::default()
    };
    let output = ctx.run_ui(input, draw);
    let x = output
        .shapes
        .iter()
        .find_map(|clipped| match &clipped.shape {
            egui::Shape::Rect(r) if r.fill == SURFACE_HOVER => Some(r.rect.left()),
            _ => None,
        })
        .expect("the selected pill is drawn");
    output.drop_without_applying_deltas();
    x
}

#[test]
fn choosing_mirror_never_silently_switches_to_the_primary_monitor() {
    let output = r"\\.\DISPLAY2";
    assert_eq!(mode_target(output, output, false), None);
    assert_eq!(mode_target("", "", false), None);
    assert_eq!(
        mode_target(output, output, true),
        Some(CAPTURE_VIRTUAL_SENTINEL)
    );
    assert_eq!(mode_target(CAPTURE_VIRTUAL_SENTINEL, output, true), None);
    assert_eq!(
        mode_target(CAPTURE_VIRTUAL_SENTINEL, output, false),
        Some(output)
    );
    assert_eq!(mode_target(CAPTURE_VIRTUAL_SENTINEL, "", false), Some(""));
}

/// Each computer has its own switch in the file, and only a Mac's starts off.
#[test]
fn the_sound_starts_on_the_mac_but_on_the_ipad_of_a_pc() {
    let settings = SettingsFile::default();
    assert!(!settings.sound_on_device(true));
    assert!(settings.sound_on_device(false));
}

/// Where the row under a [`widgets::fold`] of 300 points is, after each of
/// `steps`: whether it is open, and for how many sixtieths of a second.
fn under_the_fold(reduced: bool, steps: &[(bool, usize)]) -> Vec<f32> {
    let ctx = egui::Context::default();
    widgets::set_reduced_motion(&ctx, reduced);
    let mut time = 0.0;
    let mut places = Vec::new();
    // Closed, and opened once to its full height.
    for &(open, frames) in [(false, 2), (true, 60), (false, 60)].iter().chain(steps) {
        for _ in 0..frames {
            time += 1.0 / 60.0;
            let input = egui::RawInput {
                time: Some(time),
                ..Default::default()
            };
            let mut place = (0.0, 0.0);
            ctx.run_ui(input, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                let above = ui.label("above").rect.top();
                widgets::fold(ui, "fold", open, |ui| {
                    ui.allocate_space(egui::vec2(100.0, 300.0));
                });
                place = (above, ui.label("under").rect.top());
            })
            .drop_without_applying_deltas();
            places.push(place);
        }
    }
    let first = places[0];
    assert!(
        places.iter().all(|place| place.0 == first.0),
        "what is above moved"
    );
    places
        .iter()
        .skip(122)
        .map(|place| place.1 - first.1)
        .collect()
}

#[test]
fn a_fold_moves_only_what_is_under_it_and_turns_around_where_it_is() {
    let opened = under_the_fold(false, &[(true, 30)]);
    assert!(opened.windows(2).all(|w| w[1] >= w[0]), "{opened:?}");
    assert_eq!(opened[0], 0.0);
    assert_eq!(opened[13], 300.0);

    // Clicked again on its way: it goes back from where it is.
    let turned = under_the_fold(false, &[(true, 5), (false, 5), (true, 30)]);
    assert!(turned[4] > 100.0 && turned[4] < 300.0, "{turned:?}");
    let furthest = turned
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f32::max);
    assert!(furthest < 80.0, "it jumped by {furthest}: {turned:?}");
    assert!(turned[9] < turned[4] && turned[9] > 0.0, "{turned:?}");
    assert_eq!(turned.last(), Some(&300.0));

    // With reduced motion it is there at once.
    assert_eq!(
        under_the_fold(true, &[(true, 2), (false, 2)]),
        [300.0, 300.0, 0.0, 0.0]
    );
}

/// Restoring a monitor's refresh rate after the second screen is a Windows
/// fix. Linux lists only what changed on Linux.
#[test]
fn only_windows_hears_of_its_refresh_rate_fix() {
    let rates = "Your monitors keep their own refresh rate";
    let lists = |platform| {
        crate::whats_new::latest_page("0.4.0", platform)
            .fixes
            .iter()
            .any(|thing| thing.title["en"] == rates)
    };
    assert!(lists(Platform::Windows));
    assert!(!lists(Platform::Linux));
    assert!(!lists(Platform::Mac));
}

/// Windows and the Mac mirror while the second screen is down. Linux shares
/// nothing, and the home page and the tray say so.
#[test]
fn a_second_screen_that_didnt_start_is_said_as_it_is_on_each_platform() {
    use super::home::after_second_screen_failed;
    assert_eq!(
        after_second_screen_failed(Platform::Linux),
        (false, "Screen sharing stopped")
    );
    for platform in [Platform::Windows, Platform::Mac] {
        assert_eq!(
            after_second_screen_failed(platform),
            (true, "Mirroring for now")
        );
    }
}

/// A device that shows only its buttons is connected: it switches to Mirror,
/// and isn't told to connect.
#[test]
fn the_wayland_monitor_choice_says_what_it_waits_for() {
    use super::settings_advanced::wayland_choose_note;
    use crate::control::Presence;
    let switch = Some("Switch to Mirror to choose a screen.");
    assert_eq!(
        wayland_choose_note(Presence::Nobody, false),
        Some("Connect your device to choose a screen.")
    );
    assert_eq!(wayland_choose_note(Presence::Buttons, false), switch);
    for heard in [true, false] {
        assert_eq!(
            wayland_choose_note(Presence::Watching { heard }, false),
            switch
        );
        assert_eq!(
            wayland_choose_note(Presence::Watching { heard }, true),
            None
        );
    }
}

/// Deck that waits for desktop access says where to allow it, and never what
/// it does, which no device was told of yet.
#[test]
fn a_deck_card_that_waits_for_access_points_to_settings() {
    use super::home::deck_card_body;
    assert_eq!(
        deck_card_body(Platform::Linux, true),
        "Turn it on in Settings first"
    );
    assert_eq!(
        deck_card_body(Platform::Linux, false),
        "Big buttons for your PC"
    );
    assert_eq!(
        deck_card_body(Platform::Windows, false),
        "Big buttons for your PC"
    );
    assert_eq!(
        deck_card_body(Platform::Mac, false),
        "Big buttons for your Mac"
    );
}

/// What blocked Linux choices, a missing tray, the first close to the tray and
/// a stopped second screen say is translated in every language.
#[test]
fn linux_explanations_are_translated_in_every_language() {
    use crate::i18n::{self, Lang};
    let keys = [
        "Turn on Deck below to use it.",
        "Graphics tablet needs /dev/uinput on Wayland. Allow access for your user and reopen EternalMonitor.",
        "Turn on Touch, mouse and keyboard below to use Graphics tablet.",
        "Switch to Mirror to choose a screen.",
        "Connect your device to choose a screen.",
        "Your desktop has no system tray right now, so closing the window quits EternalMonitor.",
        "Your iPad stays connected. Click the EternalMonitor icon in the system tray to come back.",
        "Click the EternalMonitor icon in the system tray to come back.",
        "Your iPad shows no picture until you try again.",
        "Turn it on in Settings first",
        "Screen sharing stopped",
        "Still running",
    ];
    assert_eq!(Lang::ALL.len(), 11);
    for lang in Lang::ALL {
        i18n::activate(lang);
        for key in keys {
            let shown = i18n::tr(key);
            assert!(!shown.trim().is_empty(), "{}: {key:?}", lang.code());
            assert_eq!(shown == key, lang == Lang::En, "{}: {key:?}", lang.code());
        }
    }
    i18n::activate(Lang::En);
}
