//! GNOME virtual streams have a mapping ID but no logical size. The portal
//! rejects absolute D-Bus input on those streams. Use its EIS connection
//! for the entire session and match the region by ID, never by screen order.
use super::{Action, Button, Key, Remote, Result};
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
    pixels: (u32, u32),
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
    region: Option<usize>,
    symbols: HashMap<u32, (u32, bool)>,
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

fn coordinate(value: i32, pixels: u32, origin: u32, logical: u32) -> f32 {
    let end = pixels.saturating_sub(1).max(1);
    origin as f32
        + value.clamp(0, end as i32) as f32 * logical.saturating_sub(1) as f32 / end as f32
}

fn listen(
    context: ei::Context,
    mapping: &str,
    touch: bool,
    live: &Mutex<Vec<Active>>,
    tx: tokio::sync::oneshot::Sender<Connection>,
) -> Result<()> {
    let (conn, stream) =
        context.handshake_blocking("EternalMonitor", ei::handshake::ContextType::Sender)?;
    let mut caps = Cap::PointerAbsolute | Cap::Button | Cap::Scroll | Cap::Keyboard;
    if touch {
        caps |= Cap::Touch;
    }
    let mut ready = Some(tx);
    let mut sequence = 0u32;
    for event in stream {
        match event? {
            EiEvent::SeatAdded(e) => e.seat.bind_capabilities(caps),
            EiEvent::DeviceResumed(e) => {
                let device = e.device;
                let region = device.regions().iter().position(|r| {
                    r.mapping_id.as_deref() == Some(mapping) && r.width > 0 && r.height > 0
                });
                if region.is_none() && !device.regions().is_empty() {
                    continue;
                }
                sequence = sequence.wrapping_add(1);
                device.device().start_emulating(conn.serial(), sequence);
                let symbols = symbols(&device).unwrap_or_default();
                live.lock().push(Active {
                    device,
                    region,
                    symbols,
                });
            }
            EiEvent::DevicePaused(e) => live.lock().retain(|d| d.device != e.device),
            EiEvent::DeviceRemoved(e) => live.lock().retain(|d| d.device != e.device),
            EiEvent::Disconnected(_) => break,
            _ => {}
        }
        conn.flush()?;
        if ready.is_some() {
            let active = live.lock();
            if active
                .iter()
                .any(|a| a.region.is_some() && a.device.has_capability(Cap::PointerAbsolute))
                && active
                    .iter()
                    .any(|a| a.device.has_capability(Cap::Keyboard))
                && active.iter().any(|a| a.device.has_capability(Cap::Button))
            {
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
        mapping: &str,
        pixels: (u32, u32),
    ) -> Result<Self> {
        let socket = remote.api.connect_to_eis(&remote.session).await?;
        let socket = UnixStream::from(socket);
        let stop = Stop(socket.try_clone()?);
        let context = ei::Context::new(socket)?;
        let mapping = mapping.to_owned();
        let touch = remote.touch;
        let devices = Arc::new(Mutex::new(Vec::<Active>::new()));
        let live = devices.clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        std::thread::Builder::new()
            .name("EIS input".into())
            .spawn(move || {
                if let Err(e) = listen(context, &mapping, touch, &live, tx) {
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
            pixels,
            _stop: stop,
        })
    }

    pub(super) fn supports_touch(&self) -> bool {
        self.devices
            .lock()
            .iter()
            .any(|a| a.region.is_some() && a.device.has_capability(Cap::Touch))
    }

    pub(super) fn send(&self, action: Action) -> Result<()> {
        let active = self.devices.lock();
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
                    && (!matches!(cap, Cap::PointerAbsolute | Cap::Touch) || a.region.is_some())
            })
            .ok_or("Desktop input is paused")?;
        let d = &target.device;
        let point = |x, y| -> Result<_> {
            let region: &Region = &d.regions()[target.region.ok_or("Missing virtual display")?];
            Ok((
                coordinate(x, self.pixels.0, region.x, region.width),
                coordinate(y, self.pixels.1, region.y, region.height),
            ))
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
                if down && shift {
                    k.key(42, Press);
                }
                k.key(code, if down { Press } else { Released });
                if !down && shift {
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
        let _ = self.connection.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scaled_region_stays_inside_the_selected_monitor() {
        assert_eq!(coordinate(-1, 1920, 1024, 960), 1024.);
        assert_eq!(coordinate(1919, 1920, 1024, 960), 1983.);
        assert_eq!(coordinate(1920, 1920, 1024, 960), 1983.);
        assert_eq!(coordinate(539, 540, 0, 540), 539.);
    }
}
