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
        .env("ETERNAL_TRANSPORT_V3", "0")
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

/// What the repair wrote in place of the person's own value.
const WROTE: &str = "GpuPreference=1;";

/// The app's folders in the middle of a repair, at `stage`.
struct Left {
    dir: std::path::PathBuf,
    settings: std::path::PathBuf,
    log: std::path::PathBuf,
    value: std::path::PathBuf,
}

impl Left {
    fn new(name: &str, before: Option<&str>, stage: ResumeStage) -> Self {
        let dir = std::env::temp_dir().join(format!("em-card-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let data = dir.join("EternalMonitor");
        std::fs::create_dir_all(&data).unwrap();
        let left = Self {
            settings: data.join("settings.json"),
            log: data.join("logs").join("eternal-host-session.log"),
            value: dir.join("graphics-card.txt"),
            dir,
        };
        std::fs::write(&left.value, WROTE).unwrap();
        let settings = SettingsFile {
            check_for_updates: false,
            fix_resume: Some(Resume {
                problem: Problem::Picture,
                lines: Vec::new(),
                card: "Another graphics card".into(),
                froze: true,
                before: Before {
                    value: before.map(Into::into),
                    switch: None,
                    wrote: Some(WROTE.into()),
                },
                stage,
            }),
            ..Default::default()
        };
        std::fs::write(&left.settings, serde_json::to_string(&settings).unwrap()).unwrap();
        left
    }

    fn stage(&self) -> Option<ResumeStage> {
        let saved: SettingsFile = serde_json::from_str(&read(&self.settings)).unwrap();
        saved.fix_resume.map(|resume| resume.stage)
    }

    fn start(&self) -> ExitStatus {
        start(&self.dir, &self.value)
    }

    fn log(&self) -> String {
        read(&self.log)
    }

    /// The failure reporters outlive their apps, and clear up at the end.
    fn clear_up(self) {
        let crash = self.dir.join("EternalMonitor").join("crash");
        let reporting = || std::fs::read_dir(&crash).is_ok_and(|mut left| left.next().is_some());
        let end = Instant::now() + LIMIT;
        while reporting() || std::fs::remove_dir_all(&self.dir).is_err() {
            assert!(Instant::now() < end, "it still runs: {}", self.log());
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// The person picked another card in Windows since. That stays, and the app
/// goes on with it.
#[test]
fn a_card_the_person_picked_since_stays() {
    let left = Left::new("theirs", None, ResumeStage::Proving);
    std::fs::write(&left.value, "GpuPreference=2;").unwrap();
    // An ordinary start, which ends early here.
    assert!(!left.start().success());
    assert_eq!(read(&left.value), "GpuPreference=2;");
    assert_eq!(left.stage(), Some(ResumeStage::Back), "only the report");
    assert!(!left.log().contains("Started by Restart EternalMonitor"));
    left.clear_up();
}

/// Nothing can be written to the settings: the card goes back all the same,
/// and no start hands over to a next one that would do the same again.
#[test]
fn settings_that_cannot_be_written_never_restart_the_app() {
    use std::os::windows::fs::OpenOptionsExt;
    const SHARE_READ: u32 = 1;
    let left = Left::new("locked", None, ResumeStage::Proving);
    let held = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(SHARE_READ)
        .open(&left.settings)
        .unwrap();
    for start in 1..=2 {
        assert!(!left.start().success(), "start {start} goes on by itself");
        assert_eq!(
            std::fs::read_to_string(&left.value).ok(),
            None,
            "it is back"
        );
        assert_eq!(left.stage(), Some(ResumeStage::Proving));
        assert!(!left.log().contains("Started by Restart EternalMonitor"));
    }
    drop(held);
    left.clear_up();
}

#[test]
fn an_app_that_ends_before_its_window_gets_its_card_back() {
    for (name, before) in [("none", None), ("own", Some("SwapEffectUpgradeEnable=1;"))] {
        // As "Restart and try it" leaves it.
        let left = Left::new(name, before, ResumeStage::Prove);

        // The first start tries the card, and ends on it.
        assert!(!left.start().success());
        assert_eq!(
            left.stage(),
            Some(ResumeStage::Proving),
            "noted before it ended"
        );
        assert_eq!(read(&left.value), WROTE, "it had its chance");

        // The next one puts the card back, starts a copy, and leaves.
        assert!(left.start().success(), "{}", left.log());
        assert_eq!(std::fs::read_to_string(&left.value).ok().as_deref(), before);
        assert_eq!(
            left.stage(),
            Some(ResumeStage::Back),
            "the window tells how it went"
        );

        // That copy is an ordinary start, which ends early here too.
        let end = Instant::now() + LIMIT;
        while !left.log().contains("Simulated early failure") {
            assert!(Instant::now() < end, "no copy started: {}", left.log());
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(left.log().contains("Started by Restart EternalMonitor"));
        assert_eq!(left.stage(), Some(ResumeStage::Back));
        left.clear_up();
    }
}
