//! GNOME virtual streams have a mapping ID but no logical size. The portal
//! rejects absolute D-Bus input on those streams. Use its EIS connection
//! for the entire session and match the region by ID, never by screen order.
use super::{Action, Button, Key, Remote, Result};
use crate::input::CaptureGeometry;
use parking_lot::Mutex;
use reis::{
    ei,
    event::{Connection, Device, DeviceCapability as Cap, EiEvent, Region},
};
use std::os::unix::net::UnixStream;
use std::{collections::HashMap, fs::File, os::unix::fs::FileExt, sync::Arc};
use xkbcommon::xkb;

pub(crate) struct Eis {
    connection: Connection,
    devices: Arc<Mutex<Vec<Active>>>,
    viewport: Mutex<Viewport>,
    legacy_edges: bool,
    _stop: Stop,
}

// Unblock the event reader on shutdown, including a cancelled handshake.
struct Stop(UnixStream);
impl Drop for Stop {
    fn drop(&mut self) {
        let _ = self.0.shutdown(std::net::Shutdown::Both);
    }
}

struct Active {
    device: Device,
    symbols: HashMap<u32, (u32, bool)>,
}

fn has_touch(active: &[Active], viewport: &Viewport) -> bool {
    active
        .iter()
        .any(|a| a.device.has_capability(Cap::Touch) && viewport.region(&a.device).is_some())
}

fn symbols(device: &Device) -> Option<HashMap<u32, (u32, bool)>> {
    let map = device.keymap()?;
    if map.size > 4 * 1024 * 1024 {
        return None;
    }
    let mut data = vec![0; map.size as usize];
    File::from(map.fd.try_clone().ok()?)
        .read_exact_at(&mut data, 0)
        .ok()?;
    if data.last() == Some(&0) {
        data.pop();
    }
    let keys = xkb::Keymap::new_from_string(
        &xkb::Context::new(xkb::CONTEXT_NO_FLAGS),
        String::from_utf8(data).ok()?,
        xkb::KEYMAP_FORMAT_TEXT_V1,
        xkb::KEYMAP_COMPILE_NO_FLAGS,
    )?;
    let mut symbols = HashMap::new();
    keys.key_for_each(|map, key| {
        let Some(code) = key.raw().checked_sub(8) else {
            return;
        };
        for level in 0..map.num_levels_for_key(key, 0).min(2) {
            for symbol in map.key_get_syms_by_level(key, 0, level) {
                symbols.entry(symbol.raw()).or_insert((code, level == 1));
            }
        }
    });
    Some(symbols)
}

struct Viewport {
    mapping: Option<String>,
    area: Option<CaptureGeometry>,
    pixels: (u32, u32),
}

impl Viewport {
    fn region<'a>(&self, device: &'a Device) -> Option<&'a Region> {
        device.regions().iter().find(|r| {
            r.width > 0
                && r.height > 0
                && match (self.mapping.as_deref(), r.mapping_id.as_deref()) {
                    (Some(wanted), Some(actual)) => wanted == actual,
                    _ => self.area.is_some_and(|a| {
                        r.x as i32 == a.left
                            && r.y as i32 == a.top
                            && r.width == a.width
                            && r.height == a.height
                    }),
                }
        })
    }
}

/// KWin's edge barrier can stop even an absolute motion on the old screen
/// if its path would cross a gap. Approach from inside a shared edge, in
/// logical desktop coordinates. Only the following real motion aims at the tip.
fn entry(screen: &Region, regions: &[Region], (x, y): (f32, f32)) -> (f32, f32) {
    fn interior(value: f32, start: u32, end: u32) -> Option<f32> {
        let last = end.checked_sub(1)?;
        let margin = (last.checked_sub(start)? / 2).min(128);
        Some(value.clamp((start + margin) as f32, (last - margin) as f32))
    }

    let (left, top) = (screen.x, screen.y);
    let right = left.saturating_add(screen.width);
    let bottom = top.saturating_add(screen.height);
    let inside = (
        interior(x, left, right).unwrap_or(x),
        interior(y, top, bottom).unwrap_or(y),
    );
    let distance = |(a, b): (f32, f32)| (a - x).abs() + (b - y).abs();
    regions
        .iter()
        .filter_map(|other| {
            let r = other.x.saturating_add(other.width);
            let b = other.y.saturating_add(other.height);
            if r == left || other.x == right {
                Some((inside.0, interior(y, top.max(other.y), bottom.min(b))?))
            } else if b == top || other.y == bottom {
                Some((interior(x, left.max(other.x), right.min(r))?, inside.1))
            } else {
                None
            }
        })
        .min_by(|a, b| distance(*a).total_cmp(&distance(*b)))
        .unwrap_or(inside)
}

fn coordinate(value: i32, pixels: u32, origin: u32, logical: u32) -> f32 {
    let end = pixels.saturating_sub(1).max(1);
    origin as f32
        + value.clamp(0, end as i32) as f32 * logical.saturating_sub(1) as f32 / end as f32
}

#[derive(Clone, Copy)]
enum Devices {
    Screen { keyboard: bool, touch: bool },
    Shortcuts,
}

fn listen(
    context: ei::Context,
    viewport: &Viewport,
    devices: Devices,
    live: &Mutex<Vec<Active>>,
    tx: tokio::sync::oneshot::Sender<Connection>,
) -> Result<()> {
    let (conn, stream) =
        context.handshake_blocking("EternalMonitor", ei::handshake::ContextType::Sender)?;
    let caps = match devices {
        Devices::Shortcuts => Cap::Keyboard.into(),
        Devices::Screen { keyboard, touch } => {
            let mut caps = Cap::PointerAbsolute | Cap::Button;
            if keyboard {
                caps |= Cap::Scroll | Cap::Keyboard | Cap::Pointer;
            }
            if touch {
                caps |= Cap::Touch;
            }
            caps
        }
    };
    let mut ready = Some(tx);
    let mut sequence = 0u32;
    for event in stream {
        match event? {
            EiEvent::SeatAdded(e) => e.seat.bind_capabilities(caps),
            EiEvent::DeviceResumed(e) => {
                let device = e.device;
                // A display move can publish replacement devices before the
                // host has received the new layout. Keep them, then choose
                // only the region of the granted stream when sending input.
                sequence = sequence.wrapping_add(1);
                device.device().start_emulating(conn.serial(), sequence);
                let symbols = symbols(&device).unwrap_or_default();
                live.lock().push(Active { device, symbols });
            }
            EiEvent::DevicePaused(e) => live.lock().retain(|d| d.device != e.device),
            EiEvent::DeviceRemoved(e) => live.lock().retain(|d| d.device != e.device),
            EiEvent::Disconnected(_) => break,
            _ => {}
        }
        conn.flush()?;
        if ready.is_some() {
            let active = live.lock();
            let has = |cap| active.iter().any(|a| a.device.has_capability(cap));
            let complete = match devices {
                Devices::Shortcuts => has(Cap::Keyboard),
                Devices::Screen { keyboard, .. } => {
                    active.iter().any(|a| {
                        viewport.region(&a.device).is_some()
                            && a.device.has_capability(Cap::PointerAbsolute)
                    }) && (!keyboard || (has(Cap::Keyboard) && has(Cap::Button)))
                }
            };
            if complete {
                if let Some(tx) = ready.take() {
                    let _ = tx.send(conn.clone());
                }
            }
        }
    }

    Ok(())
}

impl Eis {
    pub(crate) async fn connect(
        remote: &Remote,
        mapping: Option<&str>,
        area: Option<CaptureGeometry>,
        pixels: (u32, u32),
    ) -> Result<Self> {
        Self::open(
            remote,
            mapping,
            area,
            pixels,
            Devices::Screen {
                keyboard: remote.keyboard,
                touch: remote.touch,
            },
        )
        .await
    }

    pub(crate) async fn keyboard(remote: &Remote) -> Result<Self> {
        Self::open(remote, None, None, (0, 0), Devices::Shortcuts).await
    }

    async fn open(
        remote: &Remote,
        mapping: Option<&str>,
        area: Option<CaptureGeometry>,
        pixels: (u32, u32),
        requested: Devices,
    ) -> Result<Self> {
        let socket = remote.api.connect_to_eis(&remote.session).await?;
        let socket = UnixStream::from(socket);
        let stop = Stop(socket.try_clone()?);
        let context = ei::Context::new(socket)?;
        let initial = Viewport {
            mapping: mapping.map(str::to_owned),
            area,
            pixels,
        };
        let devices = Arc::new(Mutex::new(Vec::<Active>::new()));
        let live = devices.clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        std::thread::Builder::new()
            .name("EIS input".into())
            .spawn(move || {
                if let Err(e) = listen(context, &initial, requested, &live, tx) {
                    tracing::debug!(error = %e,"The desktop ended input");
                }
                live.lock().clear();
            })?;
        let connection = rx
            .await
            .map_err(|_| "The desktop closed the EIS connection")?;
        Ok(Self {
            connection,
            devices,
            legacy_edges: remote.separate,
            viewport: Mutex::new(Viewport {
                mapping: mapping.map(str::to_owned),
                area,
                pixels,
            }),
            _stop: stop,
        })
    }

    pub(crate) fn retarget(&self, pixels: (u32, u32), area: Option<CaptureGeometry>) {
        let mut viewport = self.viewport.lock();
        viewport.area = area;
        viewport.pixels = pixels;
    }

    /// Exercise the gap between a region disappearing and its replacement
    /// resuming without relying on the compositor's event timing.
    #[cfg(test)]
    pub(crate) fn without_region(&self, check: impl FnOnce()) {
        let (mapping, area) = {
            let mut view = self.viewport.lock();
            (view.mapping.take(), view.area.take())
        };
        check();
        let mut view = self.viewport.lock();
        view.mapping = mapping;
        view.area = area;
    }

    pub(super) fn supports_touch(&self) -> bool {
        let active = self.devices.lock();
        has_touch(&active, &self.viewport.lock())
    }

    pub(super) fn try_supports_touch(&self) -> Option<bool> {
        let active = self.devices.try_lock()?;
        let viewport = self.viewport.try_lock()?;
        Some(has_touch(&active, &viewport))
    }

    pub(crate) fn relative(&self, dx: i32, dy: i32) -> Result<()> {
        let active = self.devices.lock();
        let pointer = active
            .iter()
            .find(|a| a.device.has_capability(Cap::Pointer))
            .ok_or("No relative pointer on this desktop")?;
        pointer
            .device
            .interface::<ei::Pointer>()
            .ok_or("Missing pointer")?
            .motion_relative(dx as f32, dy as f32);
        pointer
            .device
            .device()
            .frame(self.connection.serial(), crate::clock::host_now_us());
        self.connection.flush()?;
        Ok(())
    }

    /// Old Plasma applies its physical edge barrier even to the first
    /// absolute event from a different monitor, shifting a click or leaving
    /// it on the other display. Enter the interior before sending the real
    /// coordinate. A held pen or mouse must never get this extra motion.
    pub(super) fn enter(&self, x: i32, y: i32) -> Result<()> {
        if self.legacy_edges {
            self.dispatch(Action::Motion(x, y), false, true)?;
        }
        Ok(())
    }

    pub(super) fn send(&self, action: Action, shift_held: bool) -> Result<()> {
        self.dispatch(action, shift_held, false)
    }

    fn dispatch(&self, action: Action, shift_held: bool, entering: bool) -> Result<()> {
        let active = self.devices.lock();
        let viewport = self.viewport.lock();
        let cap = match action {
            Action::Motion(..) => Cap::PointerAbsolute,
            Action::Key(Key::Mouse(_), _) => Cap::Button,
            Action::Key(..) => Cap::Keyboard,
            Action::Scroll(..) => Cap::Scroll,
            Action::Touch(..) => Cap::Touch,
        };
        let target = active
            .iter()
            .find(|a| {
                a.device.has_capability(cap)
                    && (!matches!(cap, Cap::PointerAbsolute | Cap::Touch)
                        || viewport.region(&a.device).is_some())
            })
            .ok_or("Desktop input is paused")?;
        let d = &target.device;
        let point = |x, y| -> Result<_> {
            let region = viewport.region(d).ok_or("Missing virtual display")?;
            let point = (
                coordinate(x, viewport.pixels.0, region.x, region.width),
                coordinate(y, viewport.pixels.1, region.y, region.height),
            );
            Ok(if entering {
                entry(region, d.regions(), point)
            } else {
                point
            })
        };
        match action {
            Action::Motion(x, y) => {
                let (x, y) = point(x, y)?;
                d.interface::<ei::PointerAbsolute>()
                    .ok_or("No pointer")?
                    .motion_absolute(x, y);
            }
            Action::Scroll(x, y) => {
                let scroll = d.interface::<ei::Scroll>().ok_or("No scroll")?;
                scroll.scroll(x.into(), -f32::from(y));
                scroll.scroll_stop((x != 0).into(), (y != 0).into(), 0);
            }
            Action::Key(Key::Mouse(button), down) => {
                use ei::button::ButtonState::*;
                let code = match button {
                    Button::Left => 272,
                    Button::Right => 273,
                    Button::Middle => 274,
                };
                d.interface::<ei::Button>()
                    .ok_or("No button")?
                    .button(code, if down { Press } else { Released });
            }
            Action::Key(key, down) => {
                use ei::keyboard::KeyState::*;
                let k = d.interface::<ei::Keyboard>().ok_or("No keyboard")?;
                let (code, shift) = match key {
                    Key::Code(c) => (c.into(), false),
                    Key::Symbol(sym) => *target
                        .symbols
                        .get(&sym)
                        .ok_or("Key missing from the desktop layout")?,
                    Key::Mouse(_) => unreachable!(),
                };
                if down && shift && !shift_held {
                    k.key(42, Press);
                }
                k.key(code, if down { Press } else { Released });
                if !down && shift && !shift_held {
                    k.key(42, Released);
                }
            }
            Action::Touch(id, touch) => {
                let t = d.interface::<ei::Touchscreen>().ok_or("No touchscreen")?;
                if let Some((x, y, down)) = touch {
                    let (x, y) = point(x, y)?;
                    if down {
                        t.down(id.into(), x, y);
                    } else {
                        t.motion(id.into(), x, y);
                    }
                } else {
                    t.up(id.into());
                }
            }
        }
        d.device()
            .frame(self.connection.serial(), crate::clock::host_now_us());
        self.connection.flush()?;
        Ok(())
    }
}

impl Drop for Eis {
    fn drop(&mut self) {
        for a in self.devices.lock().drain(..) {
            a.device.device().stop_emulating(self.connection.serial());
        }
        self.connection.connection().disconnect();
        let _ = self.connection.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(x: u32, y: u32, width: u32, height: u32) -> Region {
        Region {
            x,
            y,
            width,
            height,
            scale: 1.,
            mapping_id: None,
        }
    }

    #[test]
    fn first_motion_can_enter_even_at_the_corner_of_a_plasma_screen() {
        let ipad = screen(1024, 0, 1920, 1080);
        let primary = screen(0, 0, 1024, 768);
        let tip = (1024., 1079.);
        assert_eq!(entry(&ipad, &[], tip), (1152., 951.));
        assert_eq!(entry(&ipad, &[primary], tip), (1152., 639.));
        assert_eq!(entry(&ipad, &[], (1439., 500.)), (1439., 500.));
        assert_eq!(entry(&screen(0, 0, 120, 1), &[], (0., 0.)), (59., 0.));
    }

    #[test]
    fn entry_uses_the_nearest_shared_edge_and_ignores_gaps_and_diagonal_screens() {
        let ipad = screen(0, 0, 1920, 1080);
        let bottom_neighbours = [screen(0, 1080, 500, 800), screen(800, 1080, 640, 800)];
        let tip = (1919., 1079.);
        assert_eq!(entry(&ipad, &bottom_neighbours, tip), (1311., 951.));
        let neighbours = [screen(1920, 1080, 640, 480), screen(0, 1081, 500, 600)];
        assert_eq!(entry(&ipad, &neighbours, tip), (1791., 951.));
        let right = screen(1920, 510, 800, 600);
        assert_eq!(entry(&ipad, &[right], (0., 0.)), (128., 638.));
        let below = screen(250, 600, 1800, 900);
        assert_eq!(
            entry(&below, &[screen(0, 0, 900, 600)], (2049., 600.)),
            (771., 728.)
        );
    }

    #[test]
    fn scaled_region_stays_inside_the_selected_monitor() {
        assert_eq!(coordinate(-1, 1920, 1024, 960), 1024.);
        assert_eq!(coordinate(1919, 1920, 1024, 960), 1983.);
        assert_eq!(coordinate(1920, 1920, 1024, 960), 1983.);
        assert_eq!(coordinate(539, 540, 0, 540), 539.);
    }
}
