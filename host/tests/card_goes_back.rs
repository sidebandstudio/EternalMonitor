//! An app that ends on the other graphics card before it has a window gets
//! its own card back at the next start. The real binary, started as after
//! "Restart and try it", and ending early each time. Headless, like
//! `second_launch`, and Windows' graphics card setting is a file here.
#![cfg(windows)]

use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use eternal_host::fix::{Before, Problem, Resume, ResumeStage};
use eternal_host::settings::SettingsFile;

const LIMIT: Duration = Duration::from_secs(60);

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

/// Starts the app, which ends by itself.
fn start(app_data: &Path, value: &Path) -> ExitStatus {
    let mut app = Command::new(env!("CARGO_BIN_EXE_eternal-host"))
        .arg("0")
        .env("APPDATA", app_data)
        .env("ETERNAL_HEADLESS", "1")
        .env("ETERNAL_CAPTURE", "synthetic")
        .env("ETERNAL_ENCODER", "libx264")
        .env("ETERNAL_GPU_VALUE_FILE", value)
        .env("ETERNAL_SIMULATE_STARTUP_FAILURE", "early-error-quiet")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let end = Instant::now() + LIMIT;
    loop {
        if let Some(status) = app.try_wait().unwrap() {
            return status;
        }
        if Instant::now() > end {
            let _ = app.kill();
            let _ = app.wait();
            panic!("the app didn't end by itself");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn an_app_that_ends_before_its_window_gets_its_card_back() {
    for (n, before) in [None, Some("SwapEffectUpgradeEnable=1;")]
        .into_iter()
        .enumerate()
    {
        let dir = std::env::temp_dir().join(format!("em-card-back-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let data = dir.join("EternalMonitor");
        std::fs::create_dir_all(&data).unwrap();
        let settings = data.join("settings.json");
        let log = data.join("logs").join("eternal-host-session.log");
        let value = dir.join("graphics-card.txt");

        // As "Restart and try it" leaves it.
        std::fs::write(&value, "GpuPreference=1;").unwrap();
        let left = SettingsFile {
            check_for_updates: false,
            fix_resume: Some(Resume {
                problem: Problem::Picture,
                lines: Vec::new(),
                card: "Another graphics card".into(),
                froze: true,
                before: Before {
                    value: before.map(Into::into),
                    switch: None,
                },
                stage: ResumeStage::Prove,
            }),
            ..Default::default()
        };
        std::fs::write(&settings, serde_json::to_string(&left).unwrap()).unwrap();
        let stage = || {
            let saved: SettingsFile = serde_json::from_str(&read(&settings)).unwrap();
            saved.fix_resume.map(|resume| resume.stage)
        };

        // The first start tries the card, and ends on it.
        assert!(!start(&dir, &value).success());
        assert_eq!(stage(), Some(ResumeStage::Proving), "noted before it ended");
        assert_eq!(read(&value), "GpuPreference=1;", "it had its chance");

        // The next one puts the card back, starts a copy, and leaves.
        assert!(start(&dir, &value).success(), "{}", read(&log));
        assert_eq!(std::fs::read_to_string(&value).ok().as_deref(), before);
        assert_eq!(
            stage(),
            Some(ResumeStage::Back),
            "the window tells how it went"
        );

        // That copy is an ordinary start, which ends early here too.
        let end = Instant::now() + LIMIT;
        while !read(&log).contains("Simulated early failure") {
            assert!(Instant::now() < end, "no copy started: {}", read(&log));
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(read(&log).contains("Started by Restart EternalMonitor"));
        assert_eq!(stage(), Some(ResumeStage::Back));
        // The failure reporters outlive their apps, and clear up at the end.
        let crash = data.join("crash");
        let reporting = || std::fs::read_dir(&crash).is_ok_and(|mut left| left.next().is_some());
        let end = Instant::now() + LIMIT;
        while reporting() || std::fs::remove_dir_all(&dir).is_err() {
            assert!(Instant::now() < end, "it still runs: {}", read(&log));
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}
