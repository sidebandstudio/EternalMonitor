//! The input worker owns the keyboard, fingers and pen for a session.
//! A portal target never uses XWayland as a fallback.
mod eis;
mod touch;
use super::touch::TouchDevice;
use super::{
    injector::{Sink, Touch},
    neutral::{resolve_intents, Button, InputIntent, NormPoint, PenIntent},
    norm_to_output_pixel,
    pen_mark::{Look, Pen, PenMark, Ring},
    CaptureGeometry, InputOrder, PenPhase, PenSample,
};
use crate::capture::linux::{portal::Remote, DesktopAccess, Options};
use ashpd::desktop::remote_desktop::KeyState;
pub(crate) use eis::Eis;
use eternal_wire::v2::control::{Fingers, InputEvent};
use evdev::{
    uinput::VirtualDevice, AbsInfo, AbsoluteAxisCode as Axis, AttributeSet, EventType,
    InputEvent as Ev, KeyCode, UinputAbsSetup,
};
use std::{
    collections::BTreeSet,
    sync::{Arc, Weak},
    time::{Duration, Instant},
};
use touch::Contacts;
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
    TabletPointer(Box<parking_lot::Mutex<VirtualDevice>>),
    None,
}

impl Drop for Target {
    fn drop(&mut self) {
        // A flush only hands the events to the socket. If this is the last
        // request before close, Xorg can tear down the XTest client before
        // processing a release. Include short-lived Deck shortcut targets.
        if let Self::X11(connection, _) = self {
            if let Err(error) = x11rb::wrapper::ConnectionExt::sync(connection.as_ref()) {
                tracing::debug!(%error, "X11 closed before confirming input release");
            }
        }
    }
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
        if crate::capture::linux::wayland() {
            return Err("No Wayland remote desktop grant".into());
        }
        let (c, index) = x11rb::connect(None)?;
        xtest::get_version(&c, 2, 2)?.reply()?;
        let root = c.setup().roots[index].root;
        Ok(Self::X11(Box::new(c), root))
    }
    fn send(&self, action: Action) -> Result<()> {
        self.dispatch(action, false, false)
    }

    fn dispatch(&self, action: Action, shift_held: bool, confirm: bool) -> Result<()> {
        match self {
            Self::None => Err("The desktop is no longer shared".into()),
            Self::TabletPointer(mouse) => {
                match action {
                    Action::Motion(x, y) => mouse.lock().emit(&[
                        Ev::new(EventType::ABSOLUTE.0, Axis::ABS_X.0, x),
                        Ev::new(EventType::ABSOLUTE.0, Axis::ABS_Y.0, y),
                    ])?,
                    Action::Key(Key::Mouse(button), down) => {
                        let code = match button {
                            Button::Left => KeyCode::BTN_LEFT,
                            Button::Middle => KeyCode::BTN_MIDDLE,
                            Button::Right => KeyCode::BTN_RIGHT,
                        };
                        mouse
                            .lock()
                            .emit(&[Ev::new(EventType::KEY.0, code.0, i32::from(down))])?
                    }
                    _ => return Err("The tablet pointer only takes motion and buttons".into()),
                }
                Ok(())
            }
            Self::X11(c, root) => {
                let post = |kind, code, x, y| -> Result<()> {
                    let request = xtest::fake_input(c.as_ref(), kind, code, 0, *root, x, y, 0)?;
                    // Only the menu waits for X to accept the event. Ordinary
                    // motion and drawing must not wait a round trip per sample.
                    if confirm {
                        request.check()?;
                    }
                    Ok(())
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
                        if shift && !shift_held && down {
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
                        if shift && !shift_held && !down {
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
                    return eis.send(action, shift_held);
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
        self.shortcut_keeping(modifiers, key, symbol, &BTreeSet::new())
    }

    fn shortcut_keeping(
        &self,
        modifiers: &[u16],
        key: Option<u16>,
        symbol: Option<char>,
        held: &BTreeSet<Key>,
    ) -> bool {
        if matches!(self, Self::None | Self::TabletPointer(_)) {
            return false;
        }
        let main = if let Some(c) = symbol {
            Key::Symbol(keysym(c))
        } else if let Some(n) = key {
            Key::Code(n)
        } else {
            return false;
        };
        let mut held = held.clone();
        if let Self::X11(c, root) = self {
            // XTest shares the desktop keyboard's modifiers, including
            // those held outside the iPad input stream.
            let Some(reply) = c.query_pointer(*root).ok().and_then(|r| r.reply().ok()) else {
                return false;
            };
            if reply.mask.contains(xproto::KeyButMask::CONTROL) {
                held.insert(Key::Code(29));
            }
            if reply.mask.contains(xproto::KeyButMask::SHIFT) {
                held.insert(Key::Code(42));
            }
        }
        play_shortcut(modifiers, main, &held, |k, down, shift| {
            self.dispatch(Action::Key(k, down), shift, false).is_ok()
        })
    }
}

// The keyboard relay and Deck use the same virtual keyboard. Only lift
// modifiers this shortcut pressed, even when posting its main key fails.
fn play_shortcut(
    modifiers: &[u16],
    main: Key,
    held: &BTreeSet<Key>,
    mut send: impl FnMut(Key, bool, bool) -> bool,
) -> bool {
    let down = |code| {
        let other = match code {
            29 => 97,   // Ctrl
            42 => 54,   // Shift
            125 => 126, // Super. Right Alt can be AltGr, so keep it distinct.
            _ => code,
        };
        held.contains(&Key::Code(code)) || held.contains(&Key::Code(other))
    };
    if held.contains(&main) {
        return false;
    }
    let shift = down(42) || modifiers.contains(&42);
    let mut pressed = Vec::new();
    let mut keys = modifiers
        .iter()
        .copied()
        .filter(|&m| !down(m))
        .map(Key::Code)
        .chain([main]);
    let mut ok = keys.all(|k| {
        if pressed.contains(&k) {
            return true;
        }
        // A timeout can follow a delivered press, so still try its release.
        pressed.push(k);
        send(k, true, shift)
    });
    for k in pressed.into_iter().rev() {
        if !(0..2).any(|_| send(k, false, shift)) {
            ok = false;
        }
    }
    ok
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

/// A tablet can point, draw, drag with the middle button and use the
/// menu's right-click. Keep the mouse separate from the pressure-sensitive tablet
/// so libinput recognises both and a finger doesn't look like a pen.
fn make_tablet_pointer() -> std::io::Result<Target> {
    let mut build = VirtualDevice::builder()?
        .name("EternalMonitor Tablet Pointer")
        .with_keys(&AttributeSet::from_iter([
            KeyCode::BTN_LEFT,
            KeyCode::BTN_MIDDLE,
            KeyCode::BTN_RIGHT,
        ]))?;
    for axis in [Axis::ABS_X, Axis::ABS_Y] {
        build = build.with_absolute_axis(&UinputAbsSetup::new(
            axis,
            AbsInfo::new(0, 0, 65535, 0, 0, 0),
        ))?;
    }
    Ok(Target::TabletPointer(Box::new(parking_lot::Mutex::new(
        build.build()?,
    ))))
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

/// A uinput tablet covers the root framebuffer. Map only the position,
/// preserving the subpixel detail on single monitors and all tool data.
fn on_canvas(mut p: PenIntent, output: CaptureGeometry, (width, height): (u32, u32)) -> PenIntent {
    p.at = canvas_point(p.at, output, (width, height));
    p
}

fn canvas_point(
    mut point: NormPoint,
    output: CaptureGeometry,
    (width, height): (u32, u32),
) -> NormPoint {
    let axis = |v: u16, offset: i32, length: u32, span: u32| {
        if span < 2 {
            return 0;
        }
        let distance =
            i64::from(offset) * 65535 + i64::from(v) * i64::from(length.saturating_sub(1));
        let whole = i64::from(span - 1);
        ((distance + whole / 2) / whole).clamp(0, 65535) as u16
    };
    point.x = axis(point.x, output.left, output.width, width);
    point.y = axis(point.y, output.top, output.height, height);
    point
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

/// The injector and Deck live for the life of the app, while the desktop
/// grant changes on every connection. A replaced session's queued input may
/// never be sent to the new display, even when the rectangles are identical.
#[derive(Clone)]
pub(crate) struct Channel(Arc<parking_lot::Mutex<Desktop>>);

impl Channel {
    pub fn new(pen: bool, access: Option<DesktopAccess>) -> Result<Self> {
        // Opening the builder checks access without registering a tablet
        // on the desktop before permission and authentication.
        if pen {
            VirtualDevice::builder()?;
        }
        let mut desktop = Desktop::new(pen);
        desktop.access = access;
        Ok(Self(Arc::new(parking_lot::Mutex::new(desktop))))
    }

    pub fn tablet_allowed(&self) -> bool {
        self.0.lock().tablet_tool().is_some()
    }

    pub(crate) fn try_touch(&self) -> Option<Touch> {
        self.0.try_lock()?.check_touch(Eis::try_supports_touch)
    }

    pub fn attach(
        &self,
        session: u32,
        options: &Options,
        remote: Option<Weak<Remote>>,
        canvas: Option<(u32, u32)>,
    ) -> Result<()> {
        let target = if options.input || options.pen {
            Target::open(remote)?
        } else {
            Target::None
        };
        let tablet = options.pen.then(make_pen).transpose()?;
        let contacts = if options.input {
            Contacts::open(&target, canvas)
        } else {
            None
        };
        let mut d = self.0.lock();
        d.close();
        d.target = target;
        d.owner = Some(session);
        d.control = options.input;
        d.deck = options.deck;
        d.tablet = tablet;
        d.contacts = contacts;
        d.canvas = canvas;
        Ok(())
    }

    pub fn tablet_canvas(&self, canvas: Option<(u32, u32)>) {
        self.0.lock().tablet_canvas = canvas;
    }

    pub fn set_panel(&self, panel: Option<CaptureGeometry>, canvas: (u32, u32)) {
        let mut desktop = self.0.lock();
        desktop.panel = panel;
        desktop.canvas = panel.map(|_| canvas);
    }
    /// Reaching a corner with the Pencil or by touching the iPad should
    /// never make the desktop mouse cross onto another monitor.
    pub fn local_pointer(&self) -> bool {
        self.0
            .try_lock()
            .is_some_and(|desktop| desktop.local_pointer())
    }

    /// A frame with the new cursor may arrive after the recent-motion
    /// interval, particularly on a busy desktop. Recognize the iPad's own
    /// destination once, even if the user has already lifted the pen.
    pub fn local_pointer_at(&self, screen: CaptureGeometry, (x, y): (i32, i32)) -> bool {
        self.0.try_lock().is_some_and(|desktop| {
            if let Some(at) = desktop.landing.get() {
                let (px, py) = norm_to_output_pixel(at.x, at.y, screen);
                // Input goes to logical pixels, cursor metadata to physical
                // ones. Allow rounding in each direction on scaled outputs.
                if px.abs_diff(x) <= 2 && py.abs_diff(y) <= 2 {
                    desktop.landing.set(None);
                    return false;
                }
            }
            desktop.local_pointer()
        })
    }

    pub fn detach(&self) {
        self.0.lock().close();
    }

    pub fn shortcut(&self, mods: &[u16], key: Option<u16>, symbol: Option<char>) -> bool {
        let desktop = self.0.lock();
        if matches!(desktop.target, Target::None) && !crate::capture::linux::wayland() {
            // A buttons-only connection has no display grant.
            return Target::open(None).is_ok_and(|target| target.shortcut(mods, key, symbol));
        }
        if let Target::Portal(grant) = &desktop.target {
            if !grant.upgrade().is_some_and(|r| r.keyboard) {
                return false;
            }
        }
        desktop
            .target
            .shortcut_keeping(mods, key, symbol, &desktop.keys)
    }

    pub fn marker(&self) -> Option<(u16, u16, bool)> {
        let mut desktop = self.0.try_lock()?;
        let p = desktop.pen?;
        if matches!(p.phase, PenPhase::Leave | PenPhase::Cancel)
            || desktop.pen_at.elapsed() > Duration::from_millis(800)
        {
            return None;
        }
        let pen = match p.phase {
            PenPhase::Down | PenPhase::Move => Pen::Touches,
            PenPhase::Hover => Pen::Hovers,
            PenPhase::Up => Pen::Lifted,
            _ => Pen::Away,
        };
        match desktop.ring.look(pen, Instant::now()).0 {
            Look::Hidden => None,
            look => Some((p.at.x, p.at.y, look == Look::Faint)),
        }
    }
}

impl Sink for Channel {
    fn mark_pen(&mut self, on: bool) {
        let mut desktop = self.0.lock();
        let enabled = on && desktop.tablet_only;
        desktop.mark.turn(enabled);
    }
    fn tablet(&mut self, session: u32) {
        let mut d = self.0.lock();
        if d.owner == Some(session) {
            return;
        }
        let Some(tool) = d.tablet_tool() else { return };
        d.close();
        d.owner = Some(session);
        d.tablet_only = true;
        if tool == TabletTool::Pen {
            match make_pen() {
                Ok(tablet) => d.tablet = Some(tablet),
                Err(error) => tracing::warn!(%error, "Could not open the drawing tablet"),
            }
        }
        let pointer = if crate::capture::linux::wayland() {
            make_tablet_pointer().map_err(Into::into)
        } else {
            Target::open(None)
        };
        match pointer {
            Ok(target) => d.target = target,
            Err(error) => tracing::warn!(%error, "Could not open the drawing tablet pointer"),
        }
    }
    fn relay(&mut self, id: u32, event: &InputEvent, rect: CaptureGeometry, late: bool) {
        let mut d = self.0.lock();
        if d.owner == Some(id) {
            d.relay(id, event, rect, late);
        }
    }
    fn right_click(&mut self, id: u32, at: NormPoint, rect: CaptureGeometry) -> bool {
        self.0.lock().menu_click(id, at, rect)
    }
    fn fingers(&mut self, id: u32, frame: &Fingers, rect: CaptureGeometry, late: bool) {
        let mut d = self.0.lock();
        if d.owner == Some(id) {
            d.fingers(id, frame, rect, late);
        }
    }
    fn reset(&mut self) {
        let mut d = self.0.lock();
        if d.tablet_only {
            d.close();
        } else {
            d.reset();
        }
    }
    fn touch(&self) -> Touch {
        self.0.lock().touch()
    }
    fn pen_available(&self) -> bool {
        self.0.lock().pen_available()
    }
    fn keep_alive(&mut self, output: Option<CaptureGeometry>) {
        self.0.lock().keep_alive(output);
    }
    fn spaced_until(&self) -> Option<Instant> {
        None
    }
    fn tick_needed(&self) -> bool {
        self.0.lock().tick_needed()
    }
}

#[derive(Debug, PartialEq, Eq)]
enum TabletTool {
    Pointer,
    Pen,
}

struct Desktop {
    owner: Option<u32>,
    pen_capable: bool,
    access: Option<DesktopAccess>,
    control: bool,
    deck: bool,
    tablet_only: bool,
    canvas: Option<(u32, u32)>,
    tablet_canvas: Option<(u32, u32)>,
    panel: Option<CaptureGeometry>,
    pen_at: Instant,
    ring: Ring,
    mark: PenMark,
    motion: std::cell::Cell<Option<Instant>>,
    landing: std::cell::Cell<Option<NormPoint>>,
    target: Target,
    tablet: Option<VirtualDevice>,
    session: Option<u32>,
    keys: BTreeSet<Key>,
    contacts: Option<TouchDevice<Contacts>>,
    order: InputOrder,
    // A late move from a stroke that was ended by a menu cannot draw on it.
    dropped_stroke: bool,
    releasing: BTreeSet<Key>,
    surrogate: Option<u16>,
    pen: Option<PenIntent>,
    last_rect: CaptureGeometry,
}

impl Desktop {
    fn check_touch(&self, ready: impl FnOnce(&Eis) -> Option<bool>) -> Option<Touch> {
        if !self.control || self.contacts.is_none() {
            return Some(Touch::Missing);
        }
        let Target::Portal(remote) = &self.target else {
            return Some(Touch::Ready);
        };
        let Some(remote) = remote.upgrade().filter(|r| r.touch) else {
            return Some(Touch::Missing);
        };
        // A portal without EIS takes NotifyTouch over D-Bus. Once EIS
        // owns input, a grant alone cannot deliver a finger.
        let available = remote.eis.get().map_or(Some(true), ready)?;
        Some(if available {
            Touch::Ready
        } else {
            Touch::Missing
        })
    }
    fn new(pen_capable: bool) -> Self {
        Self {
            owner: None,
            pen_capable,
            access: None,
            control: false,
            deck: false,
            tablet_only: false,
            canvas: None,
            tablet_canvas: None,
            panel: None,
            pen_at: Instant::now(),
            ring: Ring::default(),
            mark: PenMark::default(),
            motion: Default::default(),
            landing: Default::default(),
            target: Target::None,
            tablet: None,
            session: None,
            keys: BTreeSet::new(),
            contacts: None,
            order: InputOrder::default(),
            dropped_stroke: false,
            releasing: BTreeSet::new(),
            surrogate: None,
            pen: None,
            last_rect: CaptureGeometry {
                left: 0,
                top: 0,
                width: 1,
                height: 1,
            },
        }
    }
    fn tablet_tool(&self) -> Option<TabletTool> {
        // The command-line tablet explicitly requests a pen. In the GUI a
        // paired device can draw with the left button alone. XTest needs no
        // virtual pen. A Wayland tablet pointer still needs /dev/uinput.
        let Some(access) = &self.access else {
            return self.pen_capable.then_some(TabletTool::Pen);
        };
        let grant = access.lock().unwrap_or_default();
        if grant.pen && self.pen_capable {
            Some(TabletTool::Pen)
        } else if grant.input && (self.pen_capable || !crate::capture::linux::wayland()) {
            Some(TabletTool::Pointer)
        } else {
            None
        }
    }
    fn close(&mut self) {
        self.reset();
        // A release belongs to the old grant, even at the same coordinates.
        self.retry_releases();
        self.releasing.clear();
        self.owner = None;
        self.target = Target::None;
        self.tablet = None;
        self.contacts = None;
        self.control = false;
        self.deck = false;
        self.motion.set(None);
        self.landing.set(None);
        self.tablet_only = false;
        self.mark.turn(false);
        self.canvas = None;
        self.panel = None;
    }
    fn switch(&mut self, session: u32) {
        if self.session != Some(session) {
            self.reset();
            self.session = Some(session)
        }
    }
    fn position(&self, point: NormPoint, rect: CaptureGeometry) -> (i32, i32) {
        if matches!(self.target, Target::TabletPointer(_)) {
            let absolute = self
                .tablet_canvas
                .map_or(point, |canvas| canvas_point(point, rect, canvas));
            return (absolute.x.into(), absolute.y.into());
        }
        norm_to_output_pixel(point.x, point.y, self.input_rect(rect))
    }

    fn input_rect(&self, mut rect: CaptureGeometry) -> CaptureGeometry {
        if let Target::Portal(r) = &self.target {
            if let Some((w, h)) = r
                .upgrade()
                .filter(|r| r.eis.get().is_none())
                .and_then(|r| {
                    self.panel
                        .map(|a| (a.width as i32, a.height as i32))
                        .or(r.size)
                })
                .filter(|(w, h)| *w > 0 && *h > 0)
            {
                rect.width = w as u32;
                rect.height = h as u32;
            }
        }
        rect
    }
    fn local_pointer(&self) -> bool {
        !self.pointer_held()
            && self
                .motion
                .get()
                .is_none_or(|at| at.elapsed() > Duration::from_millis(75))
    }
    fn pointer_held(&self) -> bool {
        self.tick_needed()
            || self.keys.iter().any(|k| matches!(k, Key::Mouse(_)))
            || self
                .pen
                .is_some_and(|p| matches!(p.phase, PenPhase::Down | PenPhase::Move))
    }
    fn post(&self, action: Action) {
        self.try_post(action, false);
    }

    fn try_post(&self, action: Action, confirm: bool) -> bool {
        if let (Action::Motion(x, y), Target::Portal(remote)) = (&action, &self.target) {
            let new_motion = self
                .motion
                .get()
                .is_none_or(|at| at.elapsed() > Duration::from_millis(100));
            if new_motion && !self.pointer_held() {
                if let Some(r) = remote.upgrade() {
                    if let Some(eis) = r.eis.get() {
                        let _ = eis.enter(*x, *y);
                    }
                }
            }
        }
        if matches!(action, Action::Motion(..) | Action::Touch(..)) {
            self.motion.set(Some(Instant::now()));
        }
        let result = if confirm {
            self.target.dispatch(action, false, true)
        } else {
            self.target.send(action)
        };
        if let Err(e) = result {
            tracing::debug!(error=%e,"Desktop declined input");
            return false;
        }
        true
    }

    fn release(&mut self, key: Key) {
        let confirm = key == Key::Mouse(Button::Right);
        if self.try_post(Action::Key(key, false), confirm) {
            self.releasing.remove(&key);
        } else if !matches!(self.target, Target::None) {
            self.releasing.insert(key);
        }
    }

    fn retry_releases(&mut self) {
        for key in std::mem::take(&mut self.releasing) {
            self.release(key);
        }
    }

    fn key(&mut self, k: Key, down: bool) {
        if down {
            if self.releasing.contains(&k) {
                self.release(k);
            }
            if !self.releasing.contains(&k) && self.keys.insert(k) {
                self.post(Action::Key(k, true));
            }
        } else if self.keys.remove(&k) || self.releasing.contains(&k) {
            self.release(k);
        }
    }
    fn point(&self, at: NormPoint, rect: CaptureGeometry) {
        self.landing.set(Some(at));
        let (x, y) = self.position(at, rect);
        self.post(Action::Motion(x, y));
    }

    /// A portal can grant absolute motion for pen positioning alone. A
    /// tablet-only command-line session also has no keyboard or Deck grant.
    fn permits_pointer(&self, menu: bool) -> bool {
        if let Some(access) = &self.access {
            return (self.control || self.tablet_only)
                && access.lock().is_some_and(|a| a.input && (!menu || a.deck));
        }
        self.control && (!menu || self.deck)
    }

    fn menu_click(&mut self, id: u32, at: NormPoint, rect: CaptureGeometry) -> bool {
        if self.owner != Some(id)
            || rect.width == 0
            || rect.height == 0
            || matches!(self.target, Target::None)
            || !self.permits_pointer(true)
            || self.tick_needed()
            || self.keys.iter().any(|k| matches!(k, Key::Mouse(_)))
            || locked()
        {
            return false;
        }
        self.switch(id);
        if !self.end_pen() {
            return false;
        }
        let (x, y) = self.position(at, rect);
        if !self.try_post(Action::Motion(x, y), true) {
            return false;
        }
        self.landing.set(Some(at));
        // A timed-out press may have reached the desktop. Still lift it,
        // but only report success when the press itself was confirmed.
        let key = Key::Mouse(Button::Right);
        let pressed = self.try_post(Action::Key(key, true), true);
        self.release(key);
        pressed
    }

    fn end_pen(&mut self) -> bool {
        let Some(pen) = self.pen else { return true };
        self.dropped_stroke = matches!(pen.phase, PenPhase::Down | PenPhase::Move);
        if !self.pen(
            PenIntent {
                phase: PenPhase::Leave,
                ..pen
            },
            self.last_rect,
        ) {
            return false;
        }
        self.pen = None;
        self.mark.leave();
        true
    }

    fn pen(&mut self, p: PenIntent, rect: CaptureGeometry) -> bool {
        if let Some(device) = &mut self.tablet {
            let canvas = if self.tablet_only {
                self.tablet_canvas.or(self.canvas)
            } else {
                self.canvas
            };
            let mapped =
                canvas.map_or(p, |canvas| on_canvas(p, self.panel.unwrap_or(rect), canvas));
            if let Err(e) = device.emit(&stroke(mapped)) {
                tracing::warn!(error=%e,"Linux tablet unavailable");
                return false;
            }
            if self.tablet_only {
                let (x, y) = norm_to_output_pixel(p.at.x, p.at.y, rect);
                self.mark.follow(PenSample {
                    phase: p.phase,
                    x,
                    y,
                    x_norm: p.at.x,
                    y_norm: p.at.y,
                    pressure: p.pressure_x1000.into(),
                    tilt_x: p.tilt_x.into(),
                    tilt_y: p.tilt_y.into(),
                });
            }
            self.pen_at = Instant::now();
            self.pen = Some(p);
            self.last_rect = rect;
        }
        true
    }
}

impl Sink for Desktop {
    fn relay(&mut self, session: u32, event: &InputEvent, rect: CaptureGeometry, late: bool) {
        if locked() {
            self.reset();
            return;
        }
        self.switch(session);
        if !self.order.accept(event) {
            return;
        }
        if self.tablet_only {
            if let Target::X11(c, root) = &self.target {
                self.canvas = c
                    .get_geometry(*root)
                    .ok()
                    .and_then(|reply| reply.reply().ok())
                    .map(|g| (g.width.into(), g.height.into()));
            }
        }
        // The middle button and the pen share a tip. Even a late release
        // must end the other contact before the pointer changes position.
        if matches!(event.kind, super::KIND_MOUSE_ABS | super::KIND_TOUCH) && event.buttons & 4 != 0
        {
            let release = matches!(event.phase, super::PHASE_ENDED | super::PHASE_CANCELLED);
            if !self.permits_pointer(false) {
                if release {
                    self.key(Key::Mouse(Button::Middle), false);
                }
                return;
            }
            if event.phase != super::PHASE_MOVED && !self.end_pen() {
                return;
            }
        }
        for intent in resolve_intents(event) {
            // The portal also grants absolute pointer motion for a pen.
            // That alone must never let a client inject keys, clicks or scroll.
            if matches!(intent, InputIntent::Pen(_)) && self.tablet.is_none() {
                continue;
            }
            if !self.control && !self.tablet_only && !matches!(intent, InputIntent::Pen(_)) {
                continue;
            }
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
                InputIntent::PointerMove { at } if !late => self.point(at, rect),
                InputIntent::ButtonDown { button, .. } if !late => {
                    self.key(Key::Mouse(button), true)
                }
                InputIntent::ButtonUp { button, .. } => self.key(Key::Mouse(button), false),
                InputIntent::Scroll { at, dx, dy } if !late => {
                    self.point(at, rect);
                    self.post(Action::Scroll(dx, dy))
                }
                InputIntent::Pen(p)
                    if !late
                        || matches!(p.phase, PenPhase::Leave | PenPhase::Up | PenPhase::Cancel) =>
                {
                    if self.dropped_stroke && matches!(p.phase, PenPhase::Move) {
                        continue;
                    }
                    self.dropped_stroke = false;
                    let middle = Key::Mouse(Button::Middle);
                    self.key(middle, false);
                    if self.releasing.contains(&middle) {
                        continue;
                    }
                    // A tablet event alone need not move the desktop mouse
                    // (notably in KWin). Move it through the selected portal
                    // stream or X11 output too, without synthesizing a click.
                    if !late && matches!(p.phase, PenPhase::Hover | PenPhase::Down | PenPhase::Move)
                    {
                        self.point(p.at, rect);
                    }
                    self.pen(p, rect);
                }
                _ => (),
            }
        }
    }
    fn fingers(&mut self, session: u32, frame: &Fingers, rect: CaptureGeometry, late: bool) {
        if self.touch() != Touch::Ready {
            if let Some(contacts) = &mut self.contacts {
                contacts.reset();
            }
            return;
        }
        if locked() {
            self.reset();
            return;
        }
        self.switch(session);
        let now = Instant::now();
        self.motion.set(Some(now));
        let area = self.input_rect(rect);
        if let Some(touch) = &mut self.contacts {
            touch.fingers(session, frame, area, late, now);
        }
    }
    fn reset(&mut self) {
        self.retry_releases();
        for k in std::mem::take(&mut self.keys) {
            self.release(k);
        }
        if let Some(touch) = &mut self.contacts {
            touch.reset();
        }
        self.end_pen();
        self.pen = None;
        self.mark.leave();
        self.ring = Ring::default();
        self.surrogate = None;
        self.session = None;
        self.order = InputOrder::default();
        self.dropped_stroke = false;
    }
    fn touch(&self) -> Touch {
        self.check_touch(|eis| Some(eis.supports_touch()))
            .unwrap_or(Touch::Missing)
    }

    fn pen_available(&self) -> bool {
        self.pen_capable
    }
    fn keep_alive(&mut self, output: Option<CaptureGeometry>) {
        if self.tick_needed() && locked() {
            self.reset();
            return;
        }
        self.retry_releases();
        let area = output.map(|r| self.input_rect(r));
        if let Some(touch) = &mut self.contacts {
            touch.tick(area, Instant::now());
        }
    }
    fn spaced_until(&self) -> Option<Instant> {
        None
    }
    fn tick_needed(&self) -> bool {
        !self.releasing.is_empty() || self.contacts.as_ref().is_some_and(TouchDevice::tick_needed)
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
    fn tablet_follows_the_granted_tools_even_when_a_pen_is_available() {
        let access = DesktopAccess::default();
        let mut desktop = Desktop::new(true);
        desktop.access = Some(access.clone());
        assert_eq!(desktop.tablet_tool(), None);
        let mut granted = crate::capture::linux::Access {
            input: true,
            ..Default::default()
        };
        *access.lock() = Some(granted);
        assert_eq!(desktop.tablet_tool(), Some(TabletTool::Pointer));
        granted.pen = true;
        *access.lock() = Some(granted);
        assert_eq!(desktop.tablet_tool(), Some(TabletTool::Pen));
        desktop.pen_capable = false;
        granted.input = false;
        *access.lock() = Some(granted);
        assert_eq!(desktop.tablet_tool(), None);
    }

    #[test]
    fn a_slow_cursor_reply_does_not_send_the_pen_to_the_next_display() {
        let channel = Channel::new(false, None).unwrap();
        let screen = CaptureGeometry {
            left: 1920,
            top: 0,
            width: 2360,
            height: 1240,
        };
        channel
            .0
            .lock()
            .point(NormPoint { x: 0, y: u16::MAX }, screen);
        channel
            .0
            .lock()
            .motion
            .set(Some(Instant::now() - Duration::from_secs(1)));
        assert!(!channel.local_pointer_at(screen, (1920, 1238)));
        assert!(channel.local_pointer_at(screen, (1930, 1239)));
        assert!(channel.local_pointer_at(screen, (1920, 1239)));
    }

    #[test]
    fn a_shortcut_releases_only_its_own_keys_even_after_a_refusal() {
        let held = BTreeSet::from([Key::Code(97), Key::Code(54)]);
        let key = Key::Symbol(keysym('+'));
        let mut events = Vec::new();
        assert!(!play_shortcut(
            &[29, 42, 56],
            key,
            &held,
            |k, down, shift| {
                assert!(shift, "a symbol cannot release the existing Shift");
                events.push((k, down));
                k != key || !down
            }
        ));
        assert_eq!(
            events,
            [
                (Key::Code(56), true),
                (key, true),
                (key, false),
                (Key::Code(56), false),
            ]
        );
        assert!(!play_shortcut(
            &[29],
            Key::Code(54),
            &held,
            |_, _, _| panic!("held key")
        ));
    }

    #[test]
    fn a_shortcut_retries_a_missed_release_before_lifting_its_modifiers() {
        let ctrl = Key::Code(29);
        let key = Key::Code(102);
        let mut events = Vec::new();
        assert!(play_shortcut(
            &[29, 29],
            key,
            &BTreeSet::new(),
            |k, down, shift| {
                assert!(!shift);
                events.push((k, down));
                events.len() != 3
            }
        ));
        assert_eq!(
            events,
            [
                (ctrl, true),
                (key, true),
                (key, false),
                (key, false),
                (ctrl, false)
            ]
        );
        let mut attempts = 0;
        assert!(!play_shortcut(&[], key, &BTreeSet::new(), |_, down, _| {
            attempts += 1;
            down
        }));
        assert_eq!(attempts, 3);
    }

    #[test]
    fn a_held_button_keeps_a_stationary_ipad_drag_on_the_ipad() {
        let channel = Channel::new(false, None).unwrap();
        let button = Key::Mouse(Button::Left);
        assert!(channel.local_pointer());
        channel.0.lock().key(button, true);
        assert!(!channel.local_pointer());
        channel.0.lock().key(button, false);
        assert!(channel.local_pointer());
    }

    #[test]
    #[ignore = "requires a disposable Xorg dummy desktop"]
    fn xorg_releases_held_keys_and_buttons_before_closing_the_input_client() {
        assert_eq!(std::env::var("ETERNAL_TEST_DESKTOP").as_deref(), Ok("xorg"));
        let (observer, index) = x11rb::connect(None).unwrap();
        let root = observer.setup().roots[index].root;
        let state = || {
            let keys = observer.query_keymap().unwrap().reply().unwrap().keys;
            let mouse = observer.query_pointer(root).unwrap().reply().unwrap().mask;
            (
                keys[4] & 64 != 0,
                mouse.contains(xproto::KeyButMask::BUTTON1),
            )
        };
        // Another XTest client is holding Ctrl. A shortcut on our own
        // connection must leave that Ctrl down for the next keystroke.
        let other = Target::open(None).unwrap();
        let ours = Target::open(None).unwrap();
        let ctrl = |down| {
            other.send(Action::Key(Key::Code(29), down)).unwrap();
            let Target::X11(c, _) = &other else {
                unreachable!()
            };
            x11rb::wrapper::ConnectionExt::sync(c.as_ref()).unwrap();
        };
        ctrl(true);
        assert!(ours.shortcut(&[29], Some(102), None));
        let Target::X11(c, _) = &ours else {
            unreachable!()
        };
        x11rb::wrapper::ConnectionExt::sync(c.as_ref()).unwrap();
        let mask = observer.query_pointer(root).unwrap().reply().unwrap().mask;
        ctrl(false);
        assert!(mask.contains(xproto::KeyButMask::CONTROL));
        let mut input = Desktop::new(false);
        for _ in 0..24 {
            assert_eq!(state(), (false, false));
            input.target = Target::open(None).unwrap();
            input.key(Key::Code(30), true);
            input.key(Key::Mouse(Button::Left), true);
            let Target::X11(connection, _) = &input.target else {
                panic!("expected XTest")
            };
            x11rb::wrapper::ConnectionExt::sync(connection.as_ref()).unwrap();
            assert_eq!(state(), (true, true));
            input.close();
            assert_eq!(state(), (false, false));
        }
    }

    #[test]
    fn a_menu_click_requires_both_desktop_permissions_and_a_live_grant() {
        use crate::capture::linux::Access;
        let mut desktop = Desktop::new(false);
        assert!(!desktop.permits_pointer(true));
        desktop.control = true;
        assert!(!desktop.permits_pointer(true));
        desktop.deck = true;
        assert!(desktop.permits_pointer(true));
        desktop.control = false;
        desktop.tablet_only = true;
        assert!(!desktop.permits_pointer(false), "a pen-only invocation");
        let grant = DesktopAccess::default();
        desktop.access = Some(grant.clone());
        for (input, deck) in [(false, false), (true, false), (true, true), (false, true)] {
            *grant.lock() = Some(Access {
                input,
                pen: true,
                deck,
                ..Default::default()
            });
            assert_eq!(desktop.permits_pointer(false), input);
            assert_eq!(desktop.permits_pointer(true), input && deck);
        }
        grant.lock().take();
        assert!(!desktop.permits_pointer(true));
    }

    #[test]
    fn the_linux_relay_ignores_presses_delivered_after_their_release() {
        use crate::input::{KIND_KEY, KIND_MOUSE_ABS, PHASE_ENDED};
        let area = CaptureGeometry {
            left: 0,
            top: 0,
            width: 640,
            height: 360,
        };
        let mut desktop = Desktop::new(false);
        desktop.control = true;
        let mut press = tablet_press();
        for (kind, button) in [(KIND_KEY, 0), (KIND_MOUSE_ABS, 4)] {
            press.kind = kind;
            press.buttons = button;
            press.keycode = 0xe0;
            let mut lift = press;
            lift.phase = PHASE_ENDED;
            lift.event_id += 1;
            desktop.relay(17, &lift, area, true);
            desktop.relay(17, &press, area, false);
            assert!(desktop.keys.is_empty());
            press.event_id += 2;
            desktop.relay(17, &press, area, false);
            assert_eq!(desktop.keys.len(), 1);
            desktop.reset();
            assert!(desktop.keys.is_empty());
        }
    }

    fn tablet_press() -> InputEvent {
        InputEvent {
            input_ver: 1,
            kind: crate::input::KIND_MOUSE_ABS,
            phase: crate::input::PHASE_BEGAN,
            buttons: 1,
            event_id: 1,
            x_norm: 16384,
            y_norm: 32768,
            pressure_x1000: 0,
            scroll_dx: 0,
            scroll_dy: 0,
            keycode: 0,
            modifiers: 1,
            client_time_us: 0,
            tilt_x: 0,
            tilt_y: 0,
        }
    }

    #[test]
    #[ignore = "requires a disposable Xorg dummy desktop"]
    fn xorg_tablet_points_and_releases_without_a_native_pen() {
        use crate::capture::linux::Access;
        assert_eq!(std::env::var("ETERNAL_TEST_DESKTOP").as_deref(), Ok("xorg"));
        let (observer, index) = x11rb::connect(None).unwrap();
        let root = observer.setup().roots[index].root;
        let pointer = || observer.query_pointer(root).unwrap().reply().unwrap();
        let granted = DesktopAccess::default();
        let mut input = Channel::new(false, Some(granted.clone())).unwrap();
        assert!(!input.tablet_allowed());
        *granted.lock() = Some(Access {
            input: true,
            ..Default::default()
        });
        assert!(input.tablet_allowed());
        input.tablet(17);
        let area = CaptureGeometry {
            left: 200,
            top: 100,
            width: 640,
            height: 360,
        };
        let mut touch = tablet_press();
        input.relay(17, &touch, area, false);
        touch.kind = crate::input::KIND_PENCIL;
        touch.event_id += 1;
        touch.x_norm = u16::MAX;
        input.relay(17, &touch, area, false);
        {
            let d = input.0.lock();
            assert!(d.tablet.is_none());
            let Target::X11(connection, _) = &d.target else {
                panic!("expected XTest")
            };
            x11rb::wrapper::ConnectionExt::sync(connection.as_ref()).unwrap();
        }
        let down = pointer();
        assert!(down.mask.contains(xproto::KeyButMask::BUTTON1));
        assert!(down.root_x.abs_diff(360) <= 1 && down.root_y.abs_diff(280) <= 1);
        input.reset();
        assert!(!pointer().mask.contains(xproto::KeyButMask::BUTTON1));
        *granted.lock() = Some(Access::default());
        input.tablet(18);
        assert!(matches!(input.0.lock().target, Target::None));
    }

    #[test]
    #[ignore = "requires a disposable Xorg desktop and a uinput pen"]
    fn xorg_pen_contacts_end_before_a_menu_click_or_a_middle_drag() {
        use crate::capture::linux::Access;
        use crate::input::{KIND_PENCIL, PHASE_BEGAN, PHASE_MOVED};
        assert_eq!(
            std::env::var("ETERNAL_TEST_DESKTOP").as_deref(),
            Ok("xorg-touch")
        );
        let access = DesktopAccess::default();
        let mut input = Channel::new(true, Some(access.clone())).unwrap();
        *access.lock() = Some(Access {
            pen: true,
            ..Default::default()
        });
        input.tablet(17);
        let area = CaptureGeometry {
            left: 0,
            top: 0,
            width: 1280,
            height: 720,
        };
        let tip = NormPoint { x: 32768, y: 32768 };
        let mut pen = tablet_press();
        pen.kind = KIND_PENCIL;
        pen.pressure_x1000 = 600;
        input.relay(17, &pen, area, false);
        assert!(input.0.lock().pen.is_some());
        // Neither pen permission alone nor a Deck grant allows clicks.
        assert!(!input.right_click(17, tip, area));
        access.lock().as_mut().unwrap().deck = true;
        assert!(!input.right_click(17, tip, area));
        access.lock().as_mut().unwrap().input = true;
        assert!(!input.right_click(16, tip, area));
        assert!(!input.right_click(17, tip, CaptureGeometry { width: 0, ..area }));
        assert!(input.0.lock().pen.is_some());
        assert!(input.right_click(17, tip, area));
        let (observer, screen) = x11rb::connect(None).unwrap();
        let root = observer.setup().roots[screen].root;
        let check = || {
            let d = input.0.lock();
            let Target::X11(connection, _) = &d.target else {
                panic!("expected XTest")
            };
            x11rb::wrapper::ConnectionExt::sync(connection.as_ref()).unwrap();
            observer.query_pointer(root).unwrap().reply().unwrap()
        };
        let clicked = check();
        assert!(clicked.root_x.abs_diff(640) <= 1 && clicked.root_y.abs_diff(360) <= 1);
        assert!(!clicked.mask.contains(xproto::KeyButMask::BUTTON3));
        assert!(input.0.lock().pen.is_none());
        // The pen lift was lost. Newer moves from the stroke must neither
        // draw over the menu nor move the pointer away from the chosen tip.
        pen.phase = PHASE_MOVED;
        let mut writer = input.clone();
        for id in 2..=4 {
            pen.event_id = id;
            writer.relay(17, &pen, area, false);
            assert!(input.0.lock().pen.is_none());
            assert_eq!(check().root_x, clicked.root_x);
        }
        pen.event_id = 5;
        pen.phase = PHASE_BEGAN;
        writer.relay(17, &pen, area, false);
        assert!(input.0.lock().pen.is_some());
        let mut drag = tablet_press();
        drag.buttons = 4;
        drag.event_id = 6;
        writer.relay(17, &drag, area, false);
        assert!(check().mask.contains(xproto::KeyButMask::BUTTON2));
        assert!(input.0.lock().pen.is_none());
        writer.relay(17, &pen, area, false);
        assert!(check().mask.contains(xproto::KeyButMask::BUTTON2));
        // A new stroke lifts a lost middle drag before drawing.
        pen.event_id = 7;
        writer.relay(17, &pen, area, false);
        assert!(!check().mask.contains(xproto::KeyButMask::BUTTON2));
        assert!(input.0.lock().pen.is_some());
        access.lock().as_mut().unwrap().deck = false;
        assert!(!writer.right_click(17, tip, area));
        writer.reset();
        assert!(!writer.right_click(17, tip, area));
    }

    #[test]
    #[ignore = "requires access to /dev/uinput in an isolated VM"]
    fn tablet_has_a_pen_and_no_screen() {
        assert_eq!(
            std::env::var("ETERNAL_TEST_TABLET").as_deref(),
            Ok("uinput")
        );
        use crate::{capture::linux::install, control::SharedControl};
        let mut shared = SharedControl::new(0, 5_000_000);
        let options = Options::parse(["--tablet".into()].into_iter()).unwrap();
        install(&mut shared, Some(options), &Default::default()).unwrap();
        assert!(shared.capture_geometry.lock().is_none());
        let host = shared.linux.as_ref().unwrap();
        assert!(host.options.tablet);
        assert!(host.input.0.lock().tablet.is_none());
        let mut input = host.input.clone();
        input.tablet(17);
        assert!(input.0.lock().tablet.is_some());
        assert!(std::fs::read_to_string("/proc/bus/input/devices")
            .unwrap()
            .contains("EternalMonitor Pencil"));
        if crate::capture::linux::wayland() {
            assert!(matches!(input.0.lock().target, Target::TabletPointer(_)));
            assert!(std::fs::read_to_string("/proc/bus/input/devices")
                .unwrap()
                .contains("EternalMonitor Tablet Pointer"));
            let area = CaptureGeometry {
                left: 0,
                top: 0,
                width: 1920,
                height: 1080,
            };
            input.tablet_canvas(Some((1920, 1080)));
            let mut touch = tablet_press();
            // Give the isolated compositor time to discover the virtual devices.
            std::thread::sleep(Duration::from_secs(2));
            input.relay(0, &touch, area, false);
            assert!(input.0.lock().keys.is_empty(), "stale session");
            for (phase, x) in [
                (crate::input::PHASE_BEGAN, 16384),
                (crate::input::PHASE_MOVED, 32768),
                (crate::input::PHASE_ENDED, 49152),
            ] {
                touch.phase = phase;
                touch.x_norm = x;
                input.relay(17, &touch, area, false);
                assert_eq!(
                    input.0.lock().keys.contains(&Key::Mouse(Button::Left)),
                    phase != crate::input::PHASE_ENDED
                );
                std::thread::sleep(Duration::from_millis(100));
                touch.event_id += 1;
            }
        }
        input.reset();
        assert!(input.0.lock().tablet.is_none());
        assert!(matches!(input.0.lock().target, Target::None));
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
