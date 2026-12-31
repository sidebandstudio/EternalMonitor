//! Linux desktop integration. Only an authenticated viewer owns a screen.
//! The app and discovery can run indefinitely with no portal or extra output.

mod crossing;
mod gnome;
mod kde;
mod kwin;
mod layout;
mod mode;
mod notice;
mod options;
mod pipewire;
mod scale;
use mode::{Mode, Pending, Settle};
use notice::{Notice, Waiting};
pub(crate) mod portal;
mod x11;

pub use options::{Launch, Options, Size, HELP};
use portal::Portal;

use std::cell::Cell;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gstreamer_app::{gst, prelude::*, AppSink};
use gstreamer_video::{prelude::*, VideoFrameRef, VideoInfo};

use super::{frame_budget_for, frame_buffer, FrameSlot, Pace, RawFrame};
use crate::arrangement::{NotMoved, Side};
use crate::control::{CaptureTarget, Presence, SharedControl, VddStatus};
use crate::input::{linux::Channel, CaptureGeometry};
use crate::supervisor::Publisher;
use parking_lot::Mutex;

type Error = Box<dyn std::error::Error + Send + Sync>;

/// Recognized by the window so the next step is shown in its language.
pub(crate) const CHOOSE_KDE_VIRTUAL: &str =
    "Select New Virtual Output in KDE's sharing dialog for Second Screen.";

/// Hold an exclusive lock across generations and restrict access to the
/// directory before a log or pairing code can land in it.
pub fn lock_settings(raise: bool, restart: bool) -> std::io::Result<Option<std::fs::File>> {
    use std::fs::{self, OpenOptions};
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
    let dir = crate::settings::app_data_dir()
        .ok_or_else(|| std::io::Error::other("No settings directory"))?;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)?;
    let directory = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(&dir)?;
    directory.set_permissions(fs::Permissions::from_mode(0o700))?;
    if restart {
        use std::io::Write;
        use std::os::fd::AsFd;
        let mut signal =
            std::os::unix::net::UnixStream::from(std::io::stdin().as_fd().try_clone_to_owned()?);
        signal.write_all(&[1])?;
        let deadline = Instant::now() + crate::relaunch::LOCK_TIMEOUT;
        loop {
            match directory.try_lock() {
                Ok(()) => return Ok(Some(directory)),
                Err(std::fs::TryLockError::WouldBlock) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(75));
                }
                Err(e) => return Err(e.into()),
            }
        }
    }
    match directory.try_lock() {
        Ok(()) => Ok(Some(directory)),
        Err(std::fs::TryLockError::WouldBlock) if raise && crate::gui::raise_linux_window(&dir) => {
            Ok(None)
        }
        Err(error) => Err(std::io::Error::other(format!(
            "Could not lock Linux settings. Is another host running? ({error})"
        ))),
    }
}

pub(super) fn outputs() -> Vec<super::OutputInfo> {
    if wayland() {
        desktop_layout()
            .map(layout::Layout::outputs)
            .unwrap_or_default()
    } else {
        x11::outputs()
    }
}

pub(crate) fn canvas(outputs: &[super::OutputInfo]) -> Option<(u32, u32)> {
    (!outputs.is_empty()).then(|| layout::Layout::x11(outputs).bounds())
}

struct Reading {
    at: Instant,
    moves: u64,
    output: Option<String>,
    layout: layout::Layout,
}

// Run the desktop query off both the UI and capture threads. Do not allow
// an old read to put the screen back after a move or a disconnect.
pub(crate) fn refresh(shared: &SharedControl) {
    let Some(host) = &shared.linux else { return };
    {
        let mut last = host.last_read.lock();
        if last.is_some_and(|t| t.elapsed() < Duration::from_millis(900))
            || host.reading.swap(true, Ordering::SeqCst)
        {
            return;
        }
        *last = Some(Instant::now());
    }
    let shared = shared.clone();
    let spawned = std::thread::Builder::new()
        .name("linux-displays".into())
        .spawn(move || {
            let host = shared.linux.as_ref().unwrap();
            let moves = shared.desk.moves();
            let output = shared.vdd_output.lock().clone();
            let viewing = host.viewer(&shared);
            let at = Instant::now();
            let layout = if wayland() {
                desktop_layout().unwrap_or_default()
            } else {
                layout::Layout::x11(&x11::outputs())
            };
            if !layout.0.is_empty()
                && shared.desk.moves() == moves
                && *shared.vdd_output.lock() == output
                && host.viewer(&shared) == viewing
            {
                let device = output
                    .as_ref()
                    .and_then(|_| shared.session.lock().client_info().map(|i| i.device_id))
                    .filter(|id| shared.desk.placed_for(*id));
                layout.publish_at(&shared.desk, moves, output.as_deref(), device);
                if wayland() && shared.capture_geometry.lock().is_some() {
                    *host.fresh.lock() = Some(Reading {
                        at,
                        moves,
                        output,
                        layout,
                    });
                }
            }
            host.reading.store(false, Ordering::SeqCst);
        });
    if spawned.is_err() {
        host.reading.store(false, Ordering::SeqCst);
    }
}

fn desktop_layout() -> Result<layout::Layout, Error> {
    if kde() {
        kde::read()
    } else {
        gnome::read()
    }
}

fn desktop_is(which: &str) -> bool {
    std::env::var("XDG_CURRENT_DESKTOP")
        .is_ok_and(|v| v.split(':').any(|name| name.eq_ignore_ascii_case(which)))
}

pub(crate) fn kde() -> bool {
    desktop_is("KDE")
}

pub(crate) fn gnome() -> bool {
    desktop_is("GNOME")
}

/// A GNOME Wayland session: Mutter makes the virtual monitor at the rate
/// the stream asks for.
fn mutter() -> bool {
    wayland() && gnome() && !kde()
}

/// Keep the monitor and capture source ready for the viewer's chosen rate
/// while Smoother temporarily sends fewer pictures.
fn requested_hz(shared: &SharedControl) -> u32 {
    shared.most_fps().clamp(1, 120)
}

/// Only track a rate when we control the timing of the virtual output.
fn mode_of(options: &Options, track_rate: bool) -> Option<Mode> {
    options.extend.map(|size| Mode {
        size,
        hz: track_rate.then_some(options.fps),
    })
}

pub fn wayland() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
        || std::env::var_os("WAYLAND_SOCKET").is_some_and(|v| !v.is_empty())
        || std::env::var("XDG_SESSION_TYPE").is_ok_and(|s| s.eq_ignore_ascii_case("wayland"))
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Access {
    pub input: bool,
    pub pen: bool,
    pub deck: bool,
    pub ease_crossing: bool,
}

pub(crate) type DesktopAccess = Arc<Mutex<Option<Access>>>;

/// Also offered before the first connection. The panel the client
/// actually reports always comes first in its own list.
pub(crate) const PRESETS: &[(u32, u32)] = &[
    (2752, 2064),
    (2732, 2048),
    (2420, 1668),
    (2388, 1668),
    (2360, 1640),
    (2360, 1240),
    (2266, 1488),
    (2224, 1668),
    (2160, 1620),
    (2048, 1536),
    (1920, 1080),
    (1600, 1200),
    (1280, 960),
];

pub(crate) fn presets() -> impl Iterator<Item = crate::vdd_settings::VddMode> {
    PRESETS
        .iter()
        .map(|&(width, height)| crate::vdd_settings::VddMode {
            width,
            height,
            refresh_hz: 60,
        })
}

/// Shared by all pipeline generations. Only the capture thread holding
/// `lease` may change the display layout or the injector's target.
pub(crate) struct Host {
    pub options: Options,
    pub window: bool,
    pub separate_pointer: bool,
    pub access: DesktopAccess,
    pub input: Channel,
    pub problem: Mutex<Option<String>>,
    pub kde_kept_size: Mutex<Option<(u32, u32)>>,
    retry_size: std::sync::atomic::AtomicBool,
    pub notice: std::sync::atomic::AtomicU8,
    pub default_size: Mutex<Option<(u32, u32)>>,
    lease: Mutex<()>,
    last_mutter_output: Mutex<Option<String>>,
    fresh: Mutex<Option<Reading>>,
    last_read: Mutex<Option<Instant>>,
    reading: std::sync::atomic::AtomicBool,
}

pub fn install(
    shared: &mut SharedControl,
    command: Option<Options>,
    settings: &crate::settings::SettingsFile,
) -> Result<(), Error> {
    let window = command.is_none();
    let mut options = command.unwrap_or_else(|| Options {
        input: true,
        pen: true,
        deck: true,
        camera: true,
        sound: true,
        ..Options::default()
    });
    if !options.tablet {
        gst::init()?;
        // Load plugins before the first authenticated request. Cold dynamic
        // linking can otherwise consume the first-picture budget. Loading a
        // factory does not instantiate a source or open a display.
        if wayland() {
            ::pipewire::init();
        }
        for name in ["ximagesrc", "videoconvert", "appsink"] {
            if let Some(factory) = gst::ElementFactory::find(name) {
                let _ = factory.load();
            }
        }
    }
    if options.tablet
        && (options.input || options.extend.is_some() || options.output.is_some() || options.sound)
    {
        return Err("Drawing tablet mode accepts only pen input".into());
    }
    let access = Arc::new(Mutex::new(settings.linux_access));
    let policy = || window.then(|| Arc::clone(&access));
    let input = match Channel::new(options.pen, policy()) {
        Ok(input) => input,
        Err(error) if window => {
            // Lack of uinput access disables the tablet, never the screen.
            tracing::warn!(%error, "Pencil unavailable");
            options.pen = false;
            Channel::new(false, policy())?
        }
        Err(error) => return Err(error),
    };
    shared.input = Arc::new(crate::input::InputThread::desktop(input.clone()));
    if !window {
        *shared.capture_target.lock() = options.target();
        shared
            .tablet_requested
            .store(options.tablet, Ordering::SeqCst);
    }
    let host = Arc::new(Host {
        separate_pointer: !options.tablet && (wayland() || x11::cursor::available()),
        options,
        window,
        access,
        input,
        problem: Mutex::default(),
        kde_kept_size: Mutex::default(),
        retry_size: Default::default(),
        notice: Default::default(),
        default_size: Mutex::new(settings.linux_default_size.filter(|s| PRESETS.contains(s))),
        lease: Mutex::default(),
        last_mutter_output: Mutex::default(),
        fresh: Mutex::default(),
        last_read: Mutex::default(),
        reading: Default::default(),
    });
    if host.options.deck {
        shared.deck = Arc::new(crate::deck::Deck::on_linux(
            host.clone(),
            shared.session.clone(),
        ));
    }
    if window && wayland() {
        shared.sharp_text.turn_on();
    }
    shared.linux = Some(host);
    Ok(())
}

impl Host {
    pub fn permissions(&self) -> Options {
        let mut options = self.options.clone();
        if self.window {
            let access = self.access.lock().unwrap_or_default();
            options.input &= access.input;
            options.pen &= access.pen;
            options.deck &= access.deck;
            options.ease_crossing = access.ease_crossing;
        }
        options
    }

    /// A click after a rejected mode may request the same *saved* size.
    /// Retry it once, without polling the compositor for a change it refused.
    pub(crate) fn request_size(&self) {
        self.retry_size.store(true, Ordering::Release);
    }

    fn viewer(&self, shared: &SharedControl) -> Option<u32> {
        let session = shared.session.lock();
        if matches!(session.presence(), Presence::Watching { heard: true }) {
            session.session_id()
        } else {
            None
        }
    }

    fn wanted(&self, shared: &SharedControl) -> Option<super::Wanted> {
        if !self.window {
            return None;
        }
        let (device, modes) = super::connected_vdd_modes(shared)?;
        super::wanted_among(shared, device, &modes)
    }

    fn selected(&self, shared: &SharedControl, viewer: u32) -> Option<Options> {
        let mut options = self.permissions();
        if self.window {
            options.fps = requested_hz(shared);
            let target = shared.capture_target.lock().clone();
            match target {
                CaptureTarget::VirtualExtended => {
                    let size = self
                        .wanted(shared)
                        .map(|m| Size {
                            width: m.mode.width as u16,
                            height: m.mode.height as u16,
                        })
                        .unwrap_or(Size {
                            width: 1920,
                            height: 1080,
                        });
                    options.extend = Some(size);
                }
                CaptureTarget::Output(name) if !wayland() => options.output = Some(name),
                CaptureTarget::PrimaryAuto if !wayland() => {
                    options.output = x11::outputs()
                        .into_iter()
                        .find(|out| out.is_primary)
                        .map(|out| out.device_name);
                }
                _ => (),
            }
        }
        // A Drawing mode change can end the old session while the desktop
        // is being checked. Its missing size and cleared frame rate are not
        // requests to replace the monitor. Let the stream handle the handoff.
        (self.viewer(shared) == Some(viewer)).then_some(options)
    }
}

/// Restore RandR or finish an in-flight Mutter mode change before exit.
/// The capture thread normally gives up the lease immediately.
pub fn finish(shared: &SharedControl) {
    if let Some(host) = &shared.linux {
        let mut limit = Duration::from_secs(5);
        if wayland() && gnome() {
            limit += gnome::MODE_CHANGE_LIMIT;
        }
        if host.lease.try_lock_for(limit).is_none() {
            tracing::warn!("Linux desktop did not finish closing in time");
        }
    }
}

type Picture = (u32, u32, Arc<Vec<u8>>);

enum Video {
    X11(gst::Pipeline, AppSink),
    Wayland(pipewire::Reader),
}

impl Video {
    fn x11(source: String, fps: u32) -> Result<Self, Error> {
        let pipeline = gst::parse::launch(&format!(
            "{source} ! capsfilter name=rate ! videoconvert ! video/x-raw,format=BGRA ! appsink name=screen max-buffers=1 drop=true sync=false"
        ))?.downcast::<gst::Pipeline>().map_err(|_| "Missing capture pipeline")?;
        Self::set_x11_rate(&pipeline, fps)?;
        let sink = pipeline
            .by_name("screen")
            .and_then(|s| s.downcast::<AppSink>().ok())
            .ok_or("Missing GStreamer appsink")?;
        let video = Self::X11(pipeline.clone(), sink);
        if let Err(e) = pipeline.set_state(gst::State::Playing) {
            video.check()?;
            return Err(e.into());
        }
        Ok(video)
    }

    // A mirror or logical RandR monitor has no timing of its own to set.
    // Renegotiate ximagesrc in place without disturbing the user's output.
    fn set_x11_rate(pipeline: &gst::Pipeline, fps: u32) -> Result<(), Error> {
        let filter = pipeline.by_name("rate").ok_or("Missing X11 rate filter")?;
        let caps = gst::Caps::builder("video/x-raw")
            .field("framerate", gst::Fraction::new(fps.try_into()?, 1))
            .build();
        filter.set_property("caps", caps);
        Ok(())
    }

    fn check(&self) -> Result<(), Error> {
        let pipeline = match self {
            Self::Wayland(reader) => return reader.check(),
            Self::X11(pipeline, _) => pipeline,
        };
        if let Some(bus) = pipeline.bus() {
            while let Some(message) = bus.pop() {
                match message.view() {
                    gst::MessageView::Error(e) => return Err(e.error().into()),
                    gst::MessageView::Eos(_) => return Err("Screen sharing ended".into()),
                    _ => (),
                }
            }
        }
        Ok(())
    }

    fn size(&self) -> Result<Option<(u32, u32)>, Error> {
        match self {
            Self::X11(_, sink) => sink
                .property::<Option<gst::Sample>>("last-sample")
                .map(|sample| {
                    let info =
                        VideoInfo::from_caps(sample.caps().ok_or("Missing desktop format")?)?;
                    Ok((info.width(), info.height()))
                })
                .transpose(),
            Self::Wayland(reader) => reader.size(),
        }
    }

    // During format negotiation PipeWire must be able to process Start
    // before the producer signals the first frame. Sleeping between polls
    // can lose that wakeup on PipeWire 1.0, even with a static desktop.
    fn wait_for_change(&self) -> Result<(), Error> {
        let wait = Duration::from_millis(20);
        match self {
            Self::Wayland(reader) => reader.iterate(wait),
            Self::X11(..) => {
                std::thread::sleep(wait);
                Ok(())
            }
        }
    }

    fn next(&self) -> Result<Option<Picture>, Error> {
        match self {
            Self::X11(_, sink) => sink
                .try_pull_sample(gst::ClockTime::from_mseconds(20))
                .as_ref()
                .map(picture)
                .transpose(),
            Self::Wayland(reader) => reader.next(),
        }
    }

    fn stop(&self) -> Result<(), Error> {
        if let Self::X11(pipeline, _) = self {
            pipeline.set_state(gst::State::Null)?;
        }
        Ok(())
    }
}

impl Drop for Video {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

struct Mirror {
    // Close the input and display grants before disconnecting PipeWire.
    // On Mutter a disappearing stream can remove the virtual output.
    portal: Option<Portal>,
    video: Video,
    x11: Option<x11::Display>,
    wayland_display: Option<layout::Display>,
    mode_change: Option<gnome::ModeChange>,
}

impl Drop for Mirror {
    fn drop(&mut self) {
        if let Some(change) = &self.mode_change {
            change.settle();
        }
    }
}

impl Mirror {
    fn open(
        host: &Host,
        options: &Options,
        side: Option<Side>,
        existing: Option<x11::Display>,
        current: impl Fn() -> bool,
    ) -> Result<Self, Error> {
        // XWayland also sets DISPLAY. Never capture it as a fallback if the
        // user declines the portal or the desktop has no portal backend.
        let wayland = wayland();
        let mut wayland_display = None;
        let mut negotiated = None;
        let before = if wayland && !kde() && options.extend.is_some() {
            // Closing a portal session and removing its output are two
            // separate compositor events. Mutter can reuse the connector
            // on the next open. Don't count the retiring screen as part of
            // the user's desktop when identifying the replacement.
            let previous = host.last_mutter_output.lock().take();
            gnome::before_open(previous.as_deref(), &current)
                .map_err(|error| {
                    #[cfg(test)]
                    eprintln!("GNOME display inventory unavailable: {error}");
                    tracing::warn!(%error, "GNOME display inventory unavailable")
                })
                .ok()
        } else {
            None
        };
        let (video, portal, x11) = if wayland {
            if options.output.is_some() {
                return Err("Choose a monitor through the Wayland portal".into());
            }
            eprintln!("Approve sharing in your desktop's screen picker.");
            let previous =
                if kde() && options.extend.is_some() {
                    Some(kde::read().map_err(|e| {
                        format!("Install KScreen for Second Screen on Plasma ({e})")
                    })?)
                } else {
                    None
                };
            if !current() {
                return Err("Viewer left".into());
            }
            let mut portal = Portal::choose(options, &current).map_err(|e| {
                format!("Wayland screen sharing was cancelled or unavailable ({e})")
            })?;
            let reader = portal.reader(options)?;
            if let (Some(previous), Some(size)) = (previous, options.extend) {
                let mut panel = kde::identify(&previous, portal.mapping())?;
                match panel.fit_kde(size, options.fps, host.window, |turned| {
                    reader.verify_turn(turned, &current)
                }) {
                    Ok(actual) => {
                        let (w, h) = (u32::from(actual.width), u32::from(actual.height));
                        negotiated = Some((w, h));
                        *host.kde_kept_size.lock() = (size != actual).then_some((w, h));
                    }
                    Err(error) => {
                        // A desktop can refuse a change even if the mode exists.
                        // Keep streaming the current virtual output in the GUI.
                        if !host.window {
                            return Err(error);
                        }
                        panel.layout = kde::read()?;
                        let rect = panel
                            .layout
                            .screen(&panel.name)
                            .ok_or("KDE removed the virtual output")?;
                        tracing::warn!(%error,"KDE kept the existing resolution");
                        *host.kde_kept_size.lock() = Some((rect.width, rect.height));
                    }
                }
                if let Some(side) = side {
                    if let Err(error) = panel.move_to(side) {
                        tracing::warn!(%error,"KDE kept the previous position");
                    }
                }
                wayland_display = Some(panel);
            }
            (Video::Wayland(reader), Some(portal), None)
        } else if std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty()) {
            // Only an explicit CLI --mirror shares the whole X11 desktop.
            // A failed primary monitor lookup must never widen the selection.
            if host.window && options.extend.is_none() && options.output.is_none() {
                return Err(
                    "Could not find the primary X11 monitor. Check xrandr --listmonitors.".into(),
                );
            }
            let x11 = match existing {
                Some(screen) => screen,
                None => x11::Display::open(
                    options.extend,
                    options.output.as_deref(),
                    options.fps,
                    options.input || options.pen,
                    side,
                )?,
            };
            let area = x11.rect();
            eprintln!(
                "Sharing X11 area {}×{} at {},{}",
                area.width, area.height, area.left, area.top
            );
            (Video::x11(x11.source(), options.fps)?, None, Some(x11))
        } else {
            return Err("Run inside a Wayland or X11 desktop session".into());
        };
        if !current() {
            return Err("Viewer left".into());
        }
        let mut mirror = Self {
            video,
            portal,
            x11,
            wayland_display,
            mode_change: None,
        };
        // Keep disconnect, mode change and quit responsive during negotiation.
        let until = Instant::now() + Duration::from_secs(8);
        // KWin can deliver the last frame of a previous mode after it
        // accepts a new size. Wait for the matching PipeWire caps before
        // attaching the input region or announcing the stream dimensions.
        let (width, height) = loop {
            if !current() {
                return Err("Viewer left".into());
            }
            mirror.check()?;
            if let Some(size) = mirror.video.size()? {
                if negotiated.is_none_or(|expected| size == expected) {
                    break size;
                }
                if Instant::now() >= until {
                    return Err(format!(
                        "KDE requested {negotiated:?} but PipeWire is still sending {size:?}"
                    )
                    .into());
                }
            }
            if Instant::now() >= until {
                return Err("The desktop did not deliver a picture in eight seconds".into());
            }
            mirror.video.wait_for_change()?;
        };
        if let Some(display) = &mirror.x11 {
            let rect = display.rect();
            if (width, height) != (rect.width, rect.height) {
                return Err(format!(
                    "Requested {}×{} but X11 returned {width}×{height}",
                    rect.width, rect.height
                )
                .into());
            }
        }
        if let Some(before) = before {
            match gnome::identify(&before, &current) {
                Ok(mut panel) => {
                    *host.last_mutter_output.lock() = Some(panel.name.clone());
                    if !current() {
                        return Err("Viewer left".into());
                    }
                    if let Some(side) = side {
                        if let Err(error) = gnome::move_if_current(&mut panel, side, &current) {
                            if !current() {
                                return Err("Viewer left".into());
                            }
                            tracing::warn!(%error,"GNOME kept the previous position");
                        }
                    }
                    mirror.wayland_display = Some(panel);
                }
                Err(error) => {
                    #[cfg(test)]
                    eprintln!("GNOME display placement unavailable: {error}");
                    tracing::warn!(%error, ?before, "GNOME display placement unavailable")
                }
            }
        }
        if let Some(portal) = &mirror.portal {
            if options.extend.is_none() {
                if let Ok(layout) = desktop_layout() {
                    if let Some(panel) = layout.0.iter().find(|p| {
                        portal.position() == Some((p.rect.left, p.rect.top))
                            || portal.mapping() == Some(&p.name)
                            || layout.0.len() == 1
                    }) {
                        mirror.wayland_display = Some(layout::Display {
                            name: panel.name.clone(),
                            layout,
                        });
                    }
                }
            }
            let region = mirror
                .wayland_display
                .as_ref()
                .and_then(|p| p.layout.screen(&p.name));
            portal.prepare_input((width, height), region, &current)?;
            // Mutter may hide its pointer when it adds a touchscreen,
            // after acknowledging the new EIS seat. Let PipeWire publish
            // that transition before accepting the first iPad movement.
            // Keep the newest picture and handle a cancelled grant.
            if gnome()
                && portal
                    .controls()
                    .and_then(|weak| weak.upgrade())
                    .is_some_and(|r| r.touch && r.eis.get().is_some())
            {
                if let Video::Wayland(reader) = &mirror.video {
                    reader.settle_pointer(&current)?;
                }
            }
        }
        Ok(mirror)
    }

    // Reconfigure the granted stream in place. A resize should not tear
    // down the second screen, its windows, or the user's input grant.
    fn resize(&mut self, size: Size, fps: u32, current: impl Fn() -> bool) -> Result<Size, Error> {
        if !kde() {
            if let Video::Wayland(reader) = &self.video {
                // Mutter can change only the rate, at the same size.
                if reader.size()? == Some((size.width.into(), size.height.into()))
                    && (!gnome()
                        || (self.monitor_hz() == Some(fps)
                            && reader.rate().is_none_or(|rate| rate == fps)))
                {
                    return Ok(size);
                }
                let change = gnome()
                    .then(|| gnome::ModeChange::watch(self.wayland_display.as_ref()))
                    .transpose()?;
                reader.resize(size, fps)?;
                self.mode_change = change;
                return Ok(size);
            }
        }
        if kde() {
            if let (Some(panel), Video::Wayland(reader)) =
                (self.wayland_display.as_mut(), &self.video)
            {
                return panel.fit_kde(size, fps, true, |turned| {
                    reader.verify_turn(turned, current)
                });
            }
        }
        Err("Cannot resize this display in place".into())
    }

    fn retarget(&self, input: &Channel, area: CaptureGeometry) {
        if let Some(portal) = &self.portal {
            let region = self
                .wayland_display
                .as_ref()
                .and_then(|panel| panel.layout.screen(&panel.name));
            portal.retarget(area, region);
            if let Some(panel) = &self.wayland_display {
                input.set_panel(region, panel.layout.bounds());
            }
        }
    }

    fn geometry(&self) -> Result<CaptureGeometry, Error> {
        if let Some(display) = &self.x11 {
            return Ok(display.rect());
        }
        let (width, height) = self.video.size()?.ok_or("No desktop frame")?;
        Ok(CaptureGeometry {
            left: 0,
            top: 0,
            width,
            height,
        })
    }

    fn negotiated(&self) -> Option<u32> {
        match &self.video {
            Video::Wayland(reader) => reader.rate(),
            Video::X11(..) => None,
        }
    }

    fn monitor_hz(&self) -> Option<u32> {
        let name = &self.wayland_display.as_ref()?.name;
        gnome::refresh_rate(name)
            .map_err(|error| tracing::warn!(%error, "Could not read the active GNOME refresh rate"))
            .ok()
            .map(|rate| rate.round() as u32)
    }

    fn settle_mode(&self, pending: Pending, live: (u32, u32)) -> Settle {
        let now = Instant::now();
        // A size that never comes must not wait for a MonitorsChanged
        // signal that may never be emitted. Read DisplayConfig only once
        // the mode-change notifications have settled or on timeout.
        if now < pending.due && !self.resize_settled() {
            return Settle::Wait;
        }
        let rate = pending.mode.hz.and_then(|_| self.monitor_hz());
        let result = pending.settle(now, live, self.negotiated(), rate);
        if result == Settle::Reopen {
            tracing::info!(requested = ?pending.mode, active_hz = ?rate, ?live, "Reopening the second screen for the requested mode");
        }
        result
    }

    fn resize_settled(&self) -> bool {
        self.mode_change
            .as_ref()
            .is_none_or(gnome::ModeChange::finished)
    }

    fn finish_resize(&mut self) -> Result<(), Error> {
        if let (Some(change), Some(display)) = (self.mode_change.take(), &mut self.wayland_display)
        {
            change.restore(display)?;
        }
        Ok(())
    }

    pub fn check(&self) -> Result<(), Error> {
        if let Some(display) = &self.x11 {
            display.check()?;
        }
        if self.portal.as_ref().is_some_and(|p| p.ended()) {
            return Err("The desktop stopped screen sharing".into());
        }
        self.video.check()
    }
}

fn copy_rows(bytes: &[u8], stride: i32, width: u32, height: u32) -> Result<Vec<u8>, Error> {
    let stride = usize::try_from(stride)?;
    let row = width as usize * 4;
    let rows = height as usize;
    if width < 2 || height < 2 || stride < row || rows > bytes.len() / stride {
        return Err("Invalid BGRA desktop frame".into());
    }
    let mut data = frame_buffer(row * rows);
    for (from, to) in bytes
        .chunks_exact(stride)
        .take(rows)
        .zip(data.chunks_exact_mut(row))
    {
        to.copy_from_slice(&from[..row]);
    }
    Ok(data)
}

fn picture(sample: &gst::Sample) -> Result<Picture, Error> {
    let info = VideoInfo::from_caps(sample.caps().ok_or("Missing desktop format")?)?;
    let buffer = sample.buffer().ok_or("Missing desktop pixels")?;
    let frame = VideoFrameRef::from_buffer_ref_readable(buffer, &info)?;
    let (width, height) = (frame.width(), frame.height());
    let data = copy_rows(frame.plane_data(0)?, frame.plane_stride()[0], width, height)?;
    Ok((width, height, Arc::new(data)))
}

/// Revoke input before the portal, PipeWire stream or RandR output goes
/// away. This also applies to failures during capture and generation changes.
struct Sharing<'a> {
    host: &'a Host,
    shared: &'a SharedControl,
    display: Mirror,
}

fn screen_owner(shared: &SharedControl, id: u32) -> Option<[u8; 16]> {
    shared.v3.lock().as_ref()?.host.screen_owner(id)
}

impl Sharing<'_> {
    fn attach(&self, id: u32, options: &Options) -> Result<(), Error> {
        let remote = self.display.portal.as_ref().and_then(Portal::controls);
        let canvas = self.display.x11.as_ref().map(x11::Display::canvas);
        self.host.input.attach(id, options, remote, canvas)?;
        self.shared.input.update_desktop(&self.host.input);
        Ok(())
    }

    fn release_input(&self) {
        *self.shared.capture_geometry.lock() = None;
        self.host.input.detach();
        self.shared.input.update_desktop(&self.host.input);
    }

    /// Drawing mode starts a new handshake, even when both ends are still
    /// using the same screen. Keep the connector and its windows in place
    /// during the handoff. No input or frames pass through this gap.
    fn reconnect(
        &self,
        generation: u64,
        previous: u32,
        owner: [u8; 16],
        options: &Options,
    ) -> Option<u32> {
        use crate::transport::session::EndReason;
        use eternal_wire::v2::control::ByeReason;

        self.release_input();
        let shared = self.shared;
        let started = Instant::now();
        while !super::stopping(shared, generation) && shared.second_screen_chosen() {
            let (ended, presence, next) = {
                let session = shared.session.lock();
                (
                    session.last_end(),
                    session.presence(),
                    session.v3_session_id(),
                )
            };
            let (id, reason) = ended?;
            if id != previous {
                return None;
            }
            let grace = match reason {
                // The cable worker waits a second before even opening the
                // replacement tunnel. Allow time for framing and pairing
                // only if the authenticated client requested a handoff.
                EndReason::Goodbye(ByeReason::Superseded) => Duration::from_secs(6),
                EndReason::Goodbye(ByeReason::UserDisconnect)
                | EndReason::Superseded
                | EndReason::LinkLost => Duration::from_secs(1),
                _ => return None,
            };
            match presence {
                Presence::Watching { heard: true } => {
                    let id = next?;
                    let now = self.host.permissions();
                    return (screen_owner(shared, id) == Some(owner)
                        && (options.input, options.pen, options.deck)
                            == (now.input, now.pen, now.deck))
                        .then_some(id);
                }
                Presence::Nobody if started.elapsed() < grace => {
                    super::hold_heartbeats(shared);
                    std::thread::sleep(Duration::from_millis(20));
                }
                _ => return None,
            }
        }
        None
    }
}

impl Drop for Sharing<'_> {
    fn drop(&mut self) {
        self.release_input();
        *self.host.kde_kept_size.lock() = None;
        self.host.fresh.lock().take();
        *self.shared.display_monitor.lock() = None;
        *self.shared.vdd_output.lock() = None;
        *self.shared.vdd_live.lock() = Default::default();
        self.shared.sharp_text.stands(None);
        *self.shared.vdd_status.lock() = VddStatus::Inactive;
    }
}

pub(super) fn run(
    host: &Host,
    slot: &FrameSlot,
    publisher: Publisher,
    frame_number: &mut u64,
) -> Result<(), Error> {
    let shared = publisher.shared;
    let started = Instant::now();
    let stopping = || super::stopping(shared, publisher.generation);
    let wait = || {
        super::hold_heartbeats(shared);
        std::thread::sleep(Duration::from_millis(40));
    };
    let _lease = loop {
        if stopping() {
            return Ok(());
        }
        if let Some(lock) = host.lease.try_lock() {
            break lock;
        }
        wait();
    };
    let mut declined = None;
    let mut stopped = Waiting::new();
    *host.problem.lock() = None;
    let mut retained: Option<(u32, x11::Display)> = None;
    while !stopping() {
        let previous = retained.take();
        super::hold_heartbeats(shared);
        let viewer = shared.session.lock().viewer_since(started);
        let Some(id) = viewer else {
            host.notice.store(0, Ordering::Relaxed);
            *shared.vdd_status.lock() =
                if *shared.capture_target.lock() == CaptureTarget::VirtualExtended {
                    VddStatus::WaitingForClient
                } else {
                    VddStatus::Inactive
                };
            wait();
            continue;
        };
        // Never repeat a declined chooser for this viewer automatically.
        if declined == Some(id) {
            stopped.tick(Notice::Stopped, slot, publisher, frame_number);
            wait();
            continue;
        }
        *host.problem.lock() = None;
        *host.kde_kept_size.lock() = None;
        host.retry_size.store(false, Ordering::Relaxed);
        let Some(options) = host.selected(shared, id) else {
            continue;
        };
        *shared.vdd_status.lock() = if options.extend.is_some() {
            VddStatus::Attaching
        } else {
            VddStatus::Inactive
        };
        let viewer = Cell::new(id);
        let current = || !stopping() && host.viewer(shared) == Some(viewer.get());
        let result = (|| {
            let waiting = std::cell::RefCell::new((Waiting::new(), &mut *frame_number));
            let watching = || {
                if !current() {
                    return false;
                }
                super::hold_heartbeats(shared);
                if wayland() {
                    let kind = if kde() && options.extend.is_some() {
                        Notice::SelectNewOutput
                    } else {
                        Notice::Approve
                    };
                    let (wait, number) = &mut *waiting.borrow_mut();
                    wait.tick(kind, slot, publisher, number);
                }
                true
            };
            let device = shared.session.lock().client_info().map(|i| i.device_id);
            let changing = options.extend.is_some();
            let request = changing.then(|| shared.desk.asked()).flatten();
            let saved = device
                .filter(|_| changing)
                .and_then(|key| shared.desk.remembered(key));
            let mut moved = request;
            // A move or a rotation restarts capture on X11. Preserve only a
            // connector owned by the same still-connected viewer.
            let existing = match (previous, options.extend) {
                (Some((owner, mut screen)), Some(size)) if owner == id && current() => {
                    if let Err(error) = screen.reconfigure(size, options.fps, request.or(saved)) {
                        screen.check()?;
                        tracing::warn!(%error, "X11 kept the previous display layout");
                        if let Some(side) = moved.take() {
                            shared.desk.done(device, side, &Err(NotMoved::NotExtended));
                        }
                        if (screen.rect().width, screen.rect().height)
                            != (size.width.into(), size.height.into())
                        {
                            shared.desk.resized(false);
                        }
                    }
                    Some(screen)
                }
                (other, _) => {
                    drop(other);
                    None
                }
            };
            let display = match Mirror::open(host, &options, request.or(saved), existing, watching)
            {
                Ok(display) => display,
                Err(error) if !wayland() && request.or(saved).is_some() && current() => {
                    // Unsupported coordinates must not take away the working
                    // screen. Only an X11 layout is safe to retry unprompted.
                    tracing::warn!(%error, "Could not place the second screen");
                    if let Some(side) = moved.take() {
                        shared.desk.done(device, side, &Err(NotMoved::NotExtended));
                    }
                    Mirror::open(host, &options, None, None, watching)?
                }
                Err(error) => return Err(error),
            };
            if !current() {
                return Ok(());
            }
            super::hold_heartbeats(shared);
            host.notice.store(0, Ordering::Relaxed);
            let mut sharing = Sharing {
                host,
                shared,
                display,
            };
            let area = sharing.display.geometry()?;
            sharing.attach(id, &options)?;
            if !current() {
                return Ok(());
            }
            super::hold_heartbeats(shared);
            let name = sharing
                .display
                .x11
                .as_ref()
                .and_then(x11::Display::name)
                .or_else(|| {
                    sharing
                        .display
                        .wayland_display
                        .as_ref()
                        .map(|p| p.name.as_str())
                });
            if let Some(panel) = &sharing.display.wayland_display {
                let layout = &panel.layout;
                if let Some(side) = moved {
                    let screens = layout.screens(name);
                    let result = if crate::arrangement::side_now(&screens) == Some(side) {
                        Ok(screens)
                    } else {
                        Err(NotMoved::NotExtended)
                    };
                    shared.desk.done(device, side, &result);
                }
                layout.publish(
                    &shared.desk,
                    name.filter(|_| options.extend.is_some()),
                    device.filter(|_| options.extend.is_some()),
                );
                sharing.display.retarget(&host.input, area);
            }
            if sharing.display.x11.is_some() {
                let layout = layout::Layout::x11(&x11::outputs());
                if let Some(side) = moved {
                    shared.desk.done(device, side, &Ok(layout.screens(name)));
                }
                layout.publish(
                    &shared.desk,
                    name.filter(|_| options.extend.is_some()),
                    device.filter(|_| options.extend.is_some()),
                );
            }
            if options.extend.is_some() {
                *shared.vdd_output.lock() = Some(name.unwrap_or("EternalMonitor").to_owned());
                shared.vdd_live.lock().size = Some((area.width, area.height));
                *shared.vdd_status.lock() = VddStatus::Active;
            }
            *shared.capture_geometry.lock() = Some(area);
            shared.force_next_idr.store(true, Ordering::SeqCst);
            let rate = sharing.display.negotiated();
            tracing::info!(?area, ?rate, "Linux screen ready");
            stream(
                &mut sharing,
                slot,
                publisher,
                frame_number,
                area,
                &options,
                &viewer,
            )?;
            if current()
                && sharing
                    .display
                    .x11
                    .as_ref()
                    .is_some_and(x11::Display::reusable)
            {
                sharing.display.video.stop()?;
                retained = sharing.display.x11.take().map(|d| (viewer.get(), d));
            }
            Ok(())
        })();
        if let Err(error) = result {
            if current() {
                tracing::warn!(%error, "Linux desktop stopped");
                *host.problem.lock() = Some(error.to_string());
                *shared.vdd_status.lock() = if options.extend.is_some() {
                    VddStatus::Failed
                } else {
                    VddStatus::Inactive
                };
                stopped = Waiting::new();
                declined = Some(viewer.get());
            }
        }
    }
    Ok(())
}

fn stream(
    sharing: &mut Sharing<'_>,
    slot: &FrameSlot,
    publisher: Publisher,
    frame_number: &mut u64,
    mut area: CaptureGeometry,
    options: &Options,
    viewer: &Cell<u32>,
) -> Result<(), Error> {
    let shared = publisher.shared;
    let current = || {
        !super::stopping(shared, publisher.generation)
            && sharing.host.viewer(shared) == Some(viewer.get())
    };
    let owner = options
        .extend
        .and_then(|_| screen_owner(shared, viewer.get()));
    let plasma = sharing.display.portal.is_some() && kde();
    let track_rate = plasma
        || mutter()
        || sharing
            .display
            .x11
            .as_ref()
            .is_some_and(x11::Display::reusable);
    let mut requested = mode_of(options, track_rate);
    let mut capture_fps = options.fps;
    let mut resize_due: Option<(Pending, bool)> = None;
    let mut last = None;
    let mut sent = Instant::now();
    let mut checked = Instant::now();
    let mut pace = Pace::default();
    let mut marker = None;
    let mut cursor = None;
    let mut video_cursor = None;
    if sharing.display.portal.is_some() {
        shared.pointer.set_withheld(publisher, true);
    }
    let mut pointer = if sharing.host.separate_pointer {
        sharing.display.x11.as_ref().and_then(|x11| {
            let Video::X11(pipeline, _) = &sharing.display.video else {
                return None;
            };
            x11::cursor::Cursor::new(x11, pipeline, publisher)
                .map_err(|error| tracing::warn!(%error, "Using the X11 video cursor"))
                .ok()
        })
    } else {
        None
    };
    let mut crossing = None;
    let mut edge = None;
    let mut attempted = false;
    let mut text = scale::Text::new();
    let scaling = options.extend.is_some() && shared.sharp_text.is_on();
    loop {
        let frame_start = Instant::now();
        if !current() {
            let Some(owner) = owner else { break };
            crossing.take();
            let Some(id) = sharing.reconnect(publisher.generation, viewer.get(), owner, options)
            else {
                break;
            };
            viewer.set(id);
            sharing.display.check()?;
            sharing.attach(id, options)?;
            if !current() {
                break;
            }
            sharing.display.retarget(&sharing.host.input, area);
            *shared.capture_geometry.lock() = Some(area);
            shared.force_next_idr.store(true, Ordering::SeqCst);
            attempted = false;
            edge = None;
            cursor = None;
            checked = Instant::now();
        }
        let ease = options.extend.is_some()
            && if sharing.host.window {
                sharing.host.access.lock().is_some_and(|a| a.ease_crossing)
            } else {
                options.ease_crossing
            };
        if let Some(x11) = sharing.display.x11.as_ref() {
            if ease && !crate::input::linux::locked() {
                x11.ease(&mut cursor, &sharing.host.input)?;
            } else {
                cursor = None;
            }
        }
        if let (Some(portal), Some(panel)) =
            (&sharing.display.portal, &sharing.display.wayland_display)
        {
            if !ease || !options.input || !kde() {
                crossing.take();
                attempted = false;
            } else if !attempted {
                attempted = true;
                match kwin::Crossing::start(portal, panel, &sharing.host.input) {
                    Ok(script) => crossing = Some(script),
                    Err(error) => tracing::warn!(%error,"Could not enable cursor crossing"),
                }
            }
        }
        super::heartbeat(&shared.hb_capture_loop_ms);
        if checked.elapsed() >= Duration::from_millis(200) {
            sharing.display.check()?;
            if sharing.host.window && !track_rate {
                if let Video::X11(pipeline, _) = &sharing.display.video {
                    let fps = requested_hz(shared);
                    if fps != capture_fps {
                        Video::set_x11_rate(pipeline, fps)?;
                        capture_fps = fps;
                    }
                }
            }
            if sharing.display.wayland_display.is_some() {
                refresh(shared);
                let fresh = sharing.host.fresh.lock().take();
                if let (Some(panel), Some(observed)) = (&mut sharing.display.wayland_display, fresh)
                {
                    if observed.moves == shared.desk.moves()
                        && text.accepts(observed.at)
                        && observed.output == *shared.vdd_output.lock()
                        && panel.layout != observed.layout
                    {
                        observed
                            .layout
                            .screen(&panel.name)
                            .ok_or("The shared display was removed")?;
                        panel.layout = observed.layout;
                        crossing.take();
                        attempted = false;
                        edge = None;
                        sharing.display.retarget(&sharing.host.input, area);
                    }
                }
            }
            if options.extend.is_some() {
                if scaling {
                    text.watch(shared);
                }
                let Some(choice) = sharing.host.selected(shared, viewer.get()) else {
                    continue;
                };
                let selected = mode_of(&choice, track_rate);
                let Some(Mode { size, hz }) = selected else {
                    break;
                };
                // Leave the latest request queued until the previous layout
                // has been restored. A quick second turn must not replace
                // the subscription or remember a temporary position.
                let live = (area.width, area.height);
                let retry =
                    resize_due.is_none() && sharing.host.retry_size.swap(false, Ordering::Acquire);
                if resize_due.is_none() && mode::needs_change(requested, selected, live, retry) {
                    if sharing.display.x11.is_some() {
                        break;
                    }
                    crossing.take();
                    attempted = false;
                    // A rate change must not retry a rotation or resolution
                    // that Plasma already refused. Keep the working picture.
                    let same_size = requested.map(|m| m.size) == Some(size);
                    let resizing =
                        !same_size || (retry && live != (size.width.into(), size.height.into()));
                    let target = if plasma && !resizing {
                        Size {
                            width: area.width.try_into()?,
                            height: area.height.try_into()?,
                        }
                    } else {
                        size
                    };
                    requested = selected;
                    let result = sharing.display.resize(
                        target,
                        hz.unwrap_or_else(|| shared.effective_fps()),
                        current,
                    );
                    text.changed();
                    match result {
                        Ok(actual) => {
                            *sharing.host.kde_kept_size.lock() = (kde() && size != actual)
                                .then_some((u32::from(actual.width), u32::from(actual.height)));
                            let pending = Pending {
                                due: Instant::now() + Duration::from_secs(5),
                                // Only Mutter requires the PipeWire stream
                                // and compositor to confirm the same rate.
                                mode: Mode {
                                    size: actual,
                                    hz: hz.filter(|_| !plasma),
                                },
                            };
                            resize_due = Some((pending, resizing));
                        }
                        Err(error) => {
                            if resizing {
                                shared.desk.resized(false);
                                *sharing.host.kde_kept_size.lock() =
                                    plasma.then_some((area.width, area.height));
                            }
                            tracing::warn!(%error, ?hz, "The desktop kept the current mode");
                        }
                    }
                }
                if let Some((pending, resizing)) = resize_due {
                    match sharing
                        .display
                        .settle_mode(pending, (area.width, area.height))
                    {
                        Settle::Wait => {}
                        Settle::Done => {
                            if sharing.display.resize_settled() {
                                if let Err(error) = sharing.display.finish_resize() {
                                    tracing::warn!(%error, "Could not keep the second screen in place");
                                }
                                if let Some(panel) = &sharing.display.wayland_display {
                                    let device =
                                        shared.session.lock().client_info().map(|i| i.device_id);
                                    panel
                                        .layout
                                        .publish(&shared.desk, Some(&panel.name), device);
                                    text.changed();
                                    edge = None;
                                    sharing.display.retarget(&sharing.host.input, area);
                                }
                                resize_due = None;
                                if pending.mode.hz.is_some() {
                                    tracing::info!(
                                        requested = ?pending.mode.hz,
                                        negotiated = ?sharing.display.negotiated(),
                                        width = area.width,
                                        height = area.height,
                                        "GNOME second screen mode"
                                    );
                                }
                                if resizing {
                                    shared.desk.resized(
                                        requested.map(|m| m.size) == Some(pending.mode.size),
                                    );
                                }
                            }
                        }
                        // Some older portal backends only negotiate at open,
                        // and Mutter may take a new rate only then. This
                        // retry happens once for an explicit change.
                        Settle::Reopen => break,
                    }
                }
                if scaling && resize_due.is_none() {
                    if let Some(panel) = &mut sharing.display.wayland_display {
                        if text.settle(sharing.host, shared, panel, (area.width, area.height)) {
                            crossing.take();
                            attempted = false;
                            edge = None;
                            sharing.display.retarget(&sharing.host.input, area);
                            shared.force_next_idr.store(true, Ordering::SeqCst);
                        }
                    }
                }
                if let Some(side) = shared.desk.asked().filter(|_| resize_due.is_none()) {
                    if sharing.display.x11.is_some() {
                        // ximagesrc reads a fixed rectangle. Stop it before
                        // changing RandR so another screen never leaks in.
                        break;
                    }
                    let device = shared.session.lock().client_info().map(|i| i.device_id);
                    let result = if let Some(panel) = &mut sharing.display.wayland_display {
                        crossing.take();
                        attempted = false;
                        let moved = panel.move_to(side);
                        text.changed();
                        moved
                            .map(|()| panel.layout.screens(Some(&panel.name)))
                            .map_err(|error| {
                                tracing::warn!(%error,"Cannot move the virtual display");
                                NotMoved::NotExtended
                            })
                    } else {
                        Err(NotMoved::NotExtended)
                    };
                    edge = None;
                    sharing.display.retarget(&sharing.host.input, area);
                    shared.desk.done(device, side, &result);
                }
            }
            checked = Instant::now();
        }
        let sample = sharing.display.video.next()?;
        let here = shared
            .mark_pen
            .load(Ordering::Relaxed)
            .then(|| sharing.host.input.marker())
            .flatten();
        if let (Some(x11), Some(feed)) = (sharing.display.x11.as_ref(), pointer.as_mut()) {
            if let Err(error) = feed.update(x11, here.is_some()) {
                tracing::warn!(%error, "Returning the X11 pointer to the video");
                pointer = None;
            }
        }
        if ease && options.input && gnome() {
            if let (Video::Wayland(reader), Some(panel), Some(portal)) = (
                &sharing.display.video,
                &sharing.display.wayland_display,
                &sharing.display.portal,
            ) {
                if let Err(error) = crossing::leave_ipad(
                    panel,
                    portal,
                    area,
                    reader.hotspot(),
                    &mut edge,
                    &sharing.host.input,
                ) {
                    tracing::debug!(%error,"GNOME declined motion across the monitor edge");
                }
            }
        } else {
            edge = None;
        }
        let next_cursor = match &sharing.display.video {
            Video::Wayland(reader) => reader.pointer(publisher, here.is_some()),
            Video::X11(..) => None,
        };
        let moved = here != marker || next_cursor != video_cursor;
        video_cursor = next_cursor;
        marker = here;
        let cached = sample.is_none() && !moved;
        let first = last.is_none();
        if let Some(frame) = sample {
            if scaling {
                text.picture(shared);
            }
            if (frame.0, frame.1) != (area.width, area.height) {
                if sharing.display.portal.is_none() {
                    return Err("The shared X11 monitor changed size".into());
                }
                area.width = frame.0;
                area.height = frame.1;
                text.changed();
                crossing.take();
                attempted = false;
                if let Some(panel) = &mut sharing.display.wayland_display {
                    let layout = desktop_layout()?;
                    layout
                        .screen(&panel.name)
                        .ok_or("The shared display was removed")?;
                    let device = shared.session.lock().client_info().map(|i| i.device_id);
                    layout.publish(
                        &shared.desk,
                        requested.map(|_| panel.name.as_str()),
                        device.filter(|_| requested.is_some()),
                    );
                    panel.layout = layout;
                }
                edge = None;
                sharing.display.retarget(&sharing.host.input, area);
                if requested.is_some() {
                    shared.vdd_live.lock().size = Some((area.width, area.height));
                }
                *shared.capture_geometry.lock() = Some(area);
                shared.force_next_idr.store(true, Ordering::SeqCst);
            }
            last = Some(frame);
        } else if !moved
            && !super::keepalive_due(
                sent.elapsed(),
                shared.force_next_idr.load(Ordering::SeqCst),
                last.is_some(),
            )
        {
            continue;
        }
        let Some((width, height, data)) = &last else {
            continue;
        };
        if !super::note_frame(publisher, (*width, *height)) {
            break;
        }
        // Publish the route only after recording a real desktop frame.
        // The portal's 1280 × 720 instruction card uses the same pipeline.
        if first {
            *shared.display_monitor.lock() =
                Some((publisher.generation, options.extend.is_some(), 0));
        }
        *frame_number += 1;
        sent = Instant::now();
        slot.publish(RawFrame {
            frame_number: *frame_number,
            timestamp: sent,
            data: marked(data, *width, *height, marker, video_cursor.as_ref()),
            width: *width,
            height: *height,
            cached,
        });
        let budget = frame_budget_for(shared.effective_fps());
        let wait = pace.wait(frame_start, Instant::now(), budget);
        if !wait.is_zero() {
            std::thread::sleep(wait);
        }
    }
    Ok(())
}

/// Paint on the transmitted copy so moving or hiding the ring never
/// burns it into a cached frame. The desktop cursor remains the user's.
fn marked(
    data: &Arc<Vec<u8>>,
    width: u32,
    height: u32,
    marker: Option<(u16, u16, bool)>,
    cursor: Option<&pipewire::Sprite>,
) -> Arc<Vec<u8>> {
    let Some((x, y, faint)) = marker else {
        if let Some(sprite) = cursor {
            let mut frame = data.as_ref().clone();
            sprite.paint(&mut frame, width, height);
            return Arc::new(frame);
        }
        return data.clone();
    };
    let (cx, cy) = crate::input::norm_to_output_pixel(
        x,
        y,
        CaptureGeometry {
            left: 0,
            top: 0,
            width,
            height,
        },
    );
    let mut frame = data.as_ref().clone();
    crate::input::paint_ring(&mut frame, width, height, cx, cy, faint);
    Arc::new(frame)
}

#[cfg(test)]
mod wayland_touch;

#[cfg(test)]
mod tests {
    use super::*;

    /// Smoother rests for a connection that falls behind: a moment at 60.
    fn rest(shared: &SharedControl) {
        let mut picture = shared.picture.lock();
        picture.choose(Some(crate::picture::Picture::Smoother));
        picture.stream_started(1_000_000);
        picture.ipad_connected(Instant::now());
    }

    #[test]
    fn a_drawing_handoff_is_not_a_request_for_the_fallback_resolution() {
        use super::super::tests::connect_ipad_at;
        let mut shared = SharedControl::new(0, 5_000_000);
        install(&mut shared, None, &Default::default()).unwrap();
        let host = shared.linux.as_ref().unwrap();
        *shared.capture_target.lock() = CaptureTarget::VirtualExtended;
        let size = (2360, 1640);
        connect_ipad_at(&shared, 488, size, 120);
        let first = host.viewer(&shared).unwrap();
        let expected = Some("2360x1640".parse().unwrap());
        assert_eq!(host.selected(&shared, first).unwrap().extend, expected);

        // The next layout check can straddle either side of the new handshake.
        shared.disconnect_ipad();
        assert!(host.selected(&shared, first).is_none());
        connect_ipad_at(&shared, 488, size, 120);
        assert!(host.selected(&shared, first).is_none());
        let next = host.viewer(&shared).unwrap();
        assert_eq!(host.selected(&shared, next).unwrap().extend, expected);
    }

    #[test]
    fn a_slow_moment_never_becomes_the_rate_of_the_virtual_monitor() {
        let shared = SharedControl::new(0, 5_000_000);
        shared.target_fps.store(120, Ordering::SeqCst);
        assert_eq!(requested_hz(&shared), 120);
        rest(&shared);
        assert_eq!(shared.effective_fps(), 60, "Smoother rests");
        assert_eq!(requested_hz(&shared), 120);
        let options = |fps| Options {
            extend: Some("2360x1640".parse().unwrap()),
            fps,
            ..Default::default()
        };
        let asked = mode_of(&options(requested_hz(&shared)), true);
        assert_eq!(asked.unwrap().hz, Some(120));
        // The rest, and its end, change nothing on the open screen.
        let live = (2360, 1640);
        assert!(!mode::needs_change(asked, asked, live, false));
        // A rate the viewer chose does, at the same size.
        shared.client_preferred_fps.store(60, Ordering::SeqCst);
        let chosen = mode_of(&options(requested_hz(&shared)), true);
        assert_eq!(chosen.unwrap().hz, Some(60));
        assert!(mode::needs_change(asked, chosen, live, false));
        // A compositor with fixed modes keeps asking only for a size.
        let fixed = mode_of(&options(shared.effective_fps()), false);
        assert_eq!(fixed.unwrap().hz, None);
        assert!(!mode::needs_change(
            fixed,
            mode_of(&options(120), false),
            live,
            false
        ));
        assert_eq!(mode_of(&Options::default(), true), None);
    }

    /// The Duo's size follows its fold as on Windows (the reported panel's
    /// own modes), while the rate stays the one asked for.
    #[test]
    fn a_folded_duo_changes_only_the_size_at_the_rate_asked_for() {
        use crate::vdd_settings::{modes_for_client, requested_mode};
        let own = |(w, h): (u16, u16)| {
            let mode = requested_mode(&modes_for_client(w, h, 120), None).unwrap();
            assert_eq!(mode.refresh_hz, 120);
            Size {
                width: mode.width as u16,
                height: mode.height as u16,
            }
        };
        let open = own((2670, 1878));
        let folded = own((1398, 2034));
        assert_eq!((open.width, open.height), (2670, 1878));
        assert_eq!((folded.width, folded.height), (2034, 1398));
        let shared = SharedControl::new(0, 5_000_000);
        shared.target_fps.store(120, Ordering::SeqCst);
        let at = |size| {
            mode_of(
                &Options {
                    extend: Some(size),
                    fps: requested_hz(&shared),
                    ..Default::default()
                },
                true,
            )
        };
        let unfolded = at(open);
        // Folding while Smoother rests keeps 120, at the outer size.
        rest(&shared);
        let outer = at(folded);
        assert_eq!(outer.unwrap().hz, Some(120));
        assert!(mode::needs_change(unfolded, outer, (2670, 1878), false));
        assert!(!mode::needs_change(outer, at(folded), (2034, 1398), false));
        let pending = Pending {
            due: Instant::now() + Duration::from_secs(5),
            mode: outer.unwrap(),
        };
        assert_eq!(
            pending.settle(Instant::now(), (2034, 1398), Some(120), Some(120)),
            Settle::Done
        );
    }

    /// Exercise the running capture loop, including its one permitted reopen.
    #[test]
    #[ignore = "scripts/test-linux-wayland.sh --cancel starts a private compositor and portal"]
    fn leaving_the_picker_closes_it_and_the_next_viewer_can_share() {
        assert_eq!(
            std::env::var("ETERNAL_TEST_DESKTOP").as_deref(),
            Ok("gnome-headless")
        );
        assert!(mutter());
        let home = std::path::PathBuf::from(std::env::var_os("HOME").unwrap());
        let visible = home.join("picker-visible");
        let closed = home.join("picker-closed");
        assert!(!visible.exists() && !closed.exists());
        let options = Options {
            input: true,
            extend: Some("2360x1240".parse().unwrap()),
            ..Default::default()
        };
        let mut shared = SharedControl::new(0, 5_000_000);
        install(&mut shared, Some(options.clone()), &Default::default()).unwrap();
        let host = shared.linux.as_ref().unwrap();
        let original = desktop_layout().unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        let cancelled = Portal::choose(&options, || !visible.exists() && Instant::now() < deadline);
        assert!(visible.exists(), "The first picker never appeared");
        assert!(cancelled.is_err(), "Sharing started for a departed viewer");
        let deadline = Instant::now() + Duration::from_secs(8);
        while !closed.exists() {
            assert!(Instant::now() < deadline, "The first picker stayed open");
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(desktop_layout().unwrap(), original);
        let deadline = Instant::now() + Duration::from_secs(30);
        let display =
            Mirror::open(host, &options, None, None, || Instant::now() < deadline).unwrap();
        let area = display.geometry().unwrap();
        assert_eq!((area.width, area.height), (2360, 1240));
        drop(display);
        wait_for_original(&original);
    }

    /// A PipeWire rate by itself is not evidence of the monitor's mode.
    #[test]
    #[ignore = "scripts/test-linux-wayland.sh --refresh starts a private compositor and portal"]
    fn gnome_changes_only_the_rate_of_the_second_screen() {
        assert_eq!(
            std::env::var("ETERNAL_TEST_DESKTOP").as_deref(),
            Ok("gnome-headless")
        );
        assert!(mutter());
        check_refresh_changes("GNOME", gnome::refresh_rate);
    }

    #[test]
    #[ignore = "scripts/test-linux-mirror.sh --extended starts a private Xorg server"]
    fn xorg_changes_only_the_rate_of_the_second_screen() {
        assert_eq!(std::env::var("ETERNAL_TEST_DESKTOP").as_deref(), Ok("xorg"));
        assert!(!wayland());
        check_refresh_changes("Xorg", x11::refresh_rate);
    }

    #[test]
    #[ignore = "requires a private Plasma Wayland session with custom virtual output modes"]
    fn plasma_changes_only_the_rate_of_the_second_screen() {
        assert_eq!(
            std::env::var("ETERNAL_TEST_DESKTOP").as_deref(),
            Ok("kde-vm")
        );
        assert!(wayland() && kde());
        check_refresh_changes("Plasma", kde::refresh_rate);
    }

    #[test]
    #[ignore = "scripts/test-linux-mirror.sh --extended starts a private Xorg server"]
    fn xorg_mirror_changes_capture_rate_without_changing_the_monitor() {
        assert_eq!(std::env::var("ETERNAL_TEST_DESKTOP").as_deref(), Ok("xorg"));
        let mut shared = SharedControl::new(0, 5_000_000);
        install(&mut shared, None, &Default::default()).unwrap();
        let host = shared.linux.as_ref().unwrap();
        *shared.capture_target.lock() = CaptureTarget::PrimaryAuto;
        shared.target_fps.store(120, Ordering::SeqCst);
        shared.client_preferred_fps.store(30, Ordering::SeqCst);
        super::super::tests::connect_ipad_at(&shared, 488, (1280, 720), 120);
        let viewer = Cell::new(host.viewer(&shared).unwrap());
        let publisher = Publisher::live(&shared);
        let (slot, _frames) = super::super::frame_slot();
        let original = test_layout();
        let hz = x11::refresh_rate("DUMMY0").unwrap();
        let options = host.selected(&shared, viewer.get()).unwrap();
        let display = Mirror::open(host, &options, None, None, || true).unwrap();
        let area = display.geometry().unwrap();
        let Video::X11(_, sink) = &display.video else {
            unreachable!();
        };
        let sink = sink.clone();
        let mut sharing = Sharing {
            host,
            shared: &shared,
            display,
        };
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let _stop = Stop(&shared);
                for fps in [30, 120, 60, 30] {
                    shared.client_preferred_fps.store(fps, Ordering::SeqCst);
                    let end = Instant::now() + Duration::from_secs(5);
                    loop {
                        assert!(Instant::now() < end, "No picture at {fps} fps");
                        if let Some(sample) = sink.property::<Option<gst::Sample>>("last-sample") {
                            let info = VideoInfo::from_caps(sample.caps().unwrap()).unwrap();
                            assert_eq!((info.width(), info.height()), (1280, 720));
                            if info.fps() == gst::Fraction::new(fps as i32, 1) {
                                break;
                            }
                        }
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    assert_eq!(test_layout(), original);
                    assert_eq!(x11::refresh_rate("DUMMY0").unwrap(), hz);
                }
            });
            let mut number = 0;
            stream(
                &mut sharing,
                &slot,
                publisher,
                &mut number,
                area,
                &options,
                &viewer,
            )
            .unwrap();
            assert!(number > 0);
        });
    }

    struct Stop<'a>(&'a SharedControl);
    impl Drop for Stop<'_> {
        fn drop(&mut self) {
            self.0.running.store(false, Ordering::SeqCst);
        }
    }

    fn test_layout() -> layout::Layout {
        if wayland() {
            desktop_layout().unwrap()
        } else {
            layout::Layout::x11(&x11::list().unwrap())
        }
    }

    fn check_refresh_changes(desktop: &str, refresh: fn(&str) -> Result<f64, Error>) {
        let mut shared = SharedControl::new(0, 5_000_000);
        install(&mut shared, None, &Default::default()).unwrap();
        let host = shared.linux.as_ref().unwrap();
        *host.access.lock() = Some(Access {
            input: true,
            ..Default::default()
        });
        let original = test_layout();
        *shared.capture_target.lock() = CaptureTarget::VirtualExtended;
        shared.target_fps.store(120, Ordering::SeqCst);
        shared.client_preferred_fps.store(60, Ordering::SeqCst);
        let publisher = Publisher::live(&shared);
        let (slot, _frames) = super::super::frame_slot();
        // A desktop mode change can finish after the previous app has left.
        // The restart extends its deadline even if it never answers again.
        let size = (2360, 1240);
        super::super::tests::connect_ipad_at(&shared, 487, size, 120);
        shared
            .session
            .lock()
            .transport_resumed(Instant::now(), false);
        std::thread::scope(|scope| {
            let _stop = Stop(&shared);
            let running = scope.spawn(|| {
                let mut number = 0;
                run(host, &slot, publisher, &mut number).unwrap();
            });
            let until = Instant::now() + Duration::from_secs(3);
            while *shared.vdd_status.lock() == VddStatus::Inactive {
                assert!(Instant::now() < until, "capture did not start");
                std::thread::sleep(Duration::from_millis(20));
            }
            assert_eq!(*shared.vdd_status.lock(), VddStatus::WaitingForClient);
            assert_eq!(host.notice.load(Ordering::Relaxed), 0);
            shared.disconnect_ipad();
            std::thread::sleep(Duration::from_millis(350));
            assert_eq!(test_layout(), original, "no monitor without a viewer");
            assert_eq!(*shared.display_monitor.lock(), None);
            super::super::tests::connect_ipad_at(&shared, 488, size, 120);
            let desired = (u32::from(size.0), u32::from(size.1));
            let wait = |hz| {
                let end = Instant::now() + Duration::from_secs(if wayland() { 70 } else { 10 });
                let mut seen = None;
                loop {
                    assert!(
                        !running.is_finished(),
                        "capture stopped before reaching {hz} Hz"
                    );
                    if let Some(problem) = host.problem.lock().clone() {
                        panic!("capture error: {problem}");
                    }
                    let name = shared.vdd_output.lock().clone();
                    let geometry = *shared.capture_geometry.lock();
                    if let (Some(name), Some(area)) = (name, geometry) {
                        let active = refresh(&name).ok().map(|r| r.round() as u32);
                        let mode = (area.width, area.height, active);
                        if seen != Some(mode) {
                            eprintln!("{desktop} requested {hz} Hz, active {name} {mode:?}");
                            seen = Some(mode);
                        }
                        if (area.width, area.height) == desired
                            && active == Some(hz)
                            && *shared.vdd_status.lock() == VddStatus::Active
                            && *shared.display_monitor.lock()
                                == Some((publisher.generation, true, 0))
                        {
                            break;
                        }
                    }
                    assert!(
                        Instant::now() < end,
                        "{desktop} never reached {desired:?} at {hz} Hz, last {seen:?}"
                    );
                    std::thread::sleep(Duration::from_millis(100));
                }
            };
            wait(60);
            shared.client_preferred_fps.store(120, Ordering::SeqCst);
            wait(120);
            rest(&shared);
            assert_eq!(shared.effective_fps(), 60);
            std::thread::sleep(Duration::from_secs(1));
            wait(120);
            shared.client_preferred_fps.store(60, Ordering::SeqCst);
            wait(60);
            shared.disconnect_ipad();
            wait_for_original(&original);
            drop(_stop);
            running.join().unwrap();
        });
        assert_eq!(*shared.display_monitor.lock(), None);
        wait_for_original(&original);
    }

    #[test]
    #[ignore = "scripts/test-linux-wayland.sh starts a private compositor and portal"]
    fn wayland_moves_resizes_closes_and_reopens() {
        let plasma = kde();
        assert_eq!(
            std::env::var("ETERNAL_TEST_DESKTOP").as_deref(),
            Ok(if plasma { "kde-vm" } else { "gnome-headless" })
        );
        let mut shared = SharedControl::new(0, 5_000_000);
        let mut options = Options {
            input: true,
            extend: Some("2360x1240".parse().unwrap()),
            ..Default::default()
        };
        install(&mut shared, Some(options.clone()), &Default::default()).unwrap();
        let host = shared.linux.as_ref().unwrap();
        let original = desktop_layout().unwrap();
        assert_eq!(original.0.len(), 1);
        if plasma {
            assert_eq!(original.0[0].name, "Virtual-1");
            assert_eq!(original.bounds(), (1920, 1080));
        } else {
            assert_eq!(original.0[0].name, "Meta-0");
            assert_eq!(original.bounds(), (1024, 600));
        }
        eprintln!("Requesting a keyboard with no screen");

        // A buttons-only connection can ask for a keyboard without
        // creating a virtual monitor or grabbing the existing one.
        let active = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let live = active.clone();
        let keys = portal::Shortcuts::ask(42, move || live.load(Ordering::Acquire)).unwrap();
        let until = Instant::now() + Duration::from_secs(30);
        while keys.target().is_none() {
            assert!(!keys.ended() && Instant::now() < until, "No keyboard grant");
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(desktop_layout().unwrap().0.len(), 1);
        assert!(keys.target().unwrap().shortcut(&[], Some(42), None));
        active.store(false, Ordering::Release);
        let until = Instant::now() + Duration::from_secs(3);
        while !keys.ended() {
            assert!(
                Instant::now() < until,
                "A disconnected device kept the keyboard"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(keys.target().is_none());
        for round in 0..2 {
            if gnome() && round == 1 {
                options.fps = 120;
            }
            eprintln!("Requesting virtual output {round}");
            let deadline = Instant::now() + Duration::from_secs(30);
            let mut display =
                Mirror::open(host, &options, None, None, || Instant::now() < deadline).unwrap();
            let area = display.geometry().unwrap();
            assert_eq!((area.width, area.height), (2360, 1240));
            if gnome() {
                let screen = &display.wayland_display.as_ref().unwrap().name;
                let hz = gnome::refresh_rate(screen).unwrap();
                eprintln!("GNOME created the virtual monitor at {hz} Hz");
                assert_eq!(hz.round() as u32, options.fps);
            }
            let portal = display.portal.as_ref().unwrap();
            let remote = portal.controls().unwrap().upgrade().unwrap();
            assert!(remote.eis.get().is_some());
            drop(remote);
            host.input
                .attach(5, &options, portal.controls(), None)
                .unwrap();
            // A working portal grant is insufficient if the compositor sends
            // the cursor into another output. Read back actual compositor
            // coordinates, including a move to a corner outside the main
            // monitor's dimensions.
            display.retarget(&host.input, area);
            moves_on_the_second_screen(&display, host, area);
            if round == 0 {
                for side in [Side::Left, Side::Above, Side::Below, Side::Right] {
                    let panel = display.wayland_display.as_mut().unwrap();
                    panel.move_to(side).unwrap();
                    let screens = panel.layout.screens(Some(&panel.name));
                    assert_eq!(crate::arrangement::side_now(&screens), Some(side));
                    display.retarget(&host.input, area);
                    display.check().unwrap();
                }
                if plasma {
                    for (side, percent) in [
                        (Side::Left, 150),
                        (Side::Above, 200),
                        (Side::Below, 125),
                        (Side::Right, 100),
                    ] {
                        let panel = display.wayland_display.as_mut().unwrap();
                        panel.move_to(side).unwrap();
                        panel.set_scale(percent).unwrap();
                        assert_eq!(
                            crate::arrangement::side_now(&panel.layout.screens(Some(&panel.name))),
                            Some(side)
                        );
                        let logical = panel.layout.screen(&panel.name).unwrap();
                        assert_eq!(logical.width, (236000. / f64::from(percent)).round() as u32);
                        assert_eq!(
                            logical.height,
                            (124000. / f64::from(percent)).round() as u32
                        );
                        assert_eq!(panel.layout.0.len(), 2);
                        let built_in = panel.layout.screen("Virtual-1").unwrap();
                        assert_eq!((built_in.width, built_in.height), (1920, 1080));
                        display.retarget(&host.input, area);
                        assert_eq!(display.geometry().unwrap(), area);
                        display.check().unwrap();
                    }
                }
                display
                    .wayland_display
                    .as_mut()
                    .unwrap()
                    .move_to(Side::Left)
                    .unwrap();
            }
            // Check placement in the first session. In the second close
            // immediately on the first new frame, before Mutter's idle pass.
            if round == 0 || gnome() {
                let size: Size = "1640x2360".parse().unwrap();
                let fps = if gnome() { 90 } else { 60 };
                assert_eq!(display.resize(size, fps, || true).unwrap(), size);
                let until = Instant::now() + Duration::from_secs(6);
                loop {
                    display.check().unwrap();
                    let now = display.geometry().unwrap();
                    if (now.width, now.height) == (1640, 2360) {
                        if round == 0 {
                            // The first new frame and the shell's idle pass
                            // have independent deadlines. A timeout in the
                            // production guard must not count as a pass.
                            let settled = Instant::now() + gnome::MODE_CHANGE_LIMIT;
                            while !display.resize_settled() {
                                assert!(Instant::now() < settled);
                                display.check().unwrap();
                                std::thread::sleep(Duration::from_millis(20));
                            }
                            if let Some(change) = &display.mode_change {
                                assert!(change.confirmed(), "Mutter did not settle");
                            }
                            display.finish_resize().unwrap();
                            let panel = display.wayland_display.as_ref().unwrap();
                            let actual = desktop_layout().unwrap();
                            if gnome() {
                                assert_eq!(
                                    gnome::refresh_rate(&panel.name).unwrap().round() as u32,
                                    fps
                                );
                            }
                            assert!(actual.matches(&panel.layout));
                            assert_eq!(actual.screen(&panel.name).unwrap().left, 0);
                            assert_eq!(
                                actual.0.iter().find(|p| p.primary).unwrap().rect.left,
                                1640
                            );
                        }
                        break;
                    }
                    assert!(Instant::now() < until, "Still {:?}", now);
                    display.video.wait_for_change().unwrap();
                }
            }
            host.input.detach();
            drop(display);
            wait_for_original(&original);
        }
    }

    fn wait_for_original(original: &layout::Layout) {
        let until = Instant::now() + Duration::from_secs(4);
        while !test_layout().matches(original) {
            assert!(Instant::now() < until, "The extra monitor was not removed");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    pub(super) fn movement(
        event_id: u32,
        x_norm: u16,
        y_norm: u16,
    ) -> eternal_wire::v2::control::InputEvent {
        eternal_wire::v2::control::InputEvent {
            input_ver: 1,
            kind: crate::input::KIND_MOUSE_ABS,
            phase: crate::input::PHASE_MOVED,
            buttons: 0,
            event_id,
            x_norm,
            y_norm,
            pressure_x1000: 0,
            scroll_dx: 0,
            scroll_dy: 0,
            keycode: 0,
            modifiers: 0,
            client_time_us: 0,
            tilt_x: 0,
            tilt_y: 0,
        }
    }

    fn wait_for_cursor(
        display: &Mirror,
        area: CaptureGeometry,
        event: &eternal_wire::v2::control::InputEvent,
    ) {
        let Video::Wayland(reader) = &display.video else {
            panic!("Not a Wayland screen")
        };
        let (x, y) = crate::input::norm_to_output_pixel(event.x_norm, event.y_norm, area);
        let until = Instant::now() + Duration::from_secs(3);
        loop {
            reader.next().unwrap();
            let at = reader.hotspot();
            if at.is_some_and(|(a, b)| x.abs_diff(a) <= 1 && y.abs_diff(b) <= 1) {
                eprintln!("PipeWire pointer {at:?}, requested {x},{y}");
                break;
            }
            assert!(
                Instant::now() < until,
                "Pointer is at {at:?}, expected {x},{y}"
            );
        }
    }

    fn moves_on_the_second_screen(display: &Mirror, host: &Host, area: CaptureGeometry) {
        use crate::input::Sink;
        let mut input = host.input.clone();
        for (event_id, x_norm, y_norm) in [(1, 49152, 32768), (2, 0, u16::MAX), (3, 32768, 32768)] {
            let event = movement(event_id, x_norm, y_norm);
            input.relay(5, &event, area, false);
            wait_for_cursor(display, area, &event);
            if gnome() && event_id == 2 {
                check_crossing(display, host, area);
            }
        }
    }

    #[test]
    #[ignore = "Needs a disposable Wayland desktop and uinput. See scripts/test-linux-wayland.sh --pencil"]
    fn pencil_reaches_the_shared_wayland_monitor_without_keyboard_access() {
        use crate::input::{Sink, KIND_PENCIL, PHASE_BEGAN, PHASE_MOVED};
        let plasma = kde();
        assert_eq!(
            std::env::var("ETERNAL_TEST_DESKTOP").as_deref(),
            Ok(if plasma { "kde-vm" } else { "gnome-headless" })
        );
        // Include Plasma versions that only offer one fixed virtual mode.
        let size = if plasma { "1920x1080" } else { "2360x1240" };
        let options = Options {
            pen: true,
            input: false,
            extend: Some(size.parse().unwrap()),
            ..Default::default()
        };
        let mut shared = SharedControl::new(0, 5_000_000);
        install(&mut shared, Some(options.clone()), &Default::default()).unwrap();
        let host = shared.linux.as_ref().unwrap();
        let original = desktop_layout().unwrap();
        assert_eq!(original.0.len(), 1);
        let deadline = Instant::now() + Duration::from_secs(30);
        let display =
            Mirror::open(host, &options, None, None, || Instant::now() < deadline).unwrap();
        let area = display.geometry().unwrap();
        assert_eq!(
            (area.width, area.height),
            if plasma { (1920, 1080) } else { (2360, 1240) }
        );
        let portal = display.portal.as_ref().unwrap();
        let grant = portal.controls().unwrap().upgrade().unwrap();
        assert!(!grant.keyboard && !grant.touch);
        drop(grant);
        let mut input = host.input.clone();
        input.attach(5, &options, portal.controls(), None).unwrap();
        display.retarget(&input, area);
        assert_eq!(desktop_layout().unwrap().0.len(), 2);
        assert!(!input.right_click(5, crate::input::neutral::NormPoint { x: 4, y: 8 }, area));
        let cursor = plasma.then(|| {
            let panel = display.wayland_display.as_ref().unwrap();
            let screen = panel.layout.screen(&panel.name).unwrap();
            (kwin::TestCursor::watch(portal).unwrap(), screen)
        });
        // Hover, put the tip down, then drag. Check both the ring and
        // the compositor's cursor. A tablet event can move just one.
        for (event_id, phase, x, y) in [
            (1, PHASE_MOVED, 0, u16::MAX),
            (2, PHASE_BEGAN, u16::MAX, u16::MAX),
            (3, PHASE_MOVED, 32768, 32768),
        ] {
            let mut event = movement(event_id, x, y);
            event.kind = KIND_PENCIL;
            event.phase = phase;
            if event_id != 1 {
                event.buttons = 1;
                event.pressure_x1000 = 600;
            }
            input.relay(5, &event, area, false);
            let (mx, my, _) = input.marker().unwrap();
            assert_eq!((mx, my), (x, y));
            if let Some((watch, screen)) = &cursor {
                watch.expect(crate::input::norm_to_output_pixel(x, y, *screen));
            } else {
                wait_for_cursor(&display, area, &event);
            }
        }
        drop(cursor);
        input.detach();
        assert!(input.marker().is_none());
        drop(display);
        wait_for_original(&original);
    }

    fn check_crossing(display: &Mirror, host: &Host, area: CaptureGeometry) {
        let panel = display.wayland_display.as_ref().unwrap();
        // The fresh GNOME desktop places the test monitor to the right.
        let portal = display.portal.as_ref().unwrap();
        let grant = portal.controls().unwrap().upgrade().unwrap();
        let eis = grant.eis.get().unwrap();
        let Video::Wayland(reader) = &display.video else {
            unreachable!()
        };
        let mut previous = Some((1050, area.height as i32 - 1));
        crossing::leave_ipad(
            panel,
            portal,
            area,
            reader.hotspot(),
            &mut previous,
            &host.input,
        )
        .unwrap();
        assert!(
            previous.is_none(),
            "A remote move to the corner must not leave the iPad"
        );
        std::thread::sleep(Duration::from_millis(100));
        // Only a local mouse (here simulated through the test desktop's
        // own EIS connection) should be helped over the missing edge.
        eis.relative(50, 0).unwrap();
        // Four separate cursor updates: approach, edge, leave and return.
        // Under software rendering a single update can take over a second.
        let until = Instant::now() + Duration::from_secs(12);
        let mut stage = 0;
        loop {
            reader.next().unwrap();
            let here = reader.hotspot();
            crossing::leave_ipad(panel, portal, area, here, &mut previous, &host.input).unwrap();
            if stage == 0 && here.is_some_and(|(x, y)| x > 10 && y > 1000) {
                stage = 1;
                eis.relative(-100, 0).unwrap();
            } else if stage == 1 && here.is_none() {
                stage = 2;
                eis.relative(20, 0).unwrap();
            } else if stage == 2 && here.is_some_and(|(x, y)| x < 100 && (0..600).contains(&y)) {
                eprintln!("Crossed from the bottom edge and returned at {here:?}");
                break;
            }
            assert!(
                Instant::now() < until,
                "Blocked edge, stage {stage}, pointer at {here:?}"
            );
        }
    }

    #[test]
    fn desktop_rows_skip_stride_padding_and_leave_ffmpeg_padding() {
        let image = copy_rows(
            &[1; 12].into_iter().chain([2; 12]).collect::<Vec<_>>(),
            12,
            2,
            2,
        )
        .unwrap();
        assert_eq!(&image[..8], &[1; 8]);
        assert_eq!(&image[8..16], &[2; 8]);
        assert_eq!(&image[16..], &[0; super::super::FRAME_PADDING]);
        assert!(copy_rows(&[1; 16], 12, 2, 2).is_err());
        assert!(copy_rows(&[1; 16], 4, 2, 2).is_err());
        assert!(copy_rows(&[1; 16], -8, 2, 2).is_err());
    }
}
