use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Deserializer, Serialize};
use tracing::{info, warn};

use crate::star::StarAsk;

const SETTINGS_FILE_NAME: &str = "settings.json";
const APP_FOLDER: &str = crate::build_identity::NAME;
/// Beside the settings since [`SettingsFile::leave_old_input`] looked at them.
const INPUT_RECORD: &str = "encoder-input.txt";
/// When 0.3.4 came out, in seconds since 1970: the first version whose new
/// installs start with Automatic as the encoder input.
const AUTOMATIC_SINCE: u64 = 1793742701;

/// An iPad as it calls itself, with the id it sends when it connects.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnownIpad {
    pub id: u64,
    pub name: String,
    /// Not in a file from before this was kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iphone: Option<bool>,
    /// When it was connected last, in seconds since 1970.
    #[serde(default)]
    pub last_seen: Option<u64>,
    /// Its own settings as it said them last, to show while it is away.
    #[serde(default, deserialize_with = "read_known_settings")]
    pub settings: Vec<KnownSetting>,
}

/// One of an iPad's own settings, as the wire has it (`DEVICE_TOUCH` and the
/// others).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnownSetting {
    pub kind: u8,
    pub value: Vec<u8>,
}

/// Whether an iPad fills its screen in Mirror, by the id it sends when it
/// connects.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IpadFit {
    pub ipad: u64,
    pub fill: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SettingsFile {
    pub bitrate_mbps: f32,
    pub target_fps: u32,
    /// What was picked under Picture, whose numbers are the two above.
    /// `None` for numbers set by hand, and before there was a choice.
    #[serde(default, deserialize_with = "read_picture")]
    pub picture: Option<crate::picture::Picture>,
    #[serde(default = "default_max_dgram")]
    pub max_dgram: u16,
    #[serde(default)]
    pub target_ip: Option<String>,
    #[serde(default)]
    pub encoder_override: Option<String>,
    /// Saved as `encoder_input`, and `encoder_input_automatic` for
    /// Automatic (see [`saved_input`]).
    #[serde(flatten, with = "saved_input")]
    pub encoder_input: crate::encoder::input::EncoderInput,
    #[serde(default = "default_true")]
    pub check_for_updates: bool,
    /// On a Beta build: newer Betas are offered too. Off: only stable
    /// releases.
    #[serde(default = "default_true")]
    pub beta_updates: bool,
    /// The same on a finished version, where only the user turns it on.
    #[serde(default)]
    pub try_beta: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub browser_viewer: bool,
    /// DXGI `DeviceName` of the capture display (e.g. `\\.\DISPLAY3`).
    /// `None` means auto (primary monitor).
    #[serde(default)]
    pub capture_display: Option<String>,
    /// The monitor Mirror shows, kept while Second screen is chosen and
    /// `capture_display` says so instead. `None` means the primary one.
    #[serde(default)]
    pub mirror_display: Option<String>,
    /// Use the iPad for absolute input, without capturing a display.
    #[serde(default)]
    pub tablet_mode: bool,
    /// DXGI `DeviceName` of the display the tablet maps to. `None` means
    /// the primary monitor.
    #[serde(default)]
    pub tablet_display: Option<String>,
    /// The tablet's Pencil has a ring around it on that monitor.
    #[serde(default = "default_true")]
    pub tablet_ring: bool,
    /// Linux desktop permissions are a user choice, independent of a
    /// paired device's own rights. An older settings file grants none.
    #[cfg(target_os = "linux")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linux_access: Option<crate::capture::linux::Access>,
    /// PCI vendor, device and slot, never a user-supplied device path.
    #[cfg(target_os = "linux")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linux_graphics_card: Option<String>,
    /// Landscape preset for devices without a saved size. Never a raw mode
    /// line read from the settings file.
    #[cfg(target_os = "linux")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linux_default_size: Option<(u32, u32)>,
    /// Prefer H.265/HEVC when the connected client can decode it.
    /// Off by default on Windows until verified on real encoder hardware; on
    /// by default on macOS, where the direct VideoToolbox encoder needs HEVC
    /// to reach 120 fps at a legal level.
    #[serde(default = "default_hevc_enabled")]
    pub hevc_enabled: bool,
    #[serde(default = "default_true")]
    pub stream_audio: bool,
    /// The same on a Mac, whose sound stays on the Mac until the user
    /// chooses the device.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stream_mac_audio: bool,
    /// The PC plays its sound too while the device does, as it always did
    /// before there was a choice. A new install starts without.
    #[serde(default = "default_true")]
    pub pc_plays_too: bool,
    /// The same on a Mac, which was always silent then.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mac_plays_too: bool,
    #[serde(default = "default_true")]
    pub require_pairing: bool,
    #[serde(default)]
    pub auth_token_hex: String,
    /// Troubleshooting: which network the stream listens on.
    #[serde(default, deserialize_with = "read_listen_on")]
    pub listen_on: crate::network::ListenOn,
    /// Ask the virtual display driver to offer the connected iPad's native
    /// resolution/refresh (writes vdd_settings.xml before enabling it).
    #[serde(default = "default_true")]
    pub vdd_match_resolution: bool,
    /// Which way up the second screen stands while it matches the iPad:
    /// Landscape, or Portrait for a tall screen.
    #[serde(default, deserialize_with = "read_orientation")]
    pub vdd_orientation: crate::vdd_settings::Orientation,
    pub start_on_boot: bool,
    /// A new install that hasn't answered "Open EternalMonitor when Windows
    /// starts?" yet, asked once after the first picture.
    #[serde(default)]
    pub ask_start_on_boot: bool,
    /// The short tour comes with the first picture: on a new install, or
    /// asked for in Help while no iPad was there.
    #[serde(default)]
    pub tour_due: bool,
    /// The last version What's new told about. `None` before there was one.
    #[serde(default)]
    pub whats_new_seen: Option<String>,
    /// How far the first start of a new install has got. Older settings have
    /// none, so nobody who already uses the app sees it.
    #[serde(default, deserialize_with = "read_welcome")]
    pub welcome: Welcome,
    /// An iPad without a size of its own chosen gets Normal text on the
    /// second screen, not the size with the most room. Only on a PC that
    /// started with it: older versions kept no list of the iPads they had
    /// seen, and an update changes nobody's picture.
    #[serde(default)]
    pub new_ipads_normal_text: bool,
    /// The iPad that showed a picture last, so the home page can wait for it
    /// by name.
    #[serde(default, deserialize_with = "read_last_ipad")]
    pub last_ipad: Option<KnownIpad>,
    /// The iPads someone chose Fill or the whole picture for, in Mirror.
    #[serde(default, deserialize_with = "read_ipad_fit")]
    pub ipad_fit: Vec<IpadFit>,
    /// Closing the window leaves the host in the system tray. On unless
    /// turned off, for settings saved before it existed too.
    #[serde(default = "default_true")]
    pub keep_running_in_tray: bool,
    /// Programs on this PC see a camera, and can ask for an iPad's.
    #[serde(default = "default_true")]
    pub camera_for_calls: bool,
    /// The tray icon has been used, or the note about it was shown after a
    /// close to the tray: that note comes once.
    #[serde(default)]
    pub tray_icon_used: bool,
    /// Streaming sessions of five minutes or more, counted up to the
    /// one-time "How's EternalMonitor working for you?" card.
    #[serde(default)]
    pub feedback_sessions: u32,
    /// The card was answered (Send feedback or Not now), or feedback was
    /// sent another way. It never shows again.
    #[serde(default)]
    pub feedback_ask_done: bool,
    /// The GitHub star was clicked, in Settings or anywhere else: it is
    /// filled since, and nobody asks for it.
    #[serde(default)]
    pub star_clicked: bool,
    /// The days counted up to the question about a star, and its answers.
    #[serde(default, skip_serializing_if = "StarAsk::is_new")]
    pub star_ask: StarAsk,
    /// macOS: capture the real screen, on a second-screen virtual display
    /// while a client is connected (mirroring the main display otherwise).
    /// Off by default: the macOS host then streams its synthetic test
    /// pattern, and nothing creates a display by itself.
    /// Left out of the file while it is off, so the Windows file is as it was.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mac_second_screen: bool,
    /// macOS: how long a second-screen display outlives its client, counted
    /// from the disconnect, so a short disconnect or restart leaves the
    /// user's windows where they are. At least 5 s (`MIN_GRACE`); 0 means
    /// that minimum.
    #[serde(
        default = "default_second_screen_grace_secs",
        skip_serializing_if = "is_default_second_screen_grace"
    )]
    pub mac_second_screen_grace_secs: u32,
    /// Troubleshooting: how the window is drawn, from the next start.
    #[serde(default, deserialize_with = "read_window_drawing")]
    pub window_drawing: crate::troubleshooting::WindowDrawing,
    /// A graphics card switch made from the home page, for its outcome
    /// after the relaunch and for Undo.
    #[serde(default, deserialize_with = "read_gpu_switch")]
    pub gpu_switch: Option<crate::gpu_preference::SwitchRecord>,
    /// A repair that restarts the app on the other graphics card, for the
    /// next start.
    #[serde(default, deserialize_with = "read_fix_resume")]
    pub fix_resume: Option<crate::fix::Resume>,
    /// The window's language: a code such as `de`, `system` for the
    /// Windows display language, or none until one is picked in the app,
    /// when the installer's choice applies (see `i18n::resolve`).
    #[serde(default)]
    pub language: Option<String>,
    /// The private connection (v3). On unless the file says no, which nothing
    /// in the app writes, and not written while on.
    #[serde(default = "default_true", skip_serializing_if = "Clone::clone")]
    pub transport_v3: bool,
    /// What the user calls this computer on their iPads, or none for the
    /// suggestion (see `computer_name`).
    #[serde(default)]
    pub computer_name: Option<String>,
}

/// The first start leads from here to the first picture, once.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Welcome {
    /// Seen, skipped or never due.
    #[default]
    Over,
    /// The iPhone or iPad may not have the app yet.
    GetApp,
    Connect,
}

fn default_true() -> bool {
    true
}

pub fn default_hevc_enabled() -> bool {
    crate::capture::shares_this_mac()
}

/// The last settings each file was read or saved with successfully, by path.
static LAST_GOOD: parking_lot::Mutex<std::collections::BTreeMap<PathBuf, SettingsFile>> =
    parking_lot::Mutex::new(std::collections::BTreeMap::new());

fn remember_good(path: &std::path::Path, settings: &SettingsFile) {
    LAST_GOOD
        .lock()
        .insert(path.to_path_buf(), settings.clone());
}

/// How long the start waits for a file that can't be read: another program can
/// hold it for a moment, or be writing it.
const READ_AGAIN: Duration = Duration::from_secs(2);

/// Why the app started without the settings that are in its file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Trouble {
    /// It is there and can't be read. This run never saves over it.
    Unreadable,
    /// It was read and is no settings file. It is copied before the next save.
    Damaged,
}

/// The files a run started without, by path.
static TROUBLE: parking_lot::Mutex<std::collections::BTreeMap<PathBuf, Trouble>> =
    parking_lot::Mutex::new(std::collections::BTreeMap::new());

fn trouble(path: &Path) -> Option<Trouble> {
    TROUBLE.lock().get(path).copied()
}

/// The settings file couldn't be read at the start, so nothing is saved.
pub fn left_alone() -> bool {
    settings_path().is_some_and(|path| trouble(&path) == Some(Trouble::Unreadable))
}

/// The settings in `path`, or none where there is no file.
fn read_file(path: &Path) -> Result<Option<SettingsFile>, (Trouble, String)> {
    let damaged = |error: String| (Trouble::Damaged, error);
    let settings = match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|error| damaged(error.to_string()))?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err((Trouble::Unreadable, error.to_string())),
    };
    remember_good(path, &settings);
    Ok(Some(settings))
}

/// Copies a damaged settings file beside itself, under a name nothing has yet.
fn keep_damaged(path: &Path) -> std::io::Result<()> {
    let name = |number: u32| path.with_file_name(format!("settings.damaged-{number}.json"));
    let copy = (1..).map(name).find(|copy| !copy.exists());
    let copy = copy.expect("a free number");
    match fs::copy(path, &copy) {
        Ok(_) => {
            info!(copy = %copy.display(), "Kept a copy of the damaged settings.json");
            Ok(())
        }
        // Gone meanwhile: nothing is lost by a new one.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => {
            let _ = fs::remove_file(&copy);
            Err(error)
        }
    }
}

fn default_second_screen_grace_secs() -> u32 {
    60
}

fn is_default_second_screen_grace(secs: &u32) -> bool {
    *secs == default_second_screen_grace_secs()
}

/// A newer version may have saved an option this one doesn't know. Consume
/// the whole value so the rest of the file, including pairing, still loads.
fn enum_or_default<'de, D, T>(deserializer: D, setting: &'static str) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: serde::de::DeserializeOwned + Default,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).unwrap_or_else(|_| {
        // A value or parse error can include a private adapter name.
        warn!(
            setting,
            "Unknown value in settings.json — using the default"
        );
        T::default()
    }))
}

fn read_picture<'de, D: Deserializer<'de>>(
    d: D,
) -> Result<Option<crate::picture::Picture>, D::Error> {
    enum_or_default(d, "picture")
}

fn read_listen_on<'de, D: Deserializer<'de>>(d: D) -> Result<crate::network::ListenOn, D::Error> {
    enum_or_default(d, "listen_on")
}

fn read_orientation<'de, D: Deserializer<'de>>(
    d: D,
) -> Result<crate::vdd_settings::Orientation, D::Error> {
    enum_or_default(d, "vdd_orientation")
}

fn read_last_ipad<'de, D: Deserializer<'de>>(d: D) -> Result<Option<KnownIpad>, D::Error> {
    enum_or_default(d, "last_ipad")
}

/// An iPad whose entry can't be read is left out, and the others stay.
fn read_ipad_fit<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<IpadFit>, D::Error> {
    readable(d, "ipad_fit")
}

/// The same for the settings an iPad said last: the iPad itself stays.
fn read_known_settings<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<KnownSetting>, D::Error> {
    readable(d, "last_ipad.settings")
}

fn readable<'de, D, T>(d: D, setting: &'static str) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    let saved: Vec<serde_json::Value> = enum_or_default(d, setting)?;
    Ok(saved
        .into_iter()
        .filter_map(|one| serde_json::from_value(one).ok())
        .collect())
}

fn read_welcome<'de, D: Deserializer<'de>>(d: D) -> Result<Welcome, D::Error> {
    enum_or_default(d, "welcome")
}

fn read_window_drawing<'de, D: Deserializer<'de>>(
    d: D,
) -> Result<crate::troubleshooting::WindowDrawing, D::Error> {
    enum_or_default(d, "window_drawing")
}

fn read_fix_resume<'de, D: Deserializer<'de>>(
    d: D,
) -> Result<Option<crate::fix::Resume>, D::Error> {
    enum_or_default(d, "fix_resume")
}

/// An unrecognized switch still has valid Undo data. Only a choice we
/// understand can be checked against Windows after relaunch, even when
/// the saved choice defaults to Automatic and Windows has no entry.
fn read_gpu_switch<'de, D: Deserializer<'de>>(
    d: D,
) -> Result<Option<crate::gpu_preference::SwitchRecord>, D::Error> {
    use crate::gpu_preference::{Preference, SwitchRecord};

    #[derive(Deserialize)]
    struct SavedSwitch {
        before: Option<String>,
        #[serde(default, deserialize_with = "read_preference")]
        preference: Option<Preference>,
        gpu: String,
        #[serde(default)]
        checking: bool,
        #[serde(default)]
        failed: bool,
    }

    fn read_preference<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Preference>, D::Error> {
        enum_or_default(d, "gpu_switch.preference")
    }

    Ok(
        Option::<SavedSwitch>::deserialize(d)?.map(|saved| SwitchRecord {
            before: saved.before,
            preference: saved.preference.unwrap_or_default(),
            gpu: saved.gpu,
            checking: saved.checking && saved.preference.is_some(),
            failed: saved.failed,
        }),
    )
}

/// The encoder input on disk. `encoder_input` keeps to the values every
/// version reads (auto, bgra, yuv420): a version that can't read one resets
/// every setting, the pairing too, as after a downgrade. A file from before
/// Automatic is read with the input it names, yuv420 for nearly every PC;
/// [`SettingsFile::leave_old_input`] changes that once. Automatic, given to fresh settings
/// or picked, is saved as yuv420 with `encoder_input_automatic`, which older
/// versions ignore, reading their default YUV420.
mod saved_input {
    use crate::encoder::input::EncoderInput;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    #[derive(Serialize, Deserialize)]
    #[serde(rename_all = "lowercase")]
    enum Saved {
        Auto,
        Bgra,
        Yuv420,
    }

    #[derive(Serialize, Deserialize)]
    struct Fields {
        #[serde(
            default,
            deserialize_with = "read_input",
            skip_serializing_if = "Option::is_none"
        )]
        encoder_input: Option<Saved>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        encoder_input_automatic: bool,
    }

    fn read_input<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Saved>, D::Error> {
        super::enum_or_default(d, "encoder_input")
    }

    pub fn serialize<S: Serializer>(
        input: &EncoderInput,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let (encoder_input, encoder_input_automatic) = match input {
            EncoderInput::Automatic => (Saved::Yuv420, true),
            EncoderInput::Auto => (Saved::Auto, false),
            EncoderInput::Bgra => (Saved::Bgra, false),
            EncoderInput::Yuv420 => (Saved::Yuv420, false),
        };
        Fields {
            encoder_input: Some(encoder_input),
            encoder_input_automatic,
        }
        .serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<EncoderInput, D::Error> {
        let fields = Fields::deserialize(deserializer)?;
        Ok(match fields.encoder_input {
            None => EncoderInput::Automatic,
            Some(Saved::Yuv420) if fields.encoder_input_automatic => EncoderInput::Automatic,
            Some(Saved::Auto) => EncoderInput::Auto,
            Some(Saved::Bgra) => EncoderInput::Bgra,
            Some(Saved::Yuv420) => EncoderInput::Yuv420,
        })
    }
}

fn default_max_dgram() -> u16 {
    eternal_wire::v2::MAX_DGRAM_SIZE as u16
}

impl Default for SettingsFile {
    fn default() -> Self {
        Self {
            bitrate_mbps: 15.0,
            target_fps: 60,
            picture: None,
            max_dgram: default_max_dgram(),
            target_ip: None,
            encoder_override: None,
            encoder_input: Default::default(),
            check_for_updates: true,
            beta_updates: true,
            try_beta: false,
            browser_viewer: false,
            capture_display: None,
            mirror_display: None,
            tablet_mode: false,
            tablet_display: None,
            tablet_ring: true,
            #[cfg(target_os = "linux")]
            linux_access: None,
            #[cfg(target_os = "linux")]
            linux_graphics_card: None,
            #[cfg(target_os = "linux")]
            linux_default_size: None,
            hevc_enabled: default_hevc_enabled(),
            stream_audio: true,
            stream_mac_audio: false,
            pc_plays_too: true,
            mac_plays_too: false,
            require_pairing: true,
            auth_token_hex: String::new(),
            listen_on: Default::default(),
            vdd_match_resolution: true,
            vdd_orientation: Default::default(),
            start_on_boot: false,
            ask_start_on_boot: false,
            tour_due: false,
            whats_new_seen: None,
            welcome: Welcome::Over,
            new_ipads_normal_text: false,
            last_ipad: None,
            ipad_fit: Vec::new(),
            keep_running_in_tray: true,
            camera_for_calls: true,
            tray_icon_used: false,
            feedback_sessions: 0,
            feedback_ask_done: false,
            star_clicked: false,
            star_ask: StarAsk::default(),
            // On a new Mac install. A saved file without the key means off.
            mac_second_screen: cfg!(target_os = "macos"),
            mac_second_screen_grace_secs: default_second_screen_grace_secs(),
            window_drawing: Default::default(),
            gpu_switch: None,
            fix_resume: None,
            language: None,
            transport_v3: true,
            computer_name: None,
        }
    }
}

impl SettingsFile {
    /// Whether the sound plays on the device rather than on this computer.
    pub fn sound_on_device(&self, mac: bool) -> bool {
        if mac {
            self.stream_mac_audio
        } else {
            self.stream_audio
        }
    }

    /// Whether this computer goes on playing while the device has its sound.
    pub fn computer_plays_too(&self, mac: bool) -> bool {
        if mac {
            self.mac_plays_too
        } else {
            self.pc_plays_too
        }
    }

    /// What a new install starts with, besides the defaults: a second screen
    /// where Windows can add one (`windows_11`), else a mirror, Normal text,
    /// the one question, the short tour, and sound that moves to the device.
    /// Settings saved by any earlier run stay as they are.
    pub fn start_new_install(&mut self, windows_11: bool) {
        if windows_11 {
            self.capture_display = Some(crate::control::CAPTURE_VIRTUAL_SENTINEL.into());
        }
        self.ask_start_on_boot = true;
        self.tour_due = true;
        // Nothing is new to someone who never had another version.
        self.whats_new_seen = Some(env!("CARGO_PKG_VERSION").into());
        self.welcome = Welcome::GetApp;
        self.new_ipads_normal_text = true;
        self.pc_plays_too = false;
    }

    /// Every version before 0.3.4 saved yuv420 as the encoder input, picked
    /// or not, and updates kept it, so NVIDIA cards went without BGRA. On a
    /// PC that had one of those versions it becomes Automatic, which changes
    /// nothing for other cards. Once: a YUV420 picked later stays, also after
    /// a downgrade. A PC whose settings folder in `dir` is newer had
    /// Automatic from the start, so there YUV420 was picked.
    pub fn leave_old_input(&mut self, dir: &Path) {
        let made = fs::metadata(dir).and_then(|dir| dir.created());
        self.leave_old_input_of(dir, made.ok());
    }

    fn leave_old_input_of(&mut self, dir: &Path, made: Option<SystemTime>) {
        use crate::encoder::input::EncoderInput;
        if trouble(&dir.join(SETTINGS_FILE_NAME)) == Some(Trouble::Unreadable) {
            // The next start does it, with what the file says.
            return;
        }
        let record = dir.join(INPUT_RECORD);
        // There already, or it can't be kept: then nothing changes.
        if fs::File::create_new(&record).is_err() {
            return;
        }
        let automatic_came = SystemTime::UNIX_EPOCH + Duration::from_secs(AUTOMATIC_SINCE);
        if self.encoder_input != EncoderInput::Yuv420 || !made.is_some_and(|at| at < automatic_came)
        {
            return;
        }
        self.encoder_input = EncoderInput::Automatic;
        if self.save_to(&dir.join(SETTINGS_FILE_NAME)).is_ok() {
            info!("Encoder input changed once from YUV420, an old version's default, to Automatic");
        } else {
            // The next start tries again.
            self.encoder_input = EncoderInput::Yuv420;
            let _ = fs::remove_file(&record);
        }
    }

    /// Whether `version` is offered Betas.
    pub fn gets_betas(&self, version: &str) -> bool {
        if crate::updates::is_beta(version) {
            self.beta_updates
        } else {
            self.try_beta
        }
    }

    /// Upgrade old settings once, before networking starts. An invalid or
    /// missing secret is replaced; entropy failures never disable pairing.
    pub fn ensure_auth_token(&mut self) -> Result<[u8; 16], getrandom::Error> {
        if let Some(token) = crate::pairing::parse_token(&self.auth_token_hex) {
            return Ok(token);
        }
        let token = crate::pairing::new_token()?;
        self.auth_token_hex = crate::pairing::token_hex(&token);
        let _ = self.save();
        Ok(token)
    }

    /// Load settings from `%APPDATA%/EternalMonitor/settings.json`, see
    /// [`Self::load_from`].
    pub fn load() -> Self {
        let Some(path) = settings_path() else {
            return Self::default();
        };
        Self::load_from(&path)
    }

    /// Reads a settings file strictly: an error instead of defaults when it
    /// cannot be read or parsed, so a live reader can keep what it had. A
    /// missing file is the defaults.
    pub fn read(path: &std::path::Path) -> Result<Self, String> {
        let settings = read_file(path).map_err(|(_, error)| error)?;
        Ok(settings.unwrap_or_default())
    }

    /// The last settings `path` was read or saved with successfully in this
    /// process.
    pub fn last_good(path: &std::path::Path) -> Option<Self> {
        LAST_GOOD.lock().get(path).cloned()
    }

    /// The settings a save carries over for the fields its caller does not
    /// edit: the file as it is, or, while it cannot be read (a partial or
    /// broken write by another program), the last values it was read with.
    /// Defaults only if it was never readable in this process.
    pub fn current_or_last_good(path: &std::path::Path) -> Self {
        Self::read(path).unwrap_or_else(|error| {
            warn!(
                path = %path.display(),
                %error,
                "settings.json cannot be read; keeping its last good values"
            );
            Self::last_good(path).unwrap_or_default()
        })
    }

    /// `load` from a given file. Only a missing file means the defaults. One
    /// that can't be read is read again for a while, unless this run knows its
    /// settings; if that doesn't help the app starts with the defaults, and
    /// [`Self::save_to`] takes care of the file.
    pub fn load_from(path: &std::path::Path) -> Self {
        let last_good = Self::last_good(path);
        let waits = last_good.is_none() && trouble(path).is_none();
        let started = Instant::now();
        let (why, error) = loop {
            match read_file(path) {
                Ok(Some(settings)) => {
                    info!(path = %path.display(), "Loaded settings from disk");
                    return settings;
                }
                Ok(None) => return Self::default(),
                Err(_) if waits && started.elapsed() < READ_AGAIN => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(failed) => break failed,
            }
        };
        if let Some(settings) = last_good {
            warn!(path = %path.display(), ?why, %error, "settings.json cannot be read; using its last good values");
            return settings;
        }
        warn!(path = %path.display(), ?why, %error, "settings.json cannot be read — using defaults");
        let mut trouble = TROUBLE.lock();
        if trouble.get(path) != Some(&Trouble::Unreadable) {
            trouble.insert(path.to_path_buf(), why);
        }
        Self::default()
    }

    /// Writes settings.json atomically. Failures are logged here too;
    /// callers that can go on without the file ignore the error.
    pub fn save(&self) -> Result<(), String> {
        let Some(path) = settings_path() else {
            warn!("Failed to save settings: no folder for settings (APPDATA and HOME unset)");
            return Err("no folder for settings".into());
        };
        self.save_to(&path)
    }

    /// `save` to a given file. Never over one that this run couldn't read, and
    /// a damaged one is copied first.
    pub fn save_to(&self, path: &std::path::Path) -> Result<(), String> {
        match trouble(path) {
            Some(Trouble::Unreadable) => {
                warn!(path = %path.display(), "settings.json could not be read at the start; it stays as it is");
                return Err("settings.json could not be read at the start".into());
            }
            Some(Trouble::Damaged) => {
                if let Err(error) = keep_damaged(path) {
                    warn!(path = %path.display(), %error, "Failed to keep a copy of the damaged settings.json");
                    return Err(error.to_string());
                }
                TROUBLE.lock().remove(path);
            }
            None => {}
        }
        if let Some(parent) = path.parent() {
            if let Err(error) = fs::create_dir_all(parent) {
                warn!(
                    path = %parent.display(),
                    error = %error,
                    "Failed to create settings directory"
                );
                return Err(error.to_string());
            }
        }
        match serde_json::to_string_pretty(self) {
            Ok(text) => {
                // Atomic tmp+rename: a crash mid-write must never leave a
                // truncated settings.json (load() would silently reset every
                // preference to defaults).
                if let Err(error) = replace_file(path, &text) {
                    warn!(
                        path = %path.display(),
                        error = %error,
                        "Failed to write settings.json"
                    );
                    return Err(error.to_string());
                }
                remember_good(path, self);
                Ok(())
            }
            Err(error) => {
                warn!(error = %error, "Failed to serialize settings");
                Err(error.to_string())
            }
        }
    }
}

/// Replaces `path` with `contents` atomically and durably: the text goes to
/// a temporary file of its own in the same directory (named for this
/// process and write, so concurrent writers never share one), is synced,
/// and is renamed over `path`; then, on macOS and Linux, the directory is
/// synced so the rename survives a power loss. A failed write removes its
/// temporary file and leaves `path` as it was.
pub(crate) fn replace_file(path: &std::path::Path, contents: &str) -> std::io::Result<()> {
    use std::io::Write;
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let tmp = path.with_file_name(format!(
        "{name}.{}.{}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let written = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .and_then(|mut file| {
            file.write_all(contents.as_bytes())?;
            file.sync_all()
        })
        .and_then(|()| fs::rename(&tmp, path));
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    written?;
    #[cfg(unix)]
    {
        let dir = match path.parent() {
            Some(dir) if !dir.as_os_str().is_empty() => dir,
            _ => std::path::Path::new("."),
        };
        // The file is in place either way; only its durability is at stake.
        if let Err(error) = fs::File::open(dir).and_then(|dir| dir.sync_all()) {
            warn!(path = %dir.display(), %error, "Could not sync the directory after a write");
        }
    }
    Ok(())
}

/// The user’s %APPDATA%, XDG configuration or Application Support directory
/// contains separate folders for EternalMonitor and EM Dev. Use them for settings, the
/// session log, and AMF diagnostics so they keep working when the app is installed read-only
/// under `Program Files`. Returns `None` if no suitable user directory is available.
pub fn app_data_dir() -> Option<PathBuf> {
    let base = std::env::var("APPDATA")
        .ok()
        .map(PathBuf::from)
        .or_else(|| {
            #[cfg(target_os = "linux")]
            return std::env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .filter(|dir| dir.is_absolute())
                .or_else(|| {
                    std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config"))
                });
            #[cfg(not(target_os = "linux"))]
            std::env::var("HOME").ok().map(|home| {
                PathBuf::from(home)
                    .join("Library")
                    .join("Application Support")
            })
        })?;
    Some(base.join(APP_FOLDER))
}

pub fn settings_path() -> Option<PathBuf> {
    app_data_dir().map(|dir| dir.join(SETTINGS_FILE_NAME))
}

static FRESH_INSTALL: AtomicBool = AtomicBool::new(false);

/// Notes whether this is a fresh install, which starts with
/// [`SettingsFile::start_new_install`]. Call first thing at launch: the single-instance check, the
/// session log and diagnostics create the settings folder and files in it.
pub fn note_launch() {
    let fresh = app_data_dir().is_some_and(|dir| holds_nothing(&dir));
    FRESH_INSTALL.store(fresh, Ordering::SeqCst);
}

/// See [`note_launch`]. False when it was never called (tests).
pub fn fresh_install() -> bool {
    FRESH_INSTALL.load(Ordering::SeqCst)
}

/// A fresh install has no settings folder yet, or an empty one. Anything in
/// it is from an earlier run, so this is an upgrade, with or without
/// settings.json: versions before 0.3.0 saved it only once a setting
/// changed, but every version since 0.1.2 keeps its session log in `logs`
/// there. A folder that cannot be read counts as an upgrade too.
fn holds_nothing(dir: &Path) -> bool {
    match fs::read_dir(dir) {
        Ok(mut entries) => entries.next().is_none(),
        Err(error) => error.kind() == std::io::ErrorKind::NotFound,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every version so far saved `beta_updates: true`, finished or not. It
    /// turns nothing on in a finished version.
    #[test]
    fn a_finished_version_gets_betas_only_when_the_user_asked() {
        let (finished, beta) = ("0.4.0", "0.4.0-beta.20261224.60");
        let saved = |more: &str| -> SettingsFile {
            let old = r#"{"bitrate_mbps":15,"target_fps":60,"start_on_boot":false"#;
            serde_json::from_str(&format!("{old}{more}}}")).unwrap()
        };
        for more in ["", r#","beta_updates":true"#, r#","beta_updates":false"#] {
            assert!(!saved(more).gets_betas(finished), "{more}");
        }
        let mut settings = saved("");
        assert!(settings.gets_betas(beta));
        assert!(!SettingsFile::default().gets_betas(finished));
        // It lasts through the Beta and the next finished version.
        for on in [true, false] {
            // As the switch in Settings does.
            (settings.beta_updates, settings.try_beta) = (on, on);
            let text = serde_json::to_string(&settings).unwrap();
            settings = serde_json::from_str(&text).unwrap();
            assert_eq!(settings.gets_betas(finished), on);
            assert_eq!(settings.gets_betas(beta), on);
        }
    }

    #[test]
    fn a_new_install_starts_with_a_second_screen_only_on_windows_11() {
        for (windows_11, target) in [
            (true, crate::control::CaptureTarget::VirtualExtended),
            (false, crate::control::CaptureTarget::PrimaryAuto),
        ] {
            let mut settings = SettingsFile::default();
            settings.start_new_install(windows_11);
            let text = serde_json::to_string(&settings).unwrap();
            let saved: SettingsFile = serde_json::from_str(&text).unwrap();
            assert_eq!(
                crate::control::CaptureTarget::from_setting(saved.capture_display.as_deref()),
                target
            );
            assert!(saved.ask_start_on_boot && saved.tour_due && saved.new_ipads_normal_text);
            assert!(!saved.computer_plays_too(false) && !saved.computer_plays_too(true));
            assert_eq!(saved.welcome, Welcome::GetApp);
            let now = Some(env!("CARGO_PKG_VERSION"));
            assert_eq!(saved.whats_new_seen.as_deref(), now, "nothing is new yet");
        }
        // Saved before the question existed: a mirror stays a mirror, and
        // nothing is asked.
        let old = r#"{"bitrate_mbps":15,"target_fps":60,"start_on_boot":false}"#;
        let old: SettingsFile = serde_json::from_str(old).unwrap();
        assert_eq!(old.capture_display, None);
        assert!(!old.ask_start_on_boot && !old.tour_due && !old.new_ipads_normal_text);
        assert_eq!(old.welcome, Welcome::Over);
        assert_eq!(old.whats_new_seen, None);
        // The PC goes on playing, and a Mac stays silent.
        assert!(old.computer_plays_too(false) && !old.computer_plays_too(true));
    }

    #[test]
    fn browser_viewing_needs_a_choice_and_keeps_it() {
        let original = SettingsFile::default();
        let mut file = serde_json::to_value(original).unwrap();
        assert!(file.get("browser_viewer").is_none());
        let old: SettingsFile = serde_json::from_value(file.clone()).unwrap();
        assert!(!old.browser_viewer);
        file["browser_viewer"] = true.into();
        let enabled: SettingsFile = serde_json::from_value(file.clone()).unwrap();
        assert!(enabled.browser_viewer);
        assert_eq!(serde_json::to_value(enabled).unwrap(), file);
    }

    #[test]
    fn the_v3_setting_is_on_by_default_and_unwritten_while_on() {
        let default = SettingsFile::default();
        assert!(default.transport_v3);
        let json = serde_json::to_string(&default).unwrap();
        assert!(
            !json.contains("transport_v3"),
            "today's file, byte for byte"
        );
        let off = SettingsFile {
            transport_v3: false,
            ..Default::default()
        };
        let parsed: SettingsFile =
            serde_json::from_str(&serde_json::to_string(&off).unwrap()).unwrap();
        assert!(!parsed.transport_v3);
        let old = r#"{"bitrate_mbps":15,"target_fps":60,"start_on_boot":false}"#;
        assert!(
            serde_json::from_str::<SettingsFile>(old)
                .unwrap()
                .transport_v3
        );
    }

    #[test]
    fn old_settings_default_packet_size_and_new_settings_round_trip() {
        let old = r#"{"bitrate_mbps":15,"target_fps":60,"start_on_boot":false}"#;
        let parsed: SettingsFile = serde_json::from_str(old).unwrap();
        assert!(parsed.require_pairing);
        assert!(parsed.keep_running_in_tray);
        assert!(!parsed.tray_icon_used);
        assert_eq!((parsed.picture, parsed.mirror_display), (None, None));
        assert!(parsed.auth_token_hex.is_empty());
        assert!(
            serde_json::from_str::<SettingsFile>(old)
                .unwrap()
                .stream_audio
        );
        assert_eq!(
            serde_json::from_str::<SettingsFile>(old).unwrap().max_dgram,
            1400
        );
        let settings = SettingsFile {
            max_dgram: 1200,
            stream_audio: false,
            stream_mac_audio: true,
            keep_running_in_tray: false,
            tray_icon_used: true,
            require_pairing: false,
            auth_token_hex: "0123456789abcdef0123456789abcdef".into(),
            ..Default::default()
        };
        let json = serde_json::to_string(&settings).unwrap();
        let parsed: SettingsFile = serde_json::from_str(&json).unwrap();
        assert!(!parsed.require_pairing);
        assert!(!parsed.keep_running_in_tray);
        assert!(parsed.tray_icon_used);
        assert_eq!(parsed.auth_token_hex, settings.auth_token_hex);
        assert!(
            !serde_json::from_str::<SettingsFile>(&json)
                .unwrap()
                .stream_audio
        );
        assert_eq!(
            serde_json::from_str::<SettingsFile>(&json)
                .unwrap()
                .max_dgram,
            1200
        );
    }

    /// The second screen's orientation: Landscape in a file from before it
    /// existed, Portrait kept once picked. Older versions ignore the field.
    #[test]
    fn the_second_screen_orientation_round_trips_and_defaults_to_landscape() {
        use crate::vdd_settings::Orientation;
        let old = r#"{"bitrate_mbps":15,"target_fps":60,"start_on_boot":false}"#;
        let parsed: SettingsFile = serde_json::from_str(old).unwrap();
        assert_eq!(parsed.vdd_orientation, Orientation::Landscape);
        assert_eq!(
            SettingsFile::default().vdd_orientation,
            Orientation::Landscape
        );
        let settings = SettingsFile {
            vdd_orientation: Orientation::Portrait,
            ..Default::default()
        };
        let json = serde_json::to_string(&settings).unwrap();
        assert!(json.contains(r#""vdd_orientation":"portrait""#), "{json}");
        let parsed: SettingsFile = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.vdd_orientation, Orientation::Portrait);
    }

    /// An orientation this version doesn't know, as a later one might save,
    /// reads as Landscape and the rest of the file is kept, the pairing too.
    #[test]
    fn an_unknown_orientation_reads_as_landscape() {
        use crate::vdd_settings::Orientation;
        for value in [r#""portrait_flipped""#, "2", "null", r#"{"turn":90}"#] {
            let text = format!(
                r#"{{"bitrate_mbps":15,"target_fps":60,"start_on_boot":false,"auth_token_hex":"0123456789abcdef0123456789abcdef","vdd_orientation":{value}}}"#
            );
            let parsed: SettingsFile = serde_json::from_str(&text).expect(value);
            assert_eq!(parsed.vdd_orientation, Orientation::Landscape, "{value}");
            assert_eq!(
                parsed.auth_token_hex, "0123456789abcdef0123456789abcdef",
                "{value}"
            );
        }
    }

    #[test]
    fn an_unknown_option_defaults_only_that_setting_and_keeps_pairing() {
        use crate::encoder::input::EncoderInput;
        use crate::fix::{Problem, Resume, ResumeStage};
        use crate::gpu_preference::{Preference, SwitchRecord};
        use crate::network::ListenOn;
        use crate::troubleshooting::WindowDrawing;
        use crate::vdd_settings::Orientation;

        let saved = SettingsFile {
            auth_token_hex: crate::pairing::token_hex(&[1; 16]),
            keep_running_in_tray: false,
            tray_icon_used: true,
            target_fps: 30,
            picture: Some(crate::picture::Picture::Sharper),
            listen_on: ListenOn::Adapter("Ethernet".into()),
            window_drawing: WindowDrawing::Vulkan,
            vdd_orientation: Orientation::Portrait,
            encoder_input: EncoderInput::Bgra,
            gpu_switch: Some(SwitchRecord::new(
                None,
                Some("GpuPreference=1;".into()),
                Preference::HighPerformance,
                "GPU",
            )),
            fix_resume: Some(Resume {
                problem: Problem::Picture,
                lines: Vec::new(),
                card: "GPU".into(),
                froze: true,
                before: Default::default(),
                stage: ResumeStage::Prove,
            }),
            last_ipad: Some(KnownIpad {
                id: 1,
                name: "iPad".into(),
                iphone: Some(false),
                last_seen: Some(1),
                settings: [1, 2]
                    .map(|kind| KnownSetting {
                        kind,
                        value: vec![1],
                    })
                    .into(),
            }),
            ipad_fit: [1, 2].map(|ipad| IpadFit { ipad, fill: true }).into(),
            ..Default::default()
        };
        // It comes back as it was saved.
        let text = serde_json::to_string(&saved).unwrap();
        let read: SettingsFile = serde_json::from_str(&text).unwrap();
        assert_eq!(read.fix_resume, saved.fix_resume);
        let check = |field: &str, set_default: fn(&mut SettingsFile)| {
            let mut file = serde_json::to_value(&saved).unwrap();
            *file.pointer_mut(field).unwrap() = "future_option".into();
            let parsed: SettingsFile = serde_json::from_str(&file.to_string()).expect(field);

            let mut expected = saved.clone();
            set_default(&mut expected);
            assert_eq!(
                serde_json::to_value(parsed).unwrap(),
                serde_json::to_value(expected).unwrap(),
                "{field}"
            );
        };
        check("/picture", |s| s.picture = None);
        check("/welcome", |s| s.welcome = Welcome::Over);
        check("/listen_on", |s| s.listen_on = ListenOn::All);
        check("/window_drawing", |s| {
            s.window_drawing = WindowDrawing::Automatic
        });
        check("/vdd_orientation", |s| {
            s.vdd_orientation = Orientation::Landscape
        });
        check("/encoder_input", |s| {
            s.encoder_input = EncoderInput::Automatic
        });
        check("/gpu_switch/preference", |s| {
            let record = s.gpu_switch.as_mut().unwrap();
            record.preference = Preference::Automatic;
            record.checking = false;
        });
        check("/fix_resume/stage", |s| s.fix_resume = None);
        check("/last_ipad", |s| s.last_ipad = None);
        check("/last_ipad/id", |s| s.last_ipad = None);
        // The iPad stays, without the setting that can't be read.
        check("/last_ipad/settings", |s| {
            s.last_ipad.as_mut().unwrap().settings.clear();
        });
        check("/last_ipad/settings/0/value", |s| {
            s.last_ipad.as_mut().unwrap().settings.remove(0);
        });
        check("/ipad_fit", |s| s.ipad_fit.clear());
        // The other iPad's choice stays.
        check("/ipad_fit/0/fill", |s| {
            s.ipad_fit.remove(0);
        });
    }

    #[test]
    fn only_a_recognized_gpu_switch_keeps_its_pending_check() {
        use crate::gpu_preference::{
            settle, started_after_switch, Outcome, Preference, SwitchRecord,
        };
        let saved = SettingsFile {
            gpu_switch: Some(SwitchRecord::new(
                None,
                Some("GpuPreference=1;".into()),
                Preference::Automatic,
                "GPU",
            )),
            ..Default::default()
        };
        let mut file = serde_json::to_value(&saved).unwrap();
        let known: SettingsFile = serde_json::from_value(file.clone()).unwrap();
        assert_eq!(known.gpu_switch, saved.gpu_switch);

        for unexpected in [serde_json::json!({"future": 1}), serde_json::Value::Null] {
            file["gpu_switch"]["preference"] = unexpected;
            let reopened: SettingsFile = serde_json::from_value(file.clone()).unwrap();
            let mut record = reopened.gpu_switch.unwrap();
            assert_eq!(record.before.as_deref(), Some("GpuPreference=1;"));
            assert!(!record.checking);
            started_after_switch(&mut record, None);
            assert!(!settle(&mut record, Outcome::StillUnsupported));
            assert!(!record.failed);
        }
    }

    /// A settings file from before Automatic is read with the input it
    /// names. A fresh install (no file, or no input in it) starts on
    /// Automatic.
    #[test]
    fn upgraded_settings_keep_their_input_and_fresh_ones_get_automatic() {
        use crate::encoder::input::EncoderInput;
        let old = |input: &str| {
            format!(
                r#"{{"bitrate_mbps":15,"target_fps":60,"start_on_boot":false,"auth_token_hex":"0123456789abcdef0123456789abcdef","encoder_input":"{input}"}}"#
            )
        };
        let read = |text: &str| {
            serde_json::from_str::<SettingsFile>(text)
                .unwrap()
                .encoder_input
        };
        assert_eq!(read(&old("yuv420")), EncoderInput::Yuv420);
        assert_eq!(read(&old("auto")), EncoderInput::Auto);
        assert_eq!(read(&old("bgra")), EncoderInput::Bgra);
        // A save after the upgrade still says yuv420, and it reads back so.
        let upgraded: SettingsFile = serde_json::from_str(&old("yuv420")).unwrap();
        let saved = serde_json::to_string_pretty(&upgraded).unwrap();
        assert_eq!(read(&saved), EncoderInput::Yuv420, "{saved}");
        assert_eq!(
            serde_json::from_str::<SettingsFile>(&saved)
                .unwrap()
                .auth_token_hex,
            upgraded.auth_token_hex
        );

        // Fresh: what load() returns without a file, and a file without
        // the input, as from versions before it existed.
        assert_eq!(
            SettingsFile::default().encoder_input,
            EncoderInput::Automatic
        );
        assert_eq!(
            read(r#"{"bitrate_mbps":15,"target_fps":60,"start_on_boot":false}"#),
            EncoderInput::Automatic
        );
    }

    /// What each version's encoder input is after the first start of this
    /// one, on a PC that had a version before 0.3.4 and on one that didn't.
    /// The same again after the next start.
    #[test]
    fn an_old_yuv420_becomes_automatic_and_a_picked_input_stays() {
        use crate::encoder::input::EncoderInput::{self, Auto, Automatic, Bgra, Yuv420};
        const MARK: &str = r#","encoder_input_automatic":true"#;
        // The versions, what they saved, and the input before and after an
        // update from before 0.3.4, and on a PC that started later.
        let table: [(&str, &str, &str, EncoderInput, EncoderInput); 8] = [
            (
                "0.3.0 to 0.3.3, the default",
                "yuv420",
                "",
                Automatic,
                Yuv420,
            ),
            ("0.3.0 to 0.3.3, picked", "bgra", "", Bgra, Bgra),
            ("0.3.0 to 0.3.3, picked", "auto", "", Auto, Auto),
            (
                "0.3.4 to 0.4.0-beta.235, new",
                "yuv420",
                MARK,
                Automatic,
                Automatic,
            ),
            // Here an update looks like a pick, so the PC's age decides.
            (
                "0.3.4 to 0.4.0-beta.235, updated or picked",
                "yuv420",
                "",
                Automatic,
                Yuv420,
            ),
            ("0.3.4 to 0.4.0-beta.235, picked", "bgra", "", Bgra, Bgra),
            ("0.3.4 to 0.4.0-beta.235, picked", "auto", "", Auto, Auto),
            // Unreadable to this version: its default, as before.
            ("a later version", "future", "", Automatic, Automatic),
        ];
        let came = SystemTime::UNIX_EPOCH + Duration::from_secs(AUTOMATIC_SINCE);
        let day = Duration::from_secs(24 * 60 * 60);
        for (version, input, mark, updated, started_later) in table {
            for (made, expected) in [
                (Some(came - day), updated),
                (Some(came + day), started_later),
                // Windows doesn't say: nothing changes.
                (None, started_later),
            ] {
                let (dir, path) = temp_settings("old-input");
                let token = "0123456789abcdef0123456789abcdef";
                let text = format!(
                    r#"{{"bitrate_mbps":25,"target_fps":120,"start_on_boot":false,"auth_token_hex":"{token}","encoder_input":"{input}"{mark}}}"#
                );
                fs::write(&path, text).unwrap();
                for start in 1..=2 {
                    let mut settings = SettingsFile::load_from(&path);
                    settings.leave_old_input_of(&dir, made);
                    assert_eq!(settings.encoder_input, expected, "{version}, start {start}");
                    let saved = SettingsFile::read(&path).unwrap();
                    assert_eq!(saved.encoder_input, expected, "{version}, start {start}");
                    assert_eq!(saved.auth_token_hex, token);
                    assert_eq!((saved.bitrate_mbps, saved.target_fps), (25.0, 120));
                }
                fs::remove_dir_all(dir).unwrap();
            }
        }
    }

    #[test]
    fn the_encoder_input_changes_once_and_never_after_a_later_pick() {
        use crate::encoder::input::EncoderInput;
        let old = Some(SystemTime::UNIX_EPOCH);
        let (dir, path) = temp_settings("input-once");
        let start = |input| {
            let mut settings = SettingsFile {
                encoder_input: input,
                ..Default::default()
            };
            settings.save_to(&path).unwrap();
            settings.leave_old_input_of(&dir, old);
            settings.encoder_input
        };
        assert_eq!(start(EncoderInput::Yuv420), EncoderInput::Automatic);
        // Picked since, here or by an older version after a downgrade.
        assert_eq!(start(EncoderInput::Yuv420), EncoderInput::Yuv420);
        assert_eq!(start(EncoderInput::Automatic), EncoderInput::Automatic);
        assert_eq!(start(EncoderInput::Yuv420), EncoderInput::Yuv420);

        // Settings that can't be saved: nothing changes, and it is tried
        // again.
        let record = dir.join(INPUT_RECORD);
        fs::remove_file(&record).unwrap();
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        let mut settings = SettingsFile {
            encoder_input: EncoderInput::Yuv420,
            ..Default::default()
        };
        settings.leave_old_input_of(&dir, old);
        assert_eq!(settings.encoder_input, EncoderInput::Yuv420);
        assert!(!record.exists());
        fs::remove_dir_all(dir).unwrap();
    }

    /// How 0.3.2 and 0.3.3 read and save the file: unknown fields are
    /// dropped, an unknown input fails the whole file.
    #[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
    #[serde(rename_all = "lowercase")]
    enum Before {
        Auto,
        Bgra,
        Yuv420,
    }

    #[derive(serde::Serialize, serde::Deserialize)]
    struct OlderVersion {
        bitrate_mbps: f32,
        target_fps: u32,
        start_on_boot: bool,
        #[serde(default = "before_default")]
        encoder_input: Before,
        #[serde(default)]
        auth_token_hex: String,
    }

    fn before_default() -> Before {
        Before::Yuv420
    }

    /// Every input survives a save, Automatic included, and what is saved
    /// stays readable by 0.3.2 and 0.3.3, which reset every setting, the
    /// pairing too, on an input they don't know. Automatic is saved as
    /// yuv420, what those versions choose by default.
    #[test]
    fn encoder_input_round_trips_and_stays_readable_by_older_versions() {
        use crate::encoder::input::EncoderInput;
        for (input, saved, marked, before) in [
            (EncoderInput::Automatic, "yuv420", true, Before::Yuv420),
            (EncoderInput::Auto, "auto", false, Before::Auto),
            (EncoderInput::Bgra, "bgra", false, Before::Bgra),
            (EncoderInput::Yuv420, "yuv420", false, Before::Yuv420),
        ] {
            let settings = SettingsFile {
                encoder_input: input,
                auth_token_hex: "0123456789abcdef0123456789abcdef".into(),
                ..Default::default()
            };
            let json = serde_json::to_string_pretty(&settings).unwrap();
            let value: serde_json::Value = serde_json::from_str(&json).unwrap();
            assert_eq!(value["encoder_input"], saved, "{json}");
            assert_eq!(
                value.get("encoder_input_automatic").is_some(),
                marked,
                "{json}"
            );
            let parsed: SettingsFile = serde_json::from_str(&json).unwrap();
            assert_eq!(parsed.encoder_input, input, "{json}");
            assert_eq!(parsed.auth_token_hex, settings.auth_token_hex);
            assert_eq!(parsed.bitrate_mbps, settings.bitrate_mbps);
            let older = serde_json::from_str::<OlderVersion>(&json).unwrap();
            assert_eq!(older.encoder_input, before, "{json}");
            assert_eq!(older.auth_token_hex, settings.auth_token_hex);
        }
    }

    /// Automatic, downgraded to 0.3.3 and saved there, then upgraded again:
    /// 0.3.3 streams its default YUV420, its save drops the marker, and
    /// the upgrade keeps YUV420 like any file from before Automatic. The
    /// pairing survives every step.
    #[test]
    fn automatic_downgrades_to_yuv420_and_keeps_it_on_upgrade() {
        use crate::encoder::input::EncoderInput;
        let token = "0123456789abcdef0123456789abcdef";
        let automatic = SettingsFile {
            auth_token_hex: token.into(),
            ..Default::default()
        };
        assert_eq!(automatic.encoder_input, EncoderInput::Automatic);
        let written = serde_json::to_string_pretty(&automatic).unwrap();

        let downgraded = serde_json::from_str::<OlderVersion>(&written).unwrap();
        assert_eq!(downgraded.encoder_input, Before::Yuv420, "{written}");
        assert_eq!(downgraded.auth_token_hex, token);
        let resaved = serde_json::to_string_pretty(&downgraded).unwrap();
        assert!(!resaved.contains("encoder_input_automatic"), "{resaved}");

        let upgraded: SettingsFile = serde_json::from_str(&resaved).unwrap();
        assert_eq!(upgraded.encoder_input, EncoderInput::Yuv420, "{resaved}");
        assert_eq!(upgraded.auth_token_hex, token);
        let saved_again = serde_json::to_string_pretty(&upgraded).unwrap();
        let again: SettingsFile = serde_json::from_str(&saved_again).unwrap();
        assert_eq!(again.encoder_input, EncoderInput::Yuv420, "{saved_again}");
        assert_eq!(again.auth_token_hex, token);
    }

    #[test]
    fn language_defaults_to_unset_and_round_trips() {
        let old = r#"{"bitrate_mbps":15,"target_fps":60,"start_on_boot":false}"#;
        let parsed: SettingsFile = serde_json::from_str(old).unwrap();
        assert_eq!(parsed.language, None);
        let settings = SettingsFile {
            language: Some("pt-BR".into()),
            ..Default::default()
        };
        let json = serde_json::to_string(&settings).unwrap();
        let parsed: SettingsFile = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.language.as_deref(), Some("pt-BR"));
    }

    #[test]
    fn only_a_missing_or_empty_settings_folder_is_a_fresh_install() {
        let root = std::env::temp_dir().join(format!("eternal-fresh-{}", std::process::id()));
        let dir = root.join(APP_FOLDER);
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        assert!(holds_nothing(&dir), "no folder");
        fs::create_dir_all(&dir).unwrap();
        assert!(holds_nothing(&dir), "an empty folder");

        // Only a session log, as an older version that never saved settings
        // leaves it.
        fs::create_dir_all(dir.join("logs")).unwrap();
        fs::write(dir.join("logs").join("session.log"), "earlier run\n").unwrap();
        assert!(!holds_nothing(&dir), "logs only");
        fs::remove_dir_all(dir.join("logs")).unwrap();

        fs::write(dir.join(SETTINGS_FILE_NAME), "{ not json").unwrap();
        assert!(!holds_nothing(&dir), "malformed settings.json");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o000)).unwrap();
            assert!(!holds_nothing(&dir), "a folder that cannot be read");
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn star_and_feedback_ask_persist_and_default_off() {
        let old = r#"{"bitrate_mbps":15,"target_fps":60,"start_on_boot":false}"#;
        let parsed: SettingsFile = serde_json::from_str(old).unwrap();
        assert!(!parsed.star_clicked);
        assert!(parsed.star_ask.is_new());
        assert!(!parsed.feedback_ask_done);
        assert_eq!(parsed.feedback_sessions, 0);

        let dir = std::env::temp_dir().join(format!("eternal-star-{}", std::process::id()));
        let path = dir.join(SETTINGS_FILE_NAME);
        fs::create_dir_all(&dir).unwrap();
        let settings = SettingsFile {
            star_clicked: true,
            star_ask: StarAsk {
                days: 4,
                last_day: 20261224,
                ..Default::default()
            },
            feedback_sessions: 2,
            feedback_ask_done: true,
            ..Default::default()
        };
        fs::write(&path, serde_json::to_string_pretty(&settings).unwrap()).unwrap();
        let parsed: SettingsFile =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert!(parsed.star_clicked);
        assert_eq!(parsed.star_ask, settings.star_ask);
        assert!(parsed.feedback_ask_done);
        assert_eq!(parsed.feedback_sessions, 2);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn second_screen_is_on_for_a_new_mac_and_off_for_a_file_that_says_nothing() {
        let new = SettingsFile::default();
        assert_eq!(new.mac_second_screen, cfg!(target_os = "macos"));
        // Saved and read back it stays what it was, and a Windows file says
        // nothing about it.
        let saved = serde_json::to_string(&new).unwrap();
        assert_eq!(
            saved.contains("\"mac_second_screen\""),
            cfg!(target_os = "macos")
        );
        let parsed: SettingsFile = serde_json::from_str(&saved).unwrap();
        assert_eq!(parsed.mac_second_screen, new.mac_second_screen);
        let old = r#"{"bitrate_mbps":15,"target_fps":60,"start_on_boot":false}"#;
        let parsed: SettingsFile = serde_json::from_str(old).unwrap();
        assert!(!parsed.mac_second_screen, "switched off before");
        assert_eq!(parsed.mac_second_screen_grace_secs, 60);
    }

    fn temp_settings(name: &str) -> (PathBuf, PathBuf) {
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "eternal-settings-{name}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(SETTINGS_FILE_NAME);
        (dir, path)
    }

    #[test]
    fn a_gui_save_over_a_broken_file_keeps_the_hosts_own_fields() {
        let (dir, path) = temp_settings("gui-save");
        SettingsFile {
            mac_second_screen: true,
            mac_second_screen_grace_secs: 42,
            ..Default::default()
        }
        .save_to(&path)
        .unwrap();
        // The GUI reads the file at startup.
        assert!(SettingsFile::load_from(&path).mac_second_screen);
        // Another program leaves it half-written.
        fs::write(&path, "{\"mac_second_screen\": tr").unwrap();
        // A GUI save carries the fields it does not edit over, as
        // `persist_settings` does, from the last good values.
        let on_disk = SettingsFile::current_or_last_good(&path);
        SettingsFile {
            bitrate_mbps: 20.0,
            mac_second_screen: on_disk.mac_second_screen,
            mac_second_screen_grace_secs: on_disk.mac_second_screen_grace_secs,
            ..Default::default()
        }
        .save_to(&path)
        .unwrap();
        let saved = SettingsFile::read(&path).unwrap();
        assert!(saved.mac_second_screen, "turned off by a GUI save");
        assert_eq!(saved.mac_second_screen_grace_secs, 42);
        assert_eq!(saved.bitrate_mbps, 20.0);
        // A readable file is carried over as it is.
        fs::write(
            &path,
            r#"{"bitrate_mbps":15,"target_fps":60,"start_on_boot":false,"mac_second_screen_grace_secs":7}"#,
        )
        .unwrap();
        let on_disk = SettingsFile::current_or_last_good(&path);
        assert!(!on_disk.mac_second_screen);
        assert_eq!(on_disk.mac_second_screen_grace_secs, 7);
        fs::remove_dir_all(dir).unwrap();
    }

    /// The file as another program can hold it for a while: it is there, and
    /// nobody else can read it until this is dropped.
    struct Held {
        #[cfg(unix)]
        path: PathBuf,
        #[cfg(windows)]
        _file: fs::File,
    }

    impl Held {
        #[cfg(unix)]
        fn new(path: &Path) -> Self {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(0o000)).unwrap();
            Self { path: path.into() }
        }

        #[cfg(windows)]
        fn new(path: &Path) -> Self {
            use std::os::windows::fs::OpenOptionsExt;
            let mut options = fs::OpenOptions::new();
            let _file = options.read(true).share_mode(0).open(path).unwrap();
            Self { _file }
        }
    }

    #[cfg(unix)]
    impl Drop for Held {
        fn drop(&mut self) {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&self.path, fs::Permissions::from_mode(0o600));
        }
    }

    fn mine() -> SettingsFile {
        SettingsFile {
            language: Some("de".into()),
            computer_name: Some("Schreibtisch".into()),
            auth_token_hex: "0123456789abcdef0123456789abcdef".into(),
            ..Default::default()
        }
    }

    /// Every file in `dir`, by name.
    fn all_in(dir: &Path) -> std::collections::BTreeMap<String, Vec<u8>> {
        let files = fs::read_dir(dir).unwrap().map(|file| {
            let file = file.unwrap();
            let name = file.file_name().to_string_lossy().into_owned();
            (name, fs::read(file.path()).unwrap())
        });
        files.collect()
    }

    #[test]
    fn a_file_that_cannot_be_read_for_a_moment_is_read_again() {
        let (dir, path) = temp_settings("moment");
        fs::write(&path, serde_json::to_string(&mine()).unwrap()).unwrap();
        let held = Held::new(&path);
        let lets_go = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            drop(held);
        });
        let read = SettingsFile::load_from(&path);
        lets_go.join().unwrap();
        assert_eq!(read.computer_name, mine().computer_name);
        assert_eq!(read.auth_token_hex, mine().auth_token_hex);
        // It was read, so it is saved as ever.
        read.save_to(&path).unwrap();
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_file_that_stays_unreadable_is_the_same_after_every_save() {
        let (dir, path) = temp_settings("unreadable");
        // Laid out as this version never writes it.
        let text = serde_json::to_string(&mine()).unwrap() + "\n\n";
        fs::write(&path, &text).unwrap();
        let before = all_in(&dir);
        let held = Held::new(&path);
        let mut started = SettingsFile::load_from(&path);
        assert_eq!(started.computer_name, None, "nothing is known of it");
        started.auth_token_hex = "f".repeat(32);
        assert!(started.save_to(&path).is_err());
        drop(held);
        // Also once it could be read again: this run started without it.
        started.bitrate_mbps = 40.0;
        assert!(started.save_to(&path).is_err());
        let _ = SettingsFile::load_from(&path);
        assert!(started.save_to(&path).is_err());
        // The one change that comes once per PC waits for the next start.
        started.encoder_input = crate::encoder::input::EncoderInput::Yuv420;
        started.leave_old_input_of(&dir, Some(SystemTime::UNIX_EPOCH));
        assert_eq!(all_in(&dir), before);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_damaged_file_is_kept_beside_the_new_one() {
        let whole = serde_json::to_string_pretty(&mine()).unwrap();
        let half = whole.as_bytes()[..whole.len() / 2].to_vec();
        let without_one = whole.replace("\"target_fps\"", "\"target_fbs\"");
        let broken = [half, without_one.into_bytes(), b"\xff\xfe\0".to_vec()];
        for damaged in broken {
            let (dir, path) = temp_settings("damaged");
            fs::write(&path, &damaged).unwrap();
            let mut settings = SettingsFile::load_from(&path);
            assert_eq!(all_in(&dir).len(), 1, "reading it changes nothing");
            assert_eq!(fs::read(&path).unwrap(), damaged);
            for mbps in [20.0, 25.0] {
                settings.bitrate_mbps = mbps;
                settings.save_to(&path).unwrap();
                assert_eq!(SettingsFile::read(&path).unwrap().bitrate_mbps, mbps);
                let mut files = all_in(&dir);
                files.remove(SETTINGS_FILE_NAME).unwrap();
                assert_eq!(files.into_values().collect::<Vec<_>>(), [&damaged[..]]);
            }
            // Damaged once more, at a later start: both are kept.
            LAST_GOOD.lock().remove(&path);
            fs::write(&path, "{ again").unwrap();
            SettingsFile::load_from(&path).save_to(&path).unwrap();
            let kept: Vec<_> = all_in(&dir).into_values().collect();
            assert_eq!(kept.len(), 3);
            assert!(kept.contains(&damaged) && kept.contains(&b"{ again".to_vec()));
            fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn a_new_install_saves_as_ever() {
        let (dir, path) = temp_settings("new");
        let started = std::time::Instant::now();
        let mut settings = SettingsFile::load_from(&path);
        assert!(started.elapsed() < Duration::from_secs(1), "waits for none");
        settings.start_new_install(true);
        settings.auth_token_hex = mine().auth_token_hex;
        settings.save_to(&path).unwrap();
        let saved = SettingsFile::load_from(&path);
        assert_eq!(saved.auth_token_hex, mine().auth_token_hex);
        assert_eq!(saved.welcome, Welcome::GetApp);
        saved.save_to(&path).unwrap();
        assert_eq!(all_in(&dir).len(), 1);
        fs::remove_dir_all(dir).unwrap();
    }

    /// What the last save wrote is known while the file can't be read, and
    /// nobody waits for it then.
    #[test]
    fn later_in_a_run_the_last_settings_are_known() {
        let (dir, path) = temp_settings("later");
        mine().save_to(&path).unwrap();
        let held = Held::new(&path);
        assert_eq!(
            SettingsFile::load_from(&path).computer_name,
            mine().computer_name
        );
        drop(held);
        mine().save_to(&path).unwrap();
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_file_never_read_falls_back_to_defaults_and_last_good_is_per_file() {
        let (dir, path) = temp_settings("never-read");
        fs::write(&path, "not json").unwrap();
        assert!(SettingsFile::read(&path).is_err());
        assert_eq!(
            SettingsFile::last_good(&path).map(|s| s.mac_second_screen),
            None
        );
        assert_eq!(
            SettingsFile::current_or_last_good(&path).mac_second_screen,
            SettingsFile::default().mac_second_screen
        );
        let (other_dir, other) = temp_settings("other");
        SettingsFile {
            mac_second_screen: true,
            ..Default::default()
        }
        .save_to(&other)
        .unwrap();
        assert!(SettingsFile::read(&other).unwrap().mac_second_screen);
        assert!(
            SettingsFile::last_good(&path).is_none(),
            "another file's values never leak"
        );
        fs::remove_dir_all(dir).unwrap();
        fs::remove_dir_all(other_dir).unwrap();
    }

    #[test]
    fn a_leftover_display_profiles_key_is_ignored_and_dropped_on_save() {
        // Profiles lived in settings.json on this branch for a few hours
        // (unreleased); they are not migrated, and the key must do no harm.
        let (dir, path) = temp_settings("leftover");
        fs::write(
            &path,
            r#"{"bitrate_mbps":15,"target_fps":60,"start_on_boot":false,
                "display_profiles":{"00000000000000d0":{"width_px":2034,"height_px":1398,"refresh_hz":60,"hidpi":true}},
                "mac_second_screen":true,"mac_second_screen_grace_secs":30}"#,
        )
        .unwrap();
        let settings = SettingsFile::read(&path).expect("the strict reader accepts it");
        assert!(settings.mac_second_screen);
        assert_eq!(settings.mac_second_screen_grace_secs, 30);
        assert!(SettingsFile::load_from(&path).mac_second_screen);
        assert!(SettingsFile::current_or_last_good(&path).mac_second_screen);
        // The saved profile is not used: the profile store beside it has
        // none for that device.
        let mut profiles =
            crate::display_profile::ProfileStore::at(Some(dir.join("display-profiles.json")));
        assert_eq!(profiles.get(0xd0), None);
        // The next save writes the file without it.
        settings.save_to(&path).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(!text.contains("display_profiles"), "{text}");
        assert!(SettingsFile::read(&path).unwrap().mac_second_screen);
        fs::remove_dir_all(dir).unwrap();
    }
}
