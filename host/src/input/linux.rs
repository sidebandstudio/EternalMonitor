//! The input worker owns the keyboard, fingers and pen for a session.
//! A portal target never uses XWayland as a fallback.
mod eis;
use super::{
    injector::{Sink, Touch},
    neutral::{resolve_intents, Button, InputIntent, NormPoint, PenIntent},
    norm_to_output_pixel, CaptureGeometry, EventDeduper, PenPhase,
};
use crate::capture::linux::{portal::Remote, Options};
use ashpd::desktop::remote_desktop::KeyState;
pub(crate) use eis::Eis;
use eternal_wire::v2::control::{FingerPhase, Fingers, InputEvent};
use evdev::{
    uinput::VirtualDevice, AbsInfo, AbsoluteAxisCode as Axis, AttributeSet, EventType,
    InputEvent as Ev, KeyCode, UinputAbsSetup,
};
use std::{
    collections::BTreeSet,
    sync::Weak,
    time::{Duration, Instant},
};
use x11rb::{
    connection::Connection,
    protocol::{
        xproto::{self, ConnectionExt},
        xtest,
    },
    rust_connection::RustConnection,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

pub(crate) fn locked() -> bool {
    lock_state() == Some(true)
}

/// A new USB pairing can skip the code only when the desktop positively
/// reports an unlocked session. A missing service is not such a report.
pub(crate) fn unlocked_for_pairing() -> bool {
    lock_state() == Some(false)
}

/// Avoid calling into the desktop for every queued motion.
fn lock_state() -> Option<bool> {
    static STATE: std::sync::Mutex<Option<(Instant, Option<bool>)>> = std::sync::Mutex::new(None);
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, value)) = *state {
        if at.elapsed() < Duration::from_millis(250) {
            return value;
        }
    }
    let locked = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)
        .ok()
        .and_then(|bus| {
            [
                (
                    "org.freedesktop.ScreenSaver",
                    "/org/freedesktop/ScreenSaver",
                ),
                ("org.gnome.ScreenSaver", "/org/gnome/ScreenSaver"),
            ]
            .into_iter()
            .find_map(|(name, path)| {
                bus.call_sync(
                    Some(name),
                    path,
                    name,
                    "GetActive",
                    None,
                    None,
                    gio::DBusCallFlags::NO_AUTO_START,
                    100,
                    gio::Cancellable::NONE,
                )
                .ok()?
                .get::<(bool,)>()
                .map(|(active,)| active)
            })
        });
    *state = Some((Instant::now(), locked));
    locked
}

pub(crate) enum Target {
    X11(Box<RustConnection>, u32),
    Portal(Weak<Remote>),
    None,
}

#[derive(Clone, Copy, Debug, Ord, PartialOrd, Eq, PartialEq)]
enum Key {
    Code(u16),
    Symbol(u32),
    Mouse(Button),
}

impl Target {
    pub fn open(remote: Option<Weak<Remote>>) -> Result<Self> {
        if let Some(remote) = remote {
            return Ok(Self::Portal(remote));
        }
        let (c, index) = x11rb::connect(None)?;
        xtest::get_version(&c, 2, 2)?.reply()?;
        let root = c.setup().roots[index].root;
        Ok(Self::X11(Box::new(c), root))
    }
    fn send(&self, action: Action) -> Result<()> {
        match self {
            Self::None => Ok(()),
            Self::X11(c, root) => {
                let post = |kind, code, x, y| {
                    xtest::fake_input(c.as_ref(), kind, code, 0, *root, x, y, 0).map(|_| ())
                };
                match action {
                    Action::Motion(x, y) => {
                        post(xproto::MOTION_NOTIFY_EVENT, 0, x as i16, y as i16)?
                    }
                    Action::Key(Key::Mouse(b), down) => {
                        let code = match b {
                            Button::Left => 1,
                            Button::Middle => 2,
                            Button::Right => 3,
                        };
                        post(
                            if down {
                                xproto::BUTTON_PRESS_EVENT
                            } else {
                                xproto::BUTTON_RELEASE_EVENT
                            },
                            code,
                            0,
                            0,
                        )?;
                    }
                    Action::Key(key, down) => {
                        let (code, shift) = match key {
                            Key::Code(v) => (u8::try_from(v + 8)?, false),
                            Key::Symbol(sym) => {
                                let lo = c.setup().min_keycode;
                                let map = c
                                    .get_keyboard_mapping(lo, c.setup().max_keycode - lo + 1)?
                                    .reply()?;
                                map.keysyms
                                    .chunks(map.keysyms_per_keycode as usize)
                                    .enumerate()
                                    .find_map(|(n, row)| {
                                        row.iter()
                                            .take(2)
                                            .position(|&s| s == sym)
                                            .map(|k| (lo + n as u8, k == 1))
                                    })
                                    .ok_or("Symbol missing from X11 keymap")?
                            }
                            _ => unreachable!(),
                        };
                        if shift && down {
                            post(xproto::KEY_PRESS_EVENT, 50, 0, 0)?
                        }
                        post(
                            if down {
                                xproto::KEY_PRESS_EVENT
                            } else {
                                xproto::KEY_RELEASE_EVENT
                            },
                            code,
                            0,
                            0,
                        )?;
                        if shift && !down {
                            post(xproto::KEY_RELEASE_EVENT, 50, 0, 0)?
                        }
                    }
                    Action::Scroll(dx, dy) => {
                        for (amount, button) in [
                            (dx, if dx > 0 { 7 } else { 6 }),
                            (dy, if dy > 0 { 4 } else { 5 }),
                        ] {
                            for _ in 0..amount.unsigned_abs().div_ceil(40).min(12) {
                                post(xproto::BUTTON_PRESS_EVENT, button, 0, 0)?;
                                post(xproto::BUTTON_RELEASE_EVENT, button, 0, 0)?;
                            }
                        }
                    }
                    Action::Touch(..) => (),
                }
                c.flush()?;
                Ok(())
            }
            Self::Portal(weak) => {
                let r = weak.upgrade().ok_or("Desktop share ended")?;
                if let Some(eis) = r.eis.get() {
                    return eis.send(action);
                }
                let handle = r.runtime.clone();
                handle.block_on(async move {
                    let (api, s) = (&r.api, &r.session);
                    let call = async {
                        match action {
                            Action::Key(key, down) => {
                                let state = if down {
                                    KeyState::Pressed
                                } else {
                                    KeyState::Released
                                };
                                match key {
                                    Key::Mouse(button) => {
                                        api.notify_pointer_button(
                                            s,
                                            match button {
                                                Button::Left => 272,
                                                Button::Right => 273,
                                                Button::Middle => 274,
                                            },
                                            state,
                                        )
                                        .await
                                    }
                                    Key::Code(code) => {
                                        api.notify_keyboard_keycode(s, i32::from(code), state).await
                                    }
                                    Key::Symbol(sym) => {
                                        api.notify_keyboard_keysym(s, sym as i32, state).await
                                    }
                                }
                            }
                            Action::Motion(x, y) => {
                                api.notify_pointer_motion_absolute(s, r.node, x.into(), y.into())
                                    .await
                            }
                            Action::Scroll(dx, dy) => {
                                api.notify_pointer_axis(s, dx.into(), -f64::from(dy), true)
                                    .await
                            }
                            Action::Touch(id, None) => api.notify_touch_up(s, id.into()).await,
                            Action::Touch(id, Some((x, y, true))) => {
                                api.notify_touch_down(s, r.node, id.into(), x.into(), y.into())
                                    .await
                            }
                            Action::Touch(id, Some((x, y, false))) => {
                                api.notify_touch_motion(s, r.node, id.into(), x.into(), y.into())
                                    .await
                            }
                        }
                    };
                    tokio::time::timeout(Duration::from_millis(500), call).await??;
                    Ok(())
                })
            }
        }
    }
    pub(crate) fn shortcut(
        &self,
        modifiers: &[u16],
        key: Option<u16>,
        symbol: Option<char>,
    ) -> bool {
        if matches!(self, Self::None) {
            return false;
        }
        let main = if let Some(c) = symbol {
            Key::Symbol(keysym(c))
        } else if let Some(n) = key {
            Key::Code(n)
        } else {
            return false;
        };
        let keys = modifiers.iter().copied().map(Key::Code).chain([main]);
        let mut pressed = Vec::new();
        let ok = keys.into_iter().all(|k| {
            pressed.push(k);
            self.send(Action::Key(k, true)).is_ok()
        });
        for k in pressed.into_iter().rev() {
            let _ = self.send(Action::Key(k, false));
        }
        ok
    }
}

fn keysym(c: char) -> u32 {
    if u32::from(c) <= 255 {
        c.into()
    } else {
        0x01000000 | u32::from(c)
    }
}

enum Action {
    Motion(i32, i32),
    Scroll(i16, i16),
    Key(Key, bool),
    Touch(u8, Option<(i32, i32, bool)>),
}

fn evdev_key(usage: u16) -> Option<u16> {
    // Linux shares the original nonextended PC scan codes. Navigation,
    // modifiers and keypad keys with an E0 prefix have separate codes.
    Some(match usage {
        0x46 => 99,
        0x48 => 119,
        0x49 => 110,
        0x4a => 102,
        0x4b => 104,
        0x4c => 111,
        0x4d => 107,
        0x4e => 109,
        0x4f => 106,
        0x50 => 105,
        0x51 => 108,
        0x52 => 103,
        0x53 => 69,
        0x54 => 98,
        0x58 => 96,
        0x65 => 127,
        0xe3 => 125,
        0xe4 => 97,
        0xe6 => 100,
        0xe7 => 126,
        _ => {
            let (code, extended) = super::hid_to_scancode(usage)?;
            if extended {
                return None;
            }
            code
        }
    })
}

fn make_pen() -> std::io::Result<VirtualDevice> {
    let keys = AttributeSet::from_iter([
        KeyCode::BTN_TOOL_PEN,
        KeyCode::BTN_TOUCH,
        KeyCode::BTN_STYLUS,
    ]);
    let mut build = VirtualDevice::builder()?
        .name("EternalMonitor Pencil")
        .with_keys(&keys)?;
    for (axis, min, max, res) in [
        (Axis::ABS_X, 0, 65535, 256),
        (Axis::ABS_Y, 0, 65535, 341),
        (Axis::ABS_PRESSURE, 0, 1000, 0),
        (Axis::ABS_TILT_X, -90, 90, 1),
        (Axis::ABS_TILT_Y, -90, 90, 1),
    ] {
        build = build.with_absolute_axis(&UinputAbsSetup::new(
            axis,
            AbsInfo::new(0, min, max, 0, 0, res),
        ))?;
    }
    build.build()
}

fn stroke(p: PenIntent) -> [Ev; 7] {
    let key = |k: KeyCode, v| Ev::new(EventType::KEY.0, k.0, v);
    let abs = |a: Axis, v| Ev::new(EventType::ABSOLUTE.0, a.0, v);
    let down = matches!(p.phase, PenPhase::Down | PenPhase::Move);
    let present = matches!(
        p.phase,
        PenPhase::Down | PenPhase::Move | PenPhase::Hover | PenPhase::Up
    );
    [
        key(KeyCode::BTN_TOOL_PEN, present as i32),
        key(KeyCode::BTN_TOUCH, down as i32),
        abs(Axis::ABS_X, p.at.x.into()),
        abs(Axis::ABS_Y, p.at.y.into()),
        abs(
            Axis::ABS_PRESSURE,
            if down { p.pressure_x1000.into() } else { 0 },
        ),
        abs(Axis::ABS_TILT_X, p.tilt_x.into()),
        abs(Axis::ABS_TILT_Y, p.tilt_y.into()),
    ]
}

pub(crate) struct Desktop {
    target: Target,
    tablet: Option<VirtualDevice>,
    session: Option<u32>,
    keys: BTreeSet<Key>,
    fingers: BTreeSet<u8>,
    sequence: Option<u32>,
    dedup: EventDeduper,
    surrogate: Option<u16>,
    pen: Option<PenIntent>,
}

impl Desktop {
    pub(crate) fn new(options: &Options, remote: Option<Weak<Remote>>) -> Result<Self> {
        let target = if options.input {
            Target::open(remote)?
        } else {
            Target::None
        };
        let tablet = if options.pen {
            Some(make_pen().map_err(|e| {
                format!("Cannot open the tablet. Check /dev/uinput permission ({e})")
            })?)
        } else {
            None
        };
        Ok(Self {
            target,
            tablet,
            session: None,
            keys: BTreeSet::new(),
            fingers: BTreeSet::new(),
            sequence: None,
            dedup: EventDeduper::default(),
            surrogate: None,
            pen: None,
        })
    }
    fn switch(&mut self, session: u32) {
        if self.session != Some(session) {
            self.reset();
            self.session = Some(session)
        }
    }
    fn position(&self, point: NormPoint, mut rect: CaptureGeometry) -> (i32, i32) {
        if let Target::Portal(r) = &self.target {
            if let Some((w, h)) = r
                .upgrade()
                .and_then(|r| r.size)
                .filter(|(w, h)| *w > 0 && *h > 0)
            {
                rect.width = w as u32;
                rect.height = h as u32;
            }
        }
        norm_to_output_pixel(point.x, point.y, rect)
    }
    fn post(&self, action: Action) {
        if let Err(e) = self.target.send(action) {
            tracing::debug!(error=%e,"Desktop declined input")
        }
    }
    fn key(&mut self, k: Key, down: bool) {
        let changed = if down {
            self.keys.insert(k)
        } else {
            self.keys.remove(&k)
        };
        if changed {
            self.post(Action::Key(k, down));
        }
    }
    fn pen(&mut self, p: PenIntent) {
        if let Some(device) = &mut self.tablet {
            if let Err(e) = device.emit(&stroke(p)) {
                tracing::warn!(error=%e,"Linux tablet unavailable")
            }
            self.pen = Some(p);
        }
    }
}

impl Sink for Desktop {
    fn relay(&mut self, session: u32, event: &InputEvent, rect: CaptureGeometry, late: bool) {
        if locked() {
            self.reset();
            return;
        }
        self.switch(session);
        if !self.dedup.accept(event) {
            return;
        }
        for intent in resolve_intents(event) {
            match intent {
                InputIntent::Key { usage, down, .. } if !late || !down => {
                    if let Some(code) = evdev_key(usage) {
                        self.key(Key::Code(code), down)
                    }
                }
                InputIntent::Text(unit) if !late => {
                    if (0xd800..=0xdbff).contains(&unit) {
                        self.surrogate = Some(unit);
                        continue;
                    }
                    for ch in char::decode_utf16(self.surrogate.take().into_iter().chain([unit]))
                        .flatten()
                    {
                        let k = Key::Symbol(keysym(ch));
                        self.key(k, true);
                        self.key(k, false)
                    }
                }
                InputIntent::PointerMove { at } if !late => {
                    let (x, y) = self.position(at, rect);
                    self.post(Action::Motion(x, y))
                }
                InputIntent::ButtonDown { button, .. } if !late => {
                    self.key(Key::Mouse(button), true)
                }
                InputIntent::ButtonUp { button, .. } => self.key(Key::Mouse(button), false),
                InputIntent::Scroll { at, dx, dy } if !late => {
                    let (x, y) = self.position(at, rect);
                    self.post(Action::Motion(x, y));
                    self.post(Action::Scroll(dx, dy))
                }
                InputIntent::Pen(p)
                    if !late
                        || matches!(p.phase, PenPhase::Leave | PenPhase::Up | PenPhase::Cancel) =>
                {
                    self.pen(p)
                }
                _ => (),
            }
        }
    }
    fn fingers(&mut self, session: u32, frame: &Fingers, rect: CaptureGeometry, late: bool) {
        if self.touch() != Touch::Ready {
            return;
        }
        if locked() {
            self.reset();
            return;
        }
        self.switch(session);
        if self
            .sequence
            .is_some_and(|prev| frame.number.wrapping_sub(prev) as i32 <= 0)
        {
            return;
        }
        self.sequence = Some(frame.number);
        let mut down = BTreeSet::new();
        for f in &frame.fingers {
            if !late && f.phase == FingerPhase::Down {
                let (x, y) = self.position(
                    NormPoint {
                        x: f.x_norm,
                        y: f.y_norm,
                    },
                    rect,
                );
                down.insert(f.contact);
                self.post(Action::Touch(
                    f.contact,
                    Some((x, y, !self.fingers.contains(&f.contact))),
                ));
            }
        }
        for &id in self.fingers.difference(&down) {
            self.post(Action::Touch(id, None));
        }
        self.fingers = down;
    }
    fn reset(&mut self) {
        for k in std::mem::take(&mut self.keys) {
            self.post(Action::Key(k, false))
        }
        for id in std::mem::take(&mut self.fingers) {
            self.post(Action::Touch(id, None))
        }
        if let Some(p) = self.pen.take() {
            self.pen(PenIntent {
                phase: PenPhase::Leave,
                ..p
            });
            self.pen = None
        }
        self.surrogate = None;
        self.session = None;
        self.sequence = None;
        self.dedup = EventDeduper::default();
    }
    fn touch(&self) -> Touch {
        let Target::Portal(remote) = &self.target else {
            return Touch::Missing;
        };
        if remote
            .upgrade()
            .is_some_and(|r| r.touch && r.eis.get().is_none_or(Eis::supports_touch))
        {
            Touch::Ready
        } else {
            Touch::Missing
        }
    }
    fn pen_available(&self) -> bool {
        self.tablet.is_some()
    }
    fn keep_alive(&mut self, _: Option<CaptureGeometry>) {}
    fn spaced_until(&self) -> Option<Instant> {
        None
    }
    fn tick_needed(&self) -> bool {
        false
    }
}

impl Drop for Desktop {
    fn drop(&mut self) {
        self.reset();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires access to /dev/uinput in an isolated VM"]
    fn tablet_has_a_pen_and_no_screen() {
        assert_eq!(
            std::env::var("ETERNAL_TEST_TABLET").as_deref(),
            Ok("uinput")
        );
        use crate::{capture::linux::Mirror, control::SharedControl};
        let mut shared = SharedControl::new(0, 5_000_000);
        let options = Options::parse(["--tablet".into()].into_iter()).unwrap();
        let _tablet = Mirror::start(&mut shared, options).unwrap();
        assert!(shared.linux_screen.is_none());
        assert!(shared.linux_area.is_some());
        assert!(std::fs::read_to_string("/proc/bus/input/devices")
            .unwrap()
            .contains("EternalMonitor Pencil"));
    }
    #[test]
    fn maps_extended_keys_and_tablet_pressure() {
        assert_eq!(evdev_key(4), Some(30));
        assert_eq!(evdev_key(0x50), Some(105));
        assert_eq!(evdev_key(0xe4), Some(97));
        assert_eq!(evdev_key(0xffff), None);
        let sample = PenIntent {
            at: NormPoint { x: 0, y: 65535 },
            pressure_x1000: 715,
            tilt_x: -30,
            tilt_y: 19,
            phase: PenPhase::Down,
        };
        assert_eq!(
            stroke(sample).map(|v| v.value()),
            [1, 1, 0, 65535, 715, -30, 19]
        );
        assert_eq!(
            stroke(PenIntent {
                phase: PenPhase::Leave,
                ..sample
            })[4]
                .value(),
            0
        );
    }
}
