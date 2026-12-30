//! StatusNotifierItem and a per-settings-folder activation socket. The window
//! remains usable if the shell has no tray or the tray disappears mid-session.

use super::{
    hides_on_close,
    menu::{Button, Dot, TrayAction, TraySnapshot},
    sign_in_target, Command, TrayCommand,
};
use crate::gui::{
    home::Way,
    quit_ask::{About, QuitAsk},
    AnalyzerApp, ClientSnapshot,
};
use crate::i18n::tr;
use eframe::egui::{self, ViewportCommand};
use ksni::{menu::StandardItem, MenuItem, TrayMethods};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::time::Instant;
use std::{
    cell::Cell,
    os::unix::{fs::FileTypeExt, net::UnixDatagram},
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, LazyLock,
    },
    time::Duration,
};
use tokio::sync::watch;

mod activation;
#[cfg(test)]
mod bus_tests;

struct Action {
    event: TrayAction,
    token: Option<String>,
}

const SOCKET: &str = "show-window.socket";

pub(crate) fn raise_linux_window(dir: &Path) -> bool {
    UnixDatagram::unbound()
        .and_then(|socket| {
            socket.set_nonblocking(true)?;
            let mut request = b"show".to_vec();
            if let Ok(token) = std::env::var("XDG_ACTIVATION_TOKEN") {
                if token.len() <= 4096 {
                    request.extend_from_slice(token.as_bytes());
                }
            }
            socket.send_to(&request, dir.join(SOCKET))
        })
        .is_ok()
}

fn listen(dir: &Path) -> std::io::Result<UnixDatagram> {
    // The main process owns a lock on this private directory. A stale
    // socket can remain after a crash. Never replace a regular file.
    let socket = dir.join(SOCKET);
    if socket
        .symlink_metadata()
        .is_ok_and(|m| m.file_type().is_socket())
    {
        std::fs::remove_file(&socket)?;
    }
    let socket = UnixDatagram::bind(socket)?;
    socket.set_nonblocking(true)?;
    Ok(socket)
}

#[derive(Clone, PartialEq, Eq)]
struct View {
    state: TraySnapshot,
    /// The window's language and device: the tray draws on a worker thread,
    /// whose own are English and an iPad.
    language: crate::i18n::Lang,
    device: crate::i18n::Device,
}

struct Item {
    view: View,
    events: mpsc::Sender<Action>,
    available: Arc<AtomicBool>,
    ctx: egui::Context,
}

impl Item {
    /// Text of the menu or the tooltip, as the window says it.
    fn say<T>(&self, text: impl FnOnce() -> T) -> T {
        crate::i18n::as_the_window(self.view.language, self.view.device, text)
    }

    fn entries(&self) -> Vec<MenuItem<Self>> {
        let state = &self.view.state;
        let mut items = Vec::new();
        let line = |label: &str| {
            StandardItem {
                label: label.replace('_', "__"),
                enabled: false,
                ..Default::default()
            }
            .into()
        };
        items.push(line(state.title()));
        for detail in [state.status(), state.note(), &state.camera_line()] {
            if !detail.is_empty() {
                items.push(line(detail));
            }
        }
        items.push(MenuItem::Separator);
        for button in Button::ALL {
            let Some(action) = state.action(button) else {
                continue;
            };
            if button == Button::Open && state.live() {
                items.push(MenuItem::Separator);
            }
            items.push(
                // A blocked mode opens Settings, which says what it needs.
                StandardItem {
                    label: state.button_name(button),
                    activate: Box::new(move |item: &mut Item| item.request(action)),
                    ..Default::default()
                }
                .into(),
            );
        }
        items
    }

    fn request(&self, event: TrayAction) {
        let _ = self.events.send(Action {
            event,
            token: ksni::current_xdg_activation_token(),
        });
        self.ctx.request_repaint();
    }
}

fn icon(camera: bool) -> Vec<ksni::Icon> {
    static ICON: LazyLock<Vec<ksni::Icon>> = LazyLock::new(|| {
        let Ok(mut image) = eframe::icon_data::from_png_bytes(crate::build_identity::ICON) else {
            return Vec::new();
        };
        for color in image.rgba.as_chunks_mut::<4>().0 {
            color.rotate_right(1);
        }
        vec![ksni::Icon {
            width: image.width as i32,
            height: image.height as i32,
            data: image.rgba,
        }]
    });
    let mut icons = ICON.clone();
    if camera {
        for icon in &mut icons {
            let width = icon.width;
            for (i, pixel) in icon.data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let x = i as i32 % width - width * 4 / 5;
                let y = i as i32 / width - width / 5;
                if x * x + y * y < (width / 7).pow(2) {
                    pixel.copy_from_slice(&[255, 232, 44, 49]);
                }
            }
        }
    }
    icons
}

impl ksni::Tray for Item {
    fn id(&self) -> String {
        crate::build_identity::NAME.into()
    }
    fn title(&self) -> String {
        crate::build_identity::NAME.into()
    }
    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        icon(self.view.state.camera.is_some())
    }
    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: self.title(),
            description: gio::glib::markup_escape_text(&self.say(|| self.view.state.window_name()))
                .to_string(),
            ..Default::default()
        }
    }
    fn activate(&mut self, _: i32, _: i32) {
        self.request(TrayAction::Open)
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        self.say(|| self.entries())
    }

    fn status(&self) -> ksni::Status {
        if self.view.state.camera.is_some()
            || self.view.state.dot() == Dot::Problem && self.view.state.live()
        {
            ksni::Status::NeedsAttention
        } else {
            ksni::Status::Active
        }
    }
    fn watcher_offline(&self, _: ksni::OfflineReason) -> bool {
        self.available.store(false, Ordering::Release);
        self.ctx.request_repaint();
        false
    }
}

// ksni starts monitoring the panel after registration. A panel can
// disappear between those two calls, leaving a live item with no icon.
// Subscribe before registration and confirm there was one uninterrupted
// owner through the end of ksni's setup.
async fn register(item: Item) -> Option<ksni::Handle<Item>> {
    use ashpd::zbus::{fdo::DBusProxy, names::BusName, Connection};
    use futures_util::{FutureExt, StreamExt};
    const WATCHER: &str = "org.kde.StatusNotifierWatcher";
    let bus = Connection::session().await.ok()?;
    let dbus = DBusProxy::new(&bus).await.ok()?;
    let mut changes = dbus
        .receive_name_owner_changed_with_args(&[(0, WATCHER)])
        .await
        .ok()?;
    let name = BusName::from_static_str(WATCHER).ok()?;
    let handle = item.spawn().await.ok()?;
    // A round trip on the connection receiving the ownership signals.
    let watching = dbus.name_has_owner(name).await;
    if !matches!(watching, Ok(true))
        || changes.next().now_or_never().is_some()
        || handle.is_closed()
    {
        handle.shutdown().await;
        return None;
    }
    Some(handle)
}

async fn serve(
    mut views: watch::Receiver<Option<View>>,
    events: mpsc::Sender<Action>,
    available: Arc<AtomicBool>,
    answered: Arc<AtomicBool>,
    ctx: egui::Context,
) {
    loop {
        let Some(view) = views.borrow_and_update().clone() else {
            if views.changed().await.is_err() {
                return;
            }
            continue;
        };
        let item = Item {
            view,
            events: events.clone(),
            available: available.clone(),
            ctx: ctx.clone(),
        };
        // A successful spawn verifies that a desktop notifier is registered.
        // In particular GNOME may have no AppIndicator extension.
        let Some(handle) = register(item).await else {
            answered.store(true, Ordering::Release);
            ctx.request_repaint();
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(5)) => {},
                change = views.changed() => if change.is_err() {return},
            }
            continue;
        };
        // Available before answered, so the window never reads a missing tray.
        available.store(true, Ordering::Release);
        answered.store(true, Ordering::Release);
        ctx.request_repaint();
        while !handle.is_closed() {
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(1)) => continue,
                change = views.changed() => if change.is_err() {break},
            }
            let Some(view) = views.borrow_and_update().clone() else {
                break;
            };
            if handle.update(move |item| item.view = view).await.is_none() {
                break;
            }
        }
        available.store(false, Ordering::Release);
        ctx.request_repaint();
        handle.shutdown().await;
        if views.has_changed().is_err() {
            return;
        }
    }
}

struct CameraRequest {
    reader: String,
    message: &'static str,
    click: tokio::sync::oneshot::Receiver<String>,
}

#[derive(Default)]
pub(in crate::gui) struct Tray {
    ctx: Option<egui::Context>,
    socket: Option<UnixDatagram>,
    events: Option<mpsc::Receiver<Action>>,
    views: Option<watch::Sender<Option<View>>>,
    available: Arc<AtomicBool>,
    /// The desktop said whether it has a tray since the setting was turned on.
    answered: Arc<AtomicBool>,
    last_view: Option<Instant>,
    wayland: bool,
    hidden: Cell<bool>,
    // Wayland has no reliable minimized state. Only focus confirms that
    // the compositor has restored this window.
    restoring: Cell<Option<Instant>>,
    // Keep a finished offer until the next user action too. A desktop
    // without a notification service must not get a request every frame.
    offer: Cell<Option<tokio::sync::oneshot::Receiver<String>>>,
    camera_request: Option<CameraRequest>,
    quitting: bool,
}

impl Tray {
    fn init(&mut self, ctx: &egui::Context, frame: &eframe::Frame) {
        if self.ctx.is_some() {
            return;
        }
        self.wayland = frame
            .window_handle()
            .is_ok_and(|h| matches!(h.as_raw(), RawWindowHandle::Wayland(_)));
        self.ctx = Some(ctx.clone());
        self.socket = crate::settings::app_data_dir().and_then(|dir| listen(&dir).ok());
        let Ok(runtime) = crate::capture::linux::portal::runtime() else {
            // No tray can ever be shown.
            self.answered.store(true, Ordering::Release);
            return;
        };
        let (events, actions) = mpsc::channel();
        let (views, changes) = watch::channel(None);
        self.views = Some(views);
        self.events = Some(actions);
        runtime.spawn(serve(
            changes,
            events,
            self.available.clone(),
            self.answered.clone(),
            ctx.clone(),
        ));
    }

    fn available(&self) -> bool {
        self.available.load(Ordering::Acquire)
            && self.views.as_ref().is_some_and(|tx| tx.borrow().is_some())
    }

    /// The desktop has no tray for the icon now, for example GNOME without
    /// an AppIndicator extension, so closing the window quits. Unknown until
    /// the desktop answers, which takes moments.
    pub(in crate::gui) fn missing(&self) -> bool {
        self.answered.load(Ordering::Acquire) && !self.available.load(Ordering::Acquire)
    }

    /// One notification per camera question while the window is away.
    /// Opening it can only bring the window back. Consent stays on the device.
    fn camera_prompt(
        &mut self,
        ctx: &egui::Context,
        question: Option<(&str, &'static str)>,
    ) -> Option<String> {
        let Some((reader, message)) = question else {
            self.camera_request = None;
            return None;
        };
        if self
            .camera_request
            .as_ref()
            .is_none_or(|prior| prior.reader != reader || prior.message != message)
        {
            self.camera_request = Some(CameraRequest {
                reader: reader.to_owned(),
                message,
                click: activation::action(ctx, tr("A program wants the camera"), message),
            });
        }
        // Keep a dismissed or expired request until the question changes.
        self.camera_request.as_mut()?.click.try_recv().ok()
    }

    fn open(&self, ctx: &egui::Context) {
        if self.wayland {
            self.offer.take();
            self.restoring.set(Some(Instant::now()));
            // winit implements the attention request via xdg_activation_v1.
            ctx.send_viewport_cmd(ViewportCommand::RequestUserAttention(
                egui::UserAttentionType::Informational,
            ));
        } else {
            self.hidden.set(false);
            ctx.send_viewport_cmd(ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(ViewportCommand::Focus);
        }
        ctx.request_repaint();
    }

    /// True when the tray went away and a hidden window needs to reopen.
    /// On Wayland, egui can report minimized=false even while the window is
    /// minimized. Keep the fallback available until the window gets focus.
    fn recover(&self, ctx: &egui::Context, activate: impl FnOnce(&str)) -> bool {
        let needs_open = self.hidden.get() && !self.available();
        if !self.wayland {
            return needs_open;
        }
        let offer = self.offer.take();
        if ctx.input(|input| input.viewport().focused == Some(true))
            && (self.restoring.get().is_some() || needs_open || offer.is_some())
        {
            self.restoring.set(None);
            self.hidden.set(false);
        } else if let Some(mut offer) = offer {
            if let Ok(token) = offer.try_recv() {
                activate(&token);
                ctx.send_viewport_cmd(ViewportCommand::RequestUserAttention(
                    egui::UserAttentionType::Informational,
                ));
            }
            self.offer.set(Some(offer));
        } else if let Some(start) = self.restoring.get() {
            let wait = Duration::from_secs(2).saturating_sub(start.elapsed());
            if wait.is_zero() {
                self.restoring.set(None);
                self.offer.set(Some(activation::offer(ctx)));
            } else {
                ctx.request_repaint_after(wait);
            }
        } else {
            return needs_open;
        }
        false
    }

    fn quit(&mut self, ctx: &egui::Context, question: &mut QuitAsk) {
        // A tray Quit while the first-close hint is up must still go
        // through the microphone and pending update checks.
        if matches!(
            question,
            QuitAsk::Open {
                about: About::Tray,
                ..
            }
        ) {
            *question = QuitAsk::No;
        }
        self.quitting = true;
        ctx.send_viewport_cmd(ViewportCommand::Close);
    }

    fn hide(&self, ctx: &egui::Context) {
        self.hidden.set(true);
        self.restoring.set(None);
        self.offer.take();
        // Wayland ignores set_visible. Only the compositor can minimize
        // and restore its toplevels.
        ctx.send_viewport_cmd(if self.wayland {
            ViewportCommand::Minimized(true)
        } else {
            ViewportCommand::Visible(false)
        });
    }

    pub(in crate::gui) fn sign_in_command(&self, command: Option<Command>) -> bool {
        let Some(ctx) = &self.ctx else { return false };
        match sign_in_target(command, self.available(), self.hidden.get()) {
            Some(TrayCommand::Hide) => self.hide(ctx),
            Some(TrayCommand::Open) => self.open(ctx),
            None => return false,
        }
        true
    }

    /// A close now hides the window, rather than quit.
    fn hides(&self) -> bool {
        hides_on_close(!self.quitting, self.available())
    }

    pub(in crate::gui) fn hide_on_close(&self, ctx: &egui::Context) -> bool {
        if !self.hides() {
            return false;
        }
        ctx.send_viewport_cmd(ViewportCommand::CancelClose);
        self.hide(ctx);
        true
    }
}

/// What a close does: quit, hide in the tray, or first say in the window
/// where it goes. That is said once, to someone who never used the icon, and
/// it hides when they answer.
#[derive(Debug, PartialEq, Eq)]
enum OnClose {
    Quit,
    Hide,
    Tell,
}

fn on_close(hides: bool, icon_used: bool) -> OnClose {
    match (hides, icon_used) {
        (false, _) => OnClose::Quit,
        (true, true) => OnClose::Hide,
        (true, false) => OnClose::Tell,
    }
}

impl AnalyzerApp {
    /// Closing hides the window in the tray. The first time, while the icon
    /// was never used, the window first says where it goes
    /// ([`About::Tray`]), and hides once that is answered.
    pub(in crate::gui) fn close_to_tray(&mut self, ctx: &egui::Context) -> bool {
        match on_close(self.tray.hides(), self.tray_icon_used) {
            OnClose::Quit => false,
            OnClose::Hide => self.tray.hide_on_close(ctx),
            OnClose::Tell => {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                self.quit_ask = QuitAsk::Open {
                    about: About::Tray,
                    opening: true,
                    failed: false,
                };
                true
            }
        }
    }

    /// Under "Still running".
    pub(in crate::gui) fn tray_hint_body(&self) -> &'static str {
        if self.control.shared.presence() == crate::control::Presence::Nobody {
            tr("Click the EternalMonitor icon in the system tray to come back.")
        } else {
            tr("Your iPad stays connected. Click the EternalMonitor icon in the system tray to come back.")
        }
    }

    /// The window shows where it goes: never again.
    pub(in crate::gui) fn tray_hint_shown(&mut self) {
        if !self.tray_icon_used {
            self.tray_icon_used = true;
            self.persist_settings();
        }
    }

    /// OK hides the window, unless the tray went away meanwhile: then it stays
    /// open. Quit closes it as Quit in the tray does.
    pub(in crate::gui) fn tray_hint_answered(&mut self, ctx: &egui::Context, keep: bool) {
        self.quit_ask = QuitAsk::No;
        if keep {
            if self.tray.hides() {
                self.tray.hide(ctx);
            }
        } else {
            self.tray.quit(ctx, &mut self.quit_ask);
        }
    }

    pub(in crate::gui) fn tray_controls(
        &mut self,
        ctx: &egui::Context,
        client: &ClientSnapshot,
        frame: &eframe::Frame,
    ) {
        self.tray.init(ctx, frame);
        if let Some(views) = self.tray.views.as_ref().filter(|tx| {
            self.tray
                .last_view
                .is_none_or(|last| last.elapsed() >= Duration::from_millis(200))
                || self.settings_keep_running_in_tray != tx.borrow().is_some()
        }) {
            self.tray.last_view = Some(Instant::now());
            if self.settings_keep_running_in_tray != views.borrow().is_some() {
                // Turned on or off: the desktop is asked again.
                self.tray.answered.store(false, Ordering::Release);
            }
            let next = self.settings_keep_running_in_tray.then(|| View {
                state: self.tray_snapshot(client),
                language: crate::i18n::active(),
                device: crate::i18n::window_device(),
            });
            views.send_if_modified(|value| {
                if *value == next {
                    return false;
                }
                *value = next;
                true
            });
        }
        let mut message = [0u8; 4100];
        let raised = self
            .tray
            .socket
            .as_ref()
            .and_then(|s| s.recv(&mut message).ok())
            .and_then(|len| message[..len].strip_prefix(b"show"));
        let recover = self
            .tray
            .recover(ctx, |token| activation::activate(frame, token));
        if raised.is_some() || recover {
            self.sign_in = None;
            self.tray.open(ctx);
            if let Some(token) = raised.and_then(|bytes| std::str::from_utf8(bytes).ok()) {
                activation::activate(frame, token);
            }
        }
        let away = ctx.input(|i| {
            let view = i.viewport();
            view.focused != Some(true) && (self.tray.hidden.get() || view.minimized == Some(true))
        });
        let camera = self
            .control
            .shared
            .camera
            .get()
            .filter(|_| self.settings_camera && away && !self.tray.quitting)
            .map(crate::camera::Camera::shown);
        let question = camera
            .as_ref()
            .and_then(crate::gui::camera_card::camera_request);
        if let Some(token) = self.tray.camera_prompt(ctx, question) {
            self.tray.open(ctx);
            activation::activate(frame, &token);
        }
        while let Some(action) = self
            .tray
            .events
            .as_ref()
            .and_then(|events| events.try_recv().ok())
        {
            if !self.tray_icon_used {
                self.tray_icon_used = true;
                self.persist_settings();
            }
            self.sign_in = None;
            let blocked = matches!(action.event,
                TrayAction::Mode(mode) if self.linux_blocks(Way::Mode(mode)));
            if blocked || matches!(action.event, TrayAction::Open | TrayAction::Quit) {
                if let Some(token) = action.token {
                    activation::activate(frame, &token);
                }
            }
            match action.event {
                TrayAction::Open => self.tray.open(ctx),
                TrayAction::Quit => {
                    self.tray.open(ctx);
                    self.tray.quit(ctx, &mut self.quit_ask);
                }
                TrayAction::Mode(mode) => {
                    // Settings opens and says what the mode needs.
                    if blocked {
                        self.tray.open(ctx);
                    }
                    self.choose_in_tray(mode);
                }
                TrayAction::Disconnect => self.control.shared.disconnect_ipad(),
                TrayAction::StopCamera => {
                    if let Some(camera) = self.control.shared.camera.get() {
                        camera.stop();
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn closing_without_an_icon_leaves_no_hidden_window() {
        let ctx = egui::Context::default();
        let tray = Tray::default();
        assert!(!tray.hide_on_close(&ctx));
        assert!(!tray.hidden.get());
        assert!(!tray.sign_in_command(Some(Command::Minimise)));
        assert_ne!(icon(false)[0].data, icon(true)[0].data);
    }
    #[test]
    fn closing_quits_is_said_only_once_the_desktop_answered_without_a_tray() {
        let tray = Tray::default();
        // Just turned on: the desktop hasn't answered yet.
        assert!(!tray.missing());
        tray.answered.store(true, Ordering::Release);
        assert!(tray.missing());
        // The icon registered later, for example after an extension was added.
        tray.available.store(true, Ordering::Release);
        assert!(!tray.missing());
        // It went away again.
        tray.available.store(false, Ordering::Release);
        assert!(tray.missing());
    }
    #[test]
    fn tray_quit_dismisses_only_the_first_close_hint() {
        let ctx = egui::Context::default();
        for about in [About::Tray, About::Microphone, About::Update] {
            for opening in [true, false] {
                let mut tray = Tray::default();
                let before = QuitAsk::Open {
                    about,
                    opening,
                    failed: false,
                };
                let mut question = before;
                tray.quit(&ctx, &mut question);
                assert!(tray.quitting);
                assert_eq!(
                    question,
                    if about == About::Tray {
                        QuitAsk::No
                    } else {
                        before
                    }
                );
            }
        }
    }

    fn item(
        now: crate::gui::tray::menu::Now,
        language: crate::i18n::Lang,
        device: crate::i18n::Device,
    ) -> Item {
        Item {
            view: View {
                state: TraySnapshot {
                    now,
                    device: "iPad".into(),
                    mode: Some(crate::gui::ScreenMode::Mirror),
                    camera: None,
                },
                language,
                device,
            },
            events: mpsc::channel().0,
            available: Arc::default(),
            ctx: egui::Context::default(),
        }
    }
    fn labels(item: &Item) -> Vec<String> {
        ksni::Tray::menu(item)
            .into_iter()
            .filter_map(|entry| match entry {
                MenuItem::Standard(entry) => Some(entry.label),
                _ => None,
            })
            .collect()
    }
    #[test]
    fn the_first_close_says_where_the_window_goes_before_it_hides() {
        // No tray, or Quit in it: the close quits.
        assert_eq!(on_close(false, false), OnClose::Quit);
        assert_eq!(on_close(false, true), OnClose::Quit);
        // Never used: the window says it first, whether or not the desktop
        // shows notifications.
        assert_eq!(on_close(true, false), OnClose::Tell);
        // Once seen, or the icon used, it just hides.
        assert_eq!(on_close(true, true), OnClose::Hide);
    }
    /// ksni asks on a worker thread, whose own language is English.
    #[test]
    fn the_menu_and_tooltip_are_in_the_windows_language() {
        use crate::gui::tray::menu::Now;
        use crate::i18n::{about_device, text_in, Device, Lang};
        assert_eq!(crate::i18n::active(), Lang::En);
        for lang in Lang::ALL {
            let item = item(Now::Connected(true), lang, Device::Ipad);
            let shown = labels(&item);
            let chosen = text_in(lang, "{name} (chosen)", &[])
                .replace("{name}", &text_in(lang, "Mirror", &[]));
            for key in [
                "USB cable",
                "Second screen",
                "Graphics tablet",
                "Open",
                "Disconnect",
                "Quit",
            ] {
                let text = text_in(lang, key, &[]);
                assert!(
                    shown.contains(&text),
                    "{}: {text:?} in {shown:?}",
                    lang.code()
                );
            }
            assert!(shown.contains(&chosen), "{}: {shown:?}", lang.code());
            if lang != Lang::En {
                assert!(!shown.contains(&"Quit".to_string()), "{}", lang.code());
            }
            let tip = ksni::Tray::tool_tip(&item).description;
            let usb = text_in(lang, "USB cable", &[]);
            let escaped = gio::glib::markup_escape_text(&usb).to_string();
            assert!(tip.contains(&escaped), "{}: {tip}", lang.code());
            // Waiting for an iPhone, it is about an iPhone.
            let ready = "Open EternalMonitor on your iPad. It connects by itself.";
            let iphone = item_note(lang, Device::Iphone);
            assert_eq!(
                iphone,
                about_device(Device::Iphone, || text_in(lang, ready, &[])),
                "{}",
                lang.code()
            );
            assert_ne!(iphone, text_in(lang, ready, &[]), "{}", lang.code());
        }
        // The worker's own language is left as it was.
        assert_eq!(crate::i18n::active(), Lang::En);
    }
    fn item_note(lang: crate::i18n::Lang, device: crate::i18n::Device) -> String {
        let item = item(crate::gui::tray::menu::Now::Ready, lang, device);
        labels(&item).swap_remove(1)
    }
    #[test]
    fn a_second_screen_that_stopped_is_said_in_the_menu() {
        use crate::gui::tray::menu::Now;
        use crate::i18n::{Device, Lang};
        let item = item(Now::Stopped, Lang::En, Device::Ipad);
        let shown = labels(&item);
        assert!(
            shown.contains(&"Screen sharing stopped".to_string()),
            "{shown:?}"
        );
        assert!(
            !shown.iter().any(|label| label.contains("Mirroring")),
            "{shown:?}"
        );
        assert_eq!(ksni::Tray::status(&item), ksni::Status::NeedsAttention);
    }
    #[test]
    fn every_mode_in_the_menu_can_be_clicked() {
        use crate::gui::tray::menu::Now;
        use crate::i18n::{Device, Lang};
        let item = item(Now::Connected(false), Lang::En, Device::Ipad);
        let clickable: Vec<_> = ksni::Tray::menu(&item)
            .into_iter()
            .filter_map(|entry| match entry {
                MenuItem::Standard(entry) if entry.enabled => Some(entry.label),
                _ => None,
            })
            .collect();
        for mode in [Button::Second, Button::Tablet] {
            assert!(
                clickable.contains(&mode.caption().to_string()),
                "{clickable:?}"
            );
        }
    }
    #[test]
    fn a_second_launch_can_raise_only_that_installation() {
        let dir = std::env::temp_dir().join(format!("em-raise-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        assert!(!raise_linux_window(&dir));
        let server = listen(&dir).unwrap();
        assert!(raise_linux_window(&dir));
        let mut data = [0; 4];
        assert_eq!(server.recv(&mut data).unwrap(), 4);
        assert_eq!(&data, b"show");
        drop(server);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
