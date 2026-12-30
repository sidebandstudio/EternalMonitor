//! Only the compositor can restore a minimized Wayland toplevel. Use the
//! token the desktop gave the user's click, while the frame is still borrowed.
use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
use tokio::sync::oneshot;
use wayland_client::{
    backend::{Backend, ObjectId},
    globals::{registry_queue_init, GlobalListContents},
    protocol::{wl_registry, wl_surface::WlSurface},
    Connection, Dispatch, Proxy, QueueHandle,
};
use wayland_protocols::xdg::activation::v1::client::xdg_activation_v1::XdgActivationV1;

struct Registry;
impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Registry {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
wayland_client::delegate_noop!(Registry: XdgActivationV1);

/// Some shells won't raise a minimized window without a recent user action.
/// The notification supplies a fresh activation token when the tray has
/// disappeared or the desktop did not provide one for the tray click.
pub(super) fn offer(ctx: &eframe::egui::Context) -> oneshot::Receiver<String> {
    action(
        ctx,
        crate::build_identity::NAME,
        crate::i18n::tr("Still running"),
    )
}

/// The desktop draws logical text itself. Use only static, translated
/// messages here, never a viewer-provided name or a window title.
pub(super) fn action(
    ctx: &eframe::egui::Context,
    summary: &'static str,
    body: &'static str,
) -> oneshot::Receiver<String> {
    use crate::gui::tray::menu::label;
    let (send, receive) = oneshot::channel();
    if let Ok(runtime) = crate::capture::linux::portal::runtime() {
        let ctx = ctx.clone();
        let open = label(crate::i18n::tr("Open"));
        let (summary, body) = (label(summary), label(body));
        runtime.spawn(async move {
            if let Err(error) = notify(send, ctx, summary, body, open).await {
                tracing::debug!(%error, "Could not offer a window activation");
            }
        });
    }
    receive
}

async fn notify(
    mut send: oneshot::Sender<String>,
    ctx: eframe::egui::Context,
    summary: &str,
    body: &str,
    open: &str,
) -> ashpd::zbus::Result<()> {
    use ashpd::zbus::{zvariant::Value, Connection, Proxy};
    use futures_util::StreamExt;
    use std::{collections::HashMap, time::Duration};

    const SERVICE: &str = "org.freedesktop.Notifications";
    let bus = Connection::session().await?;
    let proxy = Proxy::new(&bus, SERVICE, "/org/freedesktop/Notifications", SERVICE).await?;
    // Subscribe before Notify. The token precedes ActionInvoked on this bus.
    let mut signals = proxy.receive_all_signals().await?;
    if send.is_closed() {
        return Ok(());
    }
    let hints = HashMap::<&str, Value<'_>>::new();
    let response = proxy
        .call_method(
            "Notify",
            &(
                crate::build_identity::NAME,
                0u32,
                "",
                summary,
                body,
                vec!["default", open],
                hints,
                30_000i32,
            ),
        )
        .await?;
    // IDs are local to the daemon that returned them. A replacement can
    // reuse this ID for a completely unrelated notification.
    let id: u32 = response.body().deserialize()?;
    let reply = response.header();
    let Some(daemon) = reply.sender() else {
        return Ok(());
    };
    let owner = Proxy::new(
        &bus,
        daemon.as_str(),
        "/org/freedesktop/Notifications",
        SERVICE,
    )
    .await?;
    let mut token = None;
    let timeout = tokio::time::sleep(Duration::from_secs(30));
    tokio::pin!(timeout);
    loop {
        let message = tokio::select! {
            _ = send.closed() => break,
            _ = &mut timeout => break,
            Some(message) = signals.next() => message,
        };
        let header = message.header();
        if header.sender() != Some(daemon) {
            continue;
        }
        let member = header.member().map(|s| s.as_str());
        if member == Some("NotificationClosed") {
            if let Ok((closed, _)) = message.body().deserialize::<(u32, u32)>() {
                if closed == id {
                    return Ok(());
                }
            }
            continue;
        }
        let Ok((which, value)) = message.body().deserialize::<(u32, String)>() else {
            continue;
        };
        if which != id {
            continue;
        }
        match member {
            Some("ActivationToken") => token = Some(value),
            Some("ActionInvoked") if value == "default" => {
                if send.send(token.unwrap_or_default()).is_ok() {
                    ctx.request_repaint();
                }
                break;
            }
            _ => {}
        }
    }
    let _ = owner.call_noreply("CloseNotification", &(id,)).await;
    Ok(())
}

pub(super) fn activate(frame: &eframe::Frame, token: &str) {
    if token.is_empty() || token.contains('\0') {
        return;
    }
    let (Ok(display), Ok(window)) = (frame.display_handle(), frame.window_handle()) else {
        return;
    };
    let (RawDisplayHandle::Wayland(display), RawWindowHandle::Wayland(window)) =
        (display.as_raw(), window.as_raw())
    else {
        return;
    };
    // SAFETY: both handles belong to this live frame. The borrowed backend
    // and proxy stay on this thread, outlive no handle and never destroy
    // winit's surface or disconnect its display.
    let (backend, id) = unsafe {
        (
            Backend::from_foreign_display(display.display.as_ptr().cast()),
            ObjectId::from_ptr(WlSurface::interface(), window.surface.as_ptr().cast()),
        )
    };
    let connection = Connection::from_backend(backend);
    let Ok(surface) = id.and_then(|id| WlSurface::from_id(&connection, id)) else {
        return;
    };
    let Ok((globals, queue)) = registry_queue_init::<Registry>(&connection) else {
        return;
    };
    if let Ok(activation) = globals.bind::<XdgActivationV1, _, _>(&queue.handle(), 1..=1, ()) {
        activation.activate(token.to_string(), &surface);
        activation.destroy();
        let _ = connection.flush();
    }
}
