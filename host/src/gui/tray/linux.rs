//! StatusNotifierItem and a per-settings-folder activation socket. The window
//! remains usable if the shell has no tray or the tray disappears mid-session.

use super::{
    hides_on_close,
    menu::{Button, Dot, TrayAction, TraySnapshot},
    sign_in_target, Command, TrayCommand,
};
use crate::gui::{AnalyzerApp, ClientSnapshot, ScreenMode};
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
    tablet: bool,
    language: crate::i18n::Lang,
}

struct Item {
    view: View,
    events: mpsc::Sender<Action>,
    available: Arc<AtomicBool>,
    ctx: egui::Context,
}

impl Item {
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
        let Ok(mut image) =
            eframe::icon_data::from_png_bytes(include_bytes!("../../../assets/icon_256.png"))
        else {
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
        "EternalMonitor".into()
    }
    fn title(&self) -> String {
        "EternalMonitor".into()
    }
    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        icon(self.view.state.camera.is_some())
    }
    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: self.title(),
            description: gio::glib::markup_escape_text(&self.view.state.window_name()).to_string(),
            ..Default::default()
        }
    }
    fn activate(&mut self, _: i32, _: i32) {
        self.request(TrayAction::Open)
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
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
                StandardItem {
                    label: state.button_name(button),
                    enabled: button != Button::Tablet || self.view.tablet,
                    activate: Box::new(move |item: &mut Item| item.request(action)),
                    ..Default::default()
                }
                .into(),
            );
        }
        items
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

async fn serve(
    mut views: watch::Receiver<Option<View>>,
    events: mpsc::Sender<Action>,
    available: Arc<AtomicBool>,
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
        let Ok(handle) = item.spawn().await else {
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(5)) => {},
                change = views.changed() => if change.is_err() {return},
            }
            continue;
        };
        available.store(true, Ordering::Release);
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

#[derive(Default)]
pub(in crate::gui) struct Tray {
    ctx: Option<egui::Context>,
    socket: Option<UnixDatagram>,
    events: Option<mpsc::Receiver<Action>>,
    views: Option<watch::Sender<Option<View>>>,
    available: Arc<AtomicBool>,
    last_view: Option<Instant>,
    wayland: bool,
    hidden: Cell<bool>,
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
            return;
        };
        let (events, actions) = mpsc::channel();
        let (views, changes) = watch::channel(None);
        self.views = Some(views);
        self.events = Some(actions);
        runtime.spawn(serve(changes, events, self.available.clone(), ctx.clone()));
    }

    fn available(&self) -> bool {
        self.available.load(Ordering::Acquire)
            && self.views.as_ref().is_some_and(|tx| tx.borrow().is_some())
    }

    fn open(&self, ctx: &egui::Context) {
        self.hidden.set(false);
        if self.wayland {
            // winit implements the attention request via xdg_activation_v1.
            ctx.send_viewport_cmd(ViewportCommand::RequestUserAttention(
                egui::UserAttentionType::Informational,
            ));
        } else {
            ctx.send_viewport_cmd(ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(ViewportCommand::Focus);
        }
        ctx.request_repaint();
    }

    fn hide(&self, ctx: &egui::Context) {
        self.hidden.set(true);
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

    pub(in crate::gui) fn hide_on_close(&self, ctx: &egui::Context) -> bool {
        if !hides_on_close(!self.quitting, self.available()) {
            return false;
        }
        ctx.send_viewport_cmd(ViewportCommand::CancelClose);
        self.hide(ctx);
        true
    }
}

impl AnalyzerApp {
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
            let next = self.settings_keep_running_in_tray.then(|| View {
                state: self.tray_snapshot(client),
                tablet: self
                    .control
                    .shared
                    .linux
                    .as_ref()
                    .is_some_and(|host| host.input.tablet_allowed()),
                language: crate::i18n::active(),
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
        if raised.is_some() || self.tray.hidden.get() && !self.tray.available() {
            self.sign_in = None;
            self.tray.open(ctx);
            if let Some(token) = raised.and_then(|bytes| std::str::from_utf8(bytes).ok()) {
                activation::activate(frame, token);
            }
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
            if matches!(action.event, TrayAction::Open | TrayAction::Quit) {
                if let Some(token) = action.token {
                    activation::activate(frame, &token);
                }
            }
            match action.event {
                TrayAction::Open => self.tray.open(ctx),
                TrayAction::Quit => {
                    self.tray.quitting = true;
                    self.tray.open(ctx);
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                }
                TrayAction::Mode(mode) => {
                    if mode != ScreenMode::Tablet
                        || self
                            .control
                            .shared
                            .linux
                            .as_ref()
                            .is_some_and(|h| h.input.tablet_allowed())
                    {
                        self.choose_in_tray(mode);
                    }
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
