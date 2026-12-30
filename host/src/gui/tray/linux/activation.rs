//! Only the compositor can restore a minimized Wayland toplevel. Use the
//! token the desktop gave the user's click, while the frame is still borrowed.
use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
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
