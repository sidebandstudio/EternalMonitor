//! macOS input: neutral intents (`super::neutral`) to CGEvents on one
//! display, the virtual display in second-screen mode.
//!
//! Everything here but [`cg`] is plain Rust and runs on every platform's
//! tests. [`MacInput`] keeps the per-session state a real keyboard, mouse
//! and tablet would (held keys and modifiers, buttons, click counts, a
//! surrogate pair's first half, the pen's proximity and contact) and turns
//! each intent into [`MacEvent`]s. [`sink`] puts it on the app's input
//! thread. A [`MacInjector`] posts the events: [`cg`]'s `CgPoster` in the
//! running app, a recorder in tests. Nothing in this module posts.
//!
//! Points and pixels: every [`MacEvent`] location is a global point
//! (`CGDisplayBounds` space), never a capture pixel. [`display`] keeps the
//! two apart and stops the far edge short of the neighbouring display.

pub mod display;
pub mod keys;
pub mod layout;
pub mod sink;
#[cfg(target_os = "macos")]
pub mod watch;

#[cfg(target_os = "macos")]
pub mod cg;
#[cfg(target_os = "macos")]
pub mod current_layout;

use std::sync::Arc;
use std::time::{Duration, Instant};

use super::neutral::{right_click, Button, InputIntent, NormPoint, PenIntent};
use super::{InputBlocked, PenPhase};
use display::{norm_to_display_point, DisplayBounds};
use keys::{hid_to_kvk, ModifierState, KVK_CAPS_LOCK};
use layout::{us_character, KeyLayout};

/// A global position in points: a CGEvent location.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

/// The display input lands on, and its bounds in global points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MacTarget {
    pub display_id: u32,
    pub bounds: DisplayBounds,
    /// Points per captured pixel: the client scrolls in pixels of the
    /// picture, and CGEvent scrolls in points.
    pub scale: f64,
}

impl MacTarget {
    pub fn point(&self, at: NormPoint) -> Point {
        let (x, y) = norm_to_display_point(at.x, at.y, self.bounds);
        Point { x, y }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PenStroke {
    /// Moving in range without touching: a mouse move.
    Hover,
    Down,
    Drag,
    Up,
}

/// One event to post, in CGEvent terms but without CoreGraphics. `flags` are
/// the modifiers held at that moment: an app reads Cmd-click, Shift-drag or
/// Control-scroll from the pointer's own event.
#[derive(Debug, Clone, PartialEq)]
pub enum MacEvent {
    MouseMoved {
        at: Point,
        flags: u64,
    },
    MouseDragged {
        button: Button,
        at: Point,
        flags: u64,
    },
    /// `clicks` is `kCGMouseEventClickState`: 2 makes a double click.
    MouseDown {
        button: Button,
        at: Point,
        clicks: i64,
        flags: u64,
    },
    MouseUp {
        button: Button,
        at: Point,
        clicks: i64,
        flags: u64,
    },
    /// Continuous, phaseless pixel scrolling at the pointer, in CGEvent's
    /// signs: positive `dy` scrolls up, positive `dx` scrolls left.
    ScrollPixels {
        dx: i32,
        dy: i32,
        flags: u64,
    },
    Key {
        kvk: u16,
        down: bool,
        flags: u64,
    },
    /// A modifier or Caps Lock edge: `kCGEventFlagsChanged`.
    FlagsChanged {
        kvk: u16,
        down: bool,
        flags: u64,
    },
    /// Text typed as one key down/up pair carrying a whole code point, so a
    /// surrogate pair is never split across events.
    Text {
        units: Vec<u16>,
    },
    TabletProximity {
        enter: bool,
        at: Point,
    },
    /// A mouse event with the tablet-point subtype. `pressure` is 0..=1 and
    /// `tilt` -1..=1 on each axis (±60° at the ends, as Qt reads it).
    /// `clicks` is a down's or up's click count, as for the mouse, so the
    /// tip double-clicks too.
    Pen {
        stroke: PenStroke,
        at: Point,
        pressure: f64,
        tilt: (f64, f64),
        clicks: i64,
        flags: u64,
    },
}

/// Posts events. The real one is `cg::CgPoster`; tests record.
pub trait MacInjector {
    /// Checked before every batch. While blocked nothing new is posted; see
    /// [`MacInput::check`] for what is held.
    fn blocked(&self) -> Option<InputBlocked>;
    /// The keyboard layout in use, for shortcuts from the client's on-screen
    /// keyboard. `None` if macOS didn't say: they keep their US position.
    fn layout(&self) -> Option<Arc<KeyLayout>> {
        None
    }
    fn post(&mut self, event: &MacEvent);
    /// A complete click, including its move. A fallible injector must prepare
    /// the release before posting the press, or return false and post nothing.
    fn post_click(&mut self, events: &[MacEvent]) -> bool {
        for event in events {
            self.post(event);
        }
        true
    }
}

/// macOS's default double-click interval (`NSEvent.doubleClickInterval`).
const DOUBLE_CLICK: Duration = Duration::from_millis(500);
/// How far apart, in points, two presses may be and still count together.
/// Wider than a mouse needs: a finger or Pencil never lands twice on one
/// spot.
const DOUBLE_CLICK_SLOP: f64 = 10.0;

/// Synthesized events carry no click count of their own: macOS takes the
/// one the event says. This counts presses of one button close in time and
/// place, as the window server does for a real mouse.
#[derive(Clone, Copy, Debug, Default)]
struct ClickCounter {
    last: Option<(Button, Point, Instant)>,
    count: i64,
}

impl ClickCounter {
    fn press(&mut self, button: Button, at: Point, now: Instant) -> i64 {
        self.count = match self.last {
            Some((last_button, last_at, when))
                if last_button == button
                    && now.saturating_duration_since(when) <= DOUBLE_CLICK
                    && (at.x - last_at.x).abs() <= DOUBLE_CLICK_SLOP
                    && (at.y - last_at.y).abs() <= DOUBLE_CLICK_SLOP =>
            {
                self.count + 1
            }
            _ => 1,
        };
        self.last = Some((button, at, now));
        self.count
    }

    fn release(&self) -> i64 {
        self.count.max(1)
    }
}

#[derive(Debug, Default)]
struct PenState {
    in_range: bool,
    /// Where the tip is down, and with what tilt.
    contact: Option<(Point, (f64, f64))>,
    /// A stroke's start was dropped, so the rest of it is too.
    skip_stroke: bool,
}

/// The key pressed for a character, and whether Shift belongs to it on this
/// layout (`None`: as it is held).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TypedKey {
    kvk: u16,
    shift: Option<bool>,
}

/// One client session's input on the Mac.
#[derive(Debug, Default)]
pub struct MacInput {
    modifiers: ModifierState,
    /// Non-modifier keys held down, by kVK.
    keys: std::collections::BTreeSet<u16>,
    /// The keys held for shortcuts from the on-screen keyboard, by the usage
    /// that names them. The same key goes up again if the layout changes in
    /// between.
    typed: std::collections::BTreeMap<u16, TypedKey>,
    /// Modifier keys held down, by kVK.
    held_modifiers: std::collections::BTreeSet<u16>,
    buttons: std::collections::BTreeSet<Button>,
    pointer: Option<Point>,
    clicks: ClickCounter,
    /// Caps Lock's own key is down, whatever its toggle says.
    caps_key: bool,
    high_surrogate: Option<u16>,
    pen: PenState,
    /// The display the last event went to.
    display: Option<u32>,
    blocked: Option<InputBlocked>,
    /// The releases of what was held couldn't be posted: Accessibility was
    /// taken away first. They go out as soon as it is back.
    owed: bool,
    /// Parts of a point scrolled but not yet posted.
    scroll_rest: (f64, f64),
}

/// Wire tilt in degrees to CGEvent's -1..=1, which Qt reads as ±60°.
pub fn tilt_unit(degrees: i16) -> f64 {
    (f64::from(degrees) / 60.0).clamp(-1.0, 1.0)
}

impl MacInput {
    /// Whether events may be posted now. What is held doesn't outlive a
    /// lock or a lost permission:
    ///
    /// - When the Mac locks, everything held is released, and nothing else
    ///   is posted until it is unlocked.
    /// - Without Accessibility macOS drops releases too, so they are owed,
    ///   and posted first once it is granted again.
    pub fn check(&mut self, injector: &mut dyn MacInjector) -> bool {
        let blocked = injector.blocked();
        if blocked != self.blocked {
            match blocked {
                Some(reason) => tracing::warn!(?reason, "Mac input blocked; dropping input"),
                None => tracing::info!("Mac input unblocked"),
            }
            self.blocked = blocked;
        }
        match blocked {
            Some(InputBlocked::NoPermission) => {
                self.owed |= self.holds();
                self.pen.skip_stroke |= self.pen.contact.is_some();
                false
            }
            Some(InputBlocked::ScreenLocked) => {
                self.pen.skip_stroke |= self.pen.contact.is_some();
                self.release(injector);
                false
            }
            None => {
                if self.owed {
                    self.release(injector);
                }
                true
            }
        }
    }

    /// Whether a key, button or the pen is down or in range: something to
    /// release if the session ends or input is blocked.
    pub fn holds(&self) -> bool {
        self.caps_key
            || self.pen.in_range
            || !(self.keys.is_empty() && self.held_modifiers.is_empty() && self.buttons.is_empty())
    }

    /// Convert and post one event's intents onto `target`. Late input, and
    /// input with no display to land on, only releases what is held, where
    /// it was last seen.
    pub fn deliver(
        &mut self,
        intents: &[InputIntent],
        target: Option<MacTarget>,
        late: bool,
        now: Instant,
        injector: &mut dyn MacInjector,
    ) {
        if !self.check(injector) {
            for intent in intents {
                self.note_dropped(*intent);
            }
            return;
        }
        let mut events = Vec::new();
        // A lost lift cannot leave a pen and a middle drag down together.
        // A late handoff can still release what the previous tool held.
        if intents.iter().any(|intent| {
            matches!(
                intent,
                InputIntent::ButtonDown {
                    button: Button::Middle,
                    ..
                } | InputIntent::ButtonUp {
                    button: Button::Middle,
                    ..
                }
            )
        }) {
            self.end_pen(&mut events);
        } else if matches!(intents.first(), Some(InputIntent::Pen(_)))
            && self.buttons.contains(&Button::Middle)
        {
            let at = self.pointer.unwrap_or(Point { x: 0.0, y: 0.0 });
            self.release_button(Button::Middle, at, &mut events);
        }
        match target {
            Some(target) if !late => {
                self.follow_display(target, &mut events);
                for intent in intents {
                    let layout = || injector.layout();
                    self.convert(*intent, target, now, &layout, &mut events);
                }
            }
            _ => {
                for intent in intents {
                    self.release_only(*intent, &mut events);
                }
            }
        }
        for event in &events {
            injector.post(event);
        }
    }

    /// The right button, pressed and let go at `at`. Whether the press was
    /// posted. The Pencil's menu was open, so its tip is up: if word of that
    /// was lost, the pen leaves first. Held keys and buttons stay.
    pub fn right_click(
        &mut self,
        at: NormPoint,
        target: Option<MacTarget>,
        now: Instant,
        injector: &mut dyn MacInjector,
    ) -> bool {
        if !self.check(injector) {
            return false;
        }
        let Some(target) = target else {
            return false;
        };
        let mut events = Vec::new();
        // What still arrives of that stroke must not press again.
        self.pen.skip_stroke |= self.pen.contact.is_some();
        self.end_pen(&mut events);
        self.follow_display(target, &mut events);
        // Even if the click fails, the old stroke and display are finished.
        for event in events.drain(..) {
            injector.post(&event);
        }
        if self.buttons.contains(&Button::Right) {
            return false;
        }
        let before = (self.pointer, self.clicks);
        for intent in right_click(at) {
            self.convert(intent, target, now, &|| None, &mut events);
        }
        if injector.post_click(&events) {
            true
        } else {
            (self.pointer, self.clicks) = before;
            false
        }
    }

    /// Input lands on `target` from here on. A press on the display shown
    /// before must not be dragged onto this one.
    fn follow_display(&mut self, target: MacTarget, out: &mut Vec<MacEvent>) {
        if self.display.replace(target.display_id) != Some(target.display_id) {
            self.pen.skip_stroke |= self.pen.contact.is_some();
            self.release_pointer(out);
        }
    }

    /// Release everything held when the session ends, expires or is
    /// superseded. Caps Lock stays as the user left it.
    pub fn reset(&mut self, injector: &mut dyn MacInjector) {
        if self.check(injector) {
            self.release(injector);
        }
        self.pen.skip_stroke = false;
        self.high_surrogate = None;
        self.scroll_rest = (0.0, 0.0);
        self.clicks = ClickCounter::default();
    }

    /// Post what lifts every key, button and the pen.
    fn release(&mut self, injector: &mut dyn MacInjector) {
        self.owed = false;
        for event in self.releases() {
            injector.post(&event);
        }
    }

    /// A stroke that started while nothing could be posted stays dropped to
    /// its end, instead of starting in the middle.
    fn note_dropped(&mut self, intent: InputIntent) {
        self.high_surrogate = None;
        if let InputIntent::Pen(pen) = intent {
            self.pen.skip_stroke = matches!(pen.phase, PenPhase::Down | PenPhase::Move);
        }
    }

    /// The part of an intent that lifts something held.
    fn release_only(&mut self, intent: InputIntent, out: &mut Vec<MacEvent>) {
        match intent {
            InputIntent::ButtonUp { button, .. } => {
                let at = self.pointer.unwrap_or(Point { x: 0.0, y: 0.0 });
                self.release_button(button, at, out);
            }
            InputIntent::Key {
                usage,
                down: false,
                typed,
            } => {
                if typed {
                    self.release_typed(usage, out);
                } else {
                    self.key(usage, false, out);
                }
            }
            InputIntent::Pen(pen) => match pen.phase {
                PenPhase::Up | PenPhase::Cancel | PenPhase::Forget | PenPhase::Leave => {
                    self.pen.skip_stroke = false;
                    self.end_pen(out);
                }
                PenPhase::Down | PenPhase::Move if self.pen.contact.is_none() => {
                    self.pen.skip_stroke = true;
                }
                _ => {}
            },
            _ => {}
        }
    }

    fn release_button(&mut self, button: Button, at: Point, out: &mut Vec<MacEvent>) {
        if self.buttons.remove(&button) {
            out.push(MacEvent::MouseUp {
                button,
                at,
                clicks: self.clicks.release(),
                flags: self.held_flags(),
            });
        }
    }

    /// Lift the pen and every button where they last were.
    fn release_pointer(&mut self, out: &mut Vec<MacEvent>) {
        self.end_pen(out);
        let at = self.pointer.unwrap_or(Point { x: 0.0, y: 0.0 });
        for button in self.buttons.clone() {
            self.release_button(button, at, out);
        }
    }

    fn releases(&mut self) -> Vec<MacEvent> {
        let mut events = Vec::new();
        self.release_pointer(&mut events);
        self.typed.clear();
        for kvk in std::mem::take(&mut self.keys) {
            events.push(MacEvent::Key {
                kvk,
                down: false,
                flags: self.modifiers.flags_for(kvk),
            });
        }
        for kvk in std::mem::take(&mut self.held_modifiers) {
            self.modifiers.update(kvk, false);
            events.push(MacEvent::FlagsChanged {
                kvk,
                down: false,
                flags: self.modifiers.flags_for(kvk),
            });
        }
        if std::mem::take(&mut self.caps_key) {
            events.push(MacEvent::FlagsChanged {
                kvk: KVK_CAPS_LOCK,
                down: false,
                flags: self.modifiers.flags_for(KVK_CAPS_LOCK),
            });
        }
        self.modifiers.clear();
        self.high_surrogate = None;
        events
    }

    fn convert(
        &mut self,
        intent: InputIntent,
        target: MacTarget,
        now: Instant,
        layout: &dyn Fn() -> Option<Arc<KeyLayout>>,
        out: &mut Vec<MacEvent>,
    ) {
        match intent {
            InputIntent::PointerMove { at } => self.move_pointer(target.point(at), out),
            InputIntent::ButtonDown { button, at } => {
                let at = target.point(at);
                self.pointer = Some(at);
                let clicks = self.clicks.press(button, at, now);
                self.buttons.insert(button);
                out.push(MacEvent::MouseDown {
                    button,
                    at,
                    clicks,
                    flags: self.held_flags(),
                });
            }
            InputIntent::ButtonUp { button, at } => {
                let at = target.point(at);
                self.pointer = Some(at);
                self.release_button(button, at, out);
            }
            InputIntent::Scroll { at, dx, dy } => {
                self.move_pointer(target.point(at), out);
                let mut points = |pixels: i16, rest: fn(&mut (f64, f64)) -> &mut f64| {
                    let rest = rest(&mut self.scroll_rest);
                    *rest += f64::from(pixels) * target.scale;
                    let whole = rest.trunc();
                    *rest -= whole;
                    whole as i32
                };
                let (dx, dy) = (
                    points(dx, |rest| &mut rest.0),
                    points(dy, |rest| &mut rest.1),
                );
                if dx != 0 || dy != 0 {
                    // The wire follows Windows: positive dy away from the
                    // user (scroll up) and positive dx scrolls right.
                    // CGEvent's wheel 2 is positive to the left.
                    out.push(MacEvent::ScrollPixels {
                        dx: -dx,
                        dy,
                        flags: self.held_flags(),
                    });
                }
            }
            InputIntent::Key { usage, down, typed } => match (typed, down) {
                (true, true) => self.press_typed(usage, layout().as_deref(), out),
                (true, false) => self.release_typed(usage, out),
                (false, down) => self.key(usage, down, out),
            },
            InputIntent::Text(unit) => self.text(unit, out),
            InputIntent::Pen(pen) => self.pen(pen, target, now, out),
        }
    }

    /// A key edge. The release of a key that isn't held posts nothing: its
    /// press was dropped, or a lock released it already.
    fn key(&mut self, usage: u16, down: bool, out: &mut Vec<MacEvent>) {
        let Some(kvk) = hid_to_kvk(usage) else {
            return;
        };
        let modifier = kvk == KVK_CAPS_LOCK || keys::modifier_flag(kvk).is_some();
        let changed = match (kvk, modifier, down) {
            (KVK_CAPS_LOCK, _, _) => std::mem::replace(&mut self.caps_key, down) != down,
            (_, true, true) => self.held_modifiers.insert(kvk),
            (_, true, false) => self.held_modifiers.remove(&kvk),
            (_, false, true) => {
                self.keys.insert(kvk);
                true
            }
            (_, false, false) => self.keys.remove(&kvk),
        };
        if !changed {
            return;
        }
        self.modifiers.update(kvk, down);
        let flags = self.modifiers.flags_for(kvk);
        out.push(if modifier {
            MacEvent::FlagsChanged { kvk, down, flags }
        } else {
            MacEvent::Key { kvk, down, flags }
        });
    }

    /// The key that types on this layout what `usage` types on a US keyboard.
    /// If none does, it is the one in the same place, but never a letter for
    /// a sign: Cmd+` must not close a window where W sits there.
    fn typed_key(&self, usage: u16, layout: Option<&KeyLayout>) -> Option<TypedKey> {
        let held = self.held_flags();
        let command = held & keys::FLAG_COMMAND != 0;
        let us = TypedKey {
            kvk: hid_to_kvk(usage)?,
            shift: None,
        };
        let Some((layout, character)) =
            layout.zip(us_character(usage, held & keys::FLAG_SHIFT != 0))
        else {
            return Some(us);
        };
        match layout.shortcut(character, command) {
            Some((kvk, shift)) => Some(TypedKey { kvk, shift }),
            None if !character.is_ascii_alphabetic() && layout.is_letter(us.kvk, command) => None,
            None => Some(us),
        }
    }

    /// A shortcut's key from the on-screen keyboard goes down.
    fn press_typed(&mut self, usage: u16, layout: Option<&KeyLayout>, out: &mut Vec<MacEvent>) {
        let Some(key) = self.typed_key(usage, layout) else {
            return;
        };
        if keys::modifier_flag(key.kvk).is_some() || key.kvk == KVK_CAPS_LOCK {
            return; // They type nothing.
        }
        if self.typed.get(&usage).is_some_and(|before| *before != key) {
            // Its release was lost, and the layout changed since.
            self.release_typed(usage, out);
        }
        self.typed.insert(usage, key);
        self.keys.insert(key.kvk);
        out.push(self.typed_event(key, true));
    }

    fn release_typed(&mut self, usage: u16, out: &mut Vec<MacEvent>) {
        if let Some(key) = self.typed.remove(&usage) {
            if self.keys.remove(&key.kvk) {
                out.push(self.typed_event(key, false));
            }
        }
    }

    fn typed_event(&self, key: TypedKey, down: bool) -> MacEvent {
        let flags = self.modifiers.flags_for(key.kvk);
        MacEvent::Key {
            kvk: key.kvk,
            down,
            flags: match key.shift {
                Some(shift) => keys::with_shift(flags, shift),
                None => flags,
            },
        }
    }

    /// The modifiers a pointer event carries.
    fn held_flags(&self) -> u64 {
        self.modifiers.flags_for(0)
    }

    fn move_pointer(&mut self, at: Point, out: &mut Vec<MacEvent>) {
        self.pointer = Some(at);
        let flags = self.held_flags();
        out.push(match self.buttons.first() {
            Some(&button) => MacEvent::MouseDragged { button, at, flags },
            None => MacEvent::MouseMoved { at, flags },
        });
    }

    /// The wire sends one UTF-16 unit per event. A high surrogate waits for
    /// its low half; a half without its partner is dropped, never posted.
    fn text(&mut self, unit: u16, out: &mut Vec<MacEvent>) {
        let pending = self.high_surrogate.take();
        match unit {
            0xd800..=0xdbff => {
                if pending.is_some() {
                    tracing::debug!("Dropped an unpaired high surrogate");
                }
                self.high_surrogate = Some(unit);
            }
            0xdc00..=0xdfff => match pending {
                Some(high) => out.push(MacEvent::Text {
                    units: vec![high, unit],
                }),
                None => tracing::debug!("Dropped an unpaired low surrogate"),
            },
            _ => out.push(MacEvent::Text { units: vec![unit] }),
        }
    }

    /// A tablet session: proximity in, then tablet-point mouse events with
    /// pressure, then proximity out. Each stroke ends out of proximity, so
    /// a Pencil that never hovers (the Duo, older iPads) does not leave the
    /// Mac thinking a pen is still in range; a hovering one comes straight
    /// back in.
    fn pen(&mut self, pen: PenIntent, target: MacTarget, now: Instant, out: &mut Vec<MacEvent>) {
        match pen.phase {
            // The rest of a stroke whose start was dropped.
            PenPhase::Move if self.pen.skip_stroke => return,
            _ => self.pen.skip_stroke = false,
        }
        let at = target.point(pen.at);
        let pressure = f64::from(pen.pressure_x1000) / 1000.0;
        let tilt = (tilt_unit(pen.tilt_x), tilt_unit(pen.tilt_y));
        self.pointer = Some(at);
        match pen.phase {
            PenPhase::Hover => {
                if self.pen.contact.is_some() {
                    // The up was lost: lift where the tip is.
                    self.end_pen(out);
                }
                self.enter_range(at, out);
                out.push(MacEvent::Pen {
                    stroke: PenStroke::Hover,
                    at,
                    pressure: 0.0,
                    tilt,
                    clicks: 0,
                    flags: self.held_flags(),
                });
            }
            // A lost down recovers at the first sample of the stroke.
            PenPhase::Down | PenPhase::Move if self.pen.contact.is_none() => {
                self.enter_range(at, out);
                self.pen.contact = Some((at, tilt));
                out.push(MacEvent::Pen {
                    stroke: PenStroke::Down,
                    at,
                    pressure,
                    tilt,
                    clicks: self.clicks.press(Button::Left, at, now),
                    flags: self.held_flags(),
                });
            }
            PenPhase::Down => {
                // A new stroke while the old one is down: its up was lost.
                self.end_pen(out);
                self.pen(pen, target, now, out);
            }
            PenPhase::Move => {
                self.pen.contact = Some((at, tilt));
                out.push(MacEvent::Pen {
                    stroke: PenStroke::Drag,
                    at,
                    pressure,
                    tilt,
                    clicks: 0,
                    flags: self.held_flags(),
                });
            }
            PenPhase::Up => {
                if let Some((_, tilt)) = self.pen.contact {
                    self.pen.contact = Some((at, tilt));
                    self.end_pen(out);
                }
            }
            PenPhase::Cancel | PenPhase::Forget | PenPhase::Leave => self.end_pen(out),
        }
    }

    fn enter_range(&mut self, at: Point, out: &mut Vec<MacEvent>) {
        if !self.pen.in_range {
            self.pen.in_range = true;
            out.push(MacEvent::TabletProximity { enter: true, at });
        }
    }

    /// Lift a down tip where it last was, then leave proximity.
    fn end_pen(&mut self, out: &mut Vec<MacEvent>) {
        let mut at = self.pointer;
        if let Some((last, tilt)) = self.pen.contact.take() {
            at = Some(last);
            out.push(MacEvent::Pen {
                stroke: PenStroke::Up,
                at: last,
                pressure: 0.0,
                tilt,
                clicks: self.clicks.release(),
                flags: self.held_flags(),
            });
        }
        if std::mem::take(&mut self.pen.in_range) {
            out.push(MacEvent::TabletProximity {
                enter: false,
                at: at.unwrap_or(Point { x: 0.0, y: 0.0 }),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::neutral::resolve_intents;
    use crate::input::{
        KIND_HOVER, KIND_KEY, KIND_PENCIL, KIND_SCROLL, KIND_TEXT, KIND_TOUCH, PHASE_BEGAN,
        PHASE_CANCELLED, PHASE_ENDED, PHASE_MOVED,
    };
    use eternal_wire::v2::control::{InputEvent, KEY_TYPED};
    use keys::{FLAG_ALPHA_SHIFT, FLAG_COMMAND, FLAG_SHIFT};

    #[derive(Default)]
    struct Recorder {
        events: Vec<MacEvent>,
        blocked: Option<InputBlocked>,
        layout: Option<Arc<KeyLayout>>,
    }

    impl MacInjector for Recorder {
        fn blocked(&self) -> Option<InputBlocked> {
            self.blocked
        }
        fn layout(&self) -> Option<Arc<KeyLayout>> {
            self.layout.clone()
        }
        fn post(&mut self, event: &MacEvent) {
            self.events.push(event.clone());
        }
    }

    impl Recorder {
        fn take(&mut self) -> Vec<MacEvent> {
            std::mem::take(&mut self.events)
        }
    }

    /// The Duo inner screen at @2x, right of a 3440-pt main display.
    const VIRTUAL: MacTarget = MacTarget {
        display_id: 7,
        bounds: DisplayBounds {
            x: 3440.0,
            y: 250.0,
            width: 1335.0,
            height: 939.0,
        },
        scale: 0.5,
    };

    fn event(kind: u8, phase: u8, x: u16, y: u16) -> InputEvent {
        InputEvent {
            input_ver: 1,
            kind,
            phase,
            buttons: 1,
            event_id: 1,
            x_norm: x,
            y_norm: y,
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

    fn pen(phase: u8, buttons: u8, x: u16, pressure: u16) -> InputEvent {
        let mut e = event(KIND_PENCIL, phase, x, 32_768);
        e.input_ver = 2;
        e.buttons = buttons;
        e.pressure_x1000 = pressure;
        e.tilt_x = 30;
        e.tilt_y = -90;
        e
    }

    struct Session {
        input: MacInput,
        out: Recorder,
        now: Instant,
    }

    impl Session {
        fn new() -> Self {
            Self {
                input: MacInput::default(),
                out: Recorder::default(),
                now: Instant::now(),
            }
        }

        fn send(&mut self, e: &InputEvent) -> Vec<MacEvent> {
            self.input.deliver(
                &resolve_intents(e),
                Some(VIRTUAL),
                false,
                self.now,
                &mut self.out,
            );
            self.out.take()
        }

        fn key(&mut self, usage: u16, down: bool) -> Vec<MacEvent> {
            let mut e = event(KIND_KEY, if down { PHASE_BEGAN } else { PHASE_ENDED }, 0, 0);
            e.keycode = usage;
            self.send(&e)
        }

        /// A key of a shortcut from the on-screen keyboard.
        fn typed(&mut self, usage: u16, down: bool) -> Vec<MacEvent> {
            let mut e = event(KIND_KEY, if down { PHASE_BEGAN } else { PHASE_ENDED }, 0, 0);
            e.keycode = usage;
            e.modifiers = KEY_TYPED;
            self.send(&e)
        }
    }

    fn inside(at: Point) -> bool {
        VIRTUAL.bounds.contains(at.x, at.y)
    }

    #[test]
    fn every_pointer_event_lands_on_the_target_display_in_points() {
        let mut s = Session::new();
        for (x, y) in [
            (0, 0),
            (65_535, 0),
            (0, 65_535),
            (65_535, 65_535),
            (32_768, 1),
        ] {
            for phase in [PHASE_BEGAN, PHASE_MOVED, PHASE_ENDED] {
                for event in s.send(&event(KIND_TOUCH, phase, x, y)) {
                    let at = match event {
                        MacEvent::MouseMoved { at, .. }
                        | MacEvent::MouseDragged { at, .. }
                        | MacEvent::MouseDown { at, .. }
                        | MacEvent::MouseUp { at, .. } => at,
                        other => panic!("unexpected {other:?}"),
                    };
                    assert!(inside(at), "({x},{y}) -> {at:?}");
                }
            }
        }
        // Full scale stays on the virtual display, short of whatever is to
        // its right, and is in points (1335 wide), not pixels (2670).
        let [MacEvent::MouseMoved { at, .. }] =
            s.send(&event(KIND_HOVER, PHASE_MOVED, 65_535, 0))[..]
        else {
            panic!()
        };
        assert!(at.x < 3440.0 + 1335.0 && at.x > 3440.0 + 1334.9, "{at:?}");
    }

    #[test]
    fn a_tap_is_move_down_up_and_a_second_tap_double_clicks() {
        let mut s = Session::new();
        let down = s.send(&event(KIND_TOUCH, PHASE_BEGAN, 100, 100));
        let at = VIRTUAL.point(NormPoint { x: 100, y: 100 });
        assert_eq!(
            down,
            [
                MacEvent::MouseMoved { at, flags: 0 },
                MacEvent::MouseDown {
                    button: Button::Left,
                    at,
                    clicks: 1,
                    flags: 0
                }
            ]
        );
        let moved = s.send(&event(KIND_TOUCH, PHASE_MOVED, 101, 100));
        assert!(matches!(
            moved[..],
            [MacEvent::MouseDragged {
                button: Button::Left,
                ..
            }]
        ));
        s.send(&event(KIND_TOUCH, PHASE_ENDED, 100, 100));
        s.now += Duration::from_millis(200);
        let again = s.send(&event(KIND_TOUCH, PHASE_BEGAN, 100, 100));
        assert!(matches!(again[1], MacEvent::MouseDown { clicks: 2, .. }));
        assert!(matches!(
            s.send(&event(KIND_TOUCH, PHASE_ENDED, 100, 100))[1],
            MacEvent::MouseUp { clicks: 2, .. }
        ));
        // Too late, or too far: a fresh single click.
        s.now += Duration::from_millis(600);
        assert!(matches!(
            s.send(&event(KIND_TOUCH, PHASE_BEGAN, 100, 100))[1],
            MacEvent::MouseDown { clicks: 1, .. }
        ));
        s.send(&event(KIND_TOUCH, PHASE_ENDED, 100, 100));
        assert!(matches!(
            s.send(&event(KIND_TOUCH, PHASE_BEGAN, 9_000, 100))[1],
            MacEvent::MouseDown { clicks: 1, .. }
        ));
    }

    #[test]
    fn right_and_middle_buttons_and_a_stray_release() {
        let mut s = Session::new();
        let mut e = event(KIND_TOUCH, PHASE_BEGAN, 5, 5);
        e.buttons = 0b10;
        assert!(matches!(
            s.send(&e)[1],
            MacEvent::MouseDown {
                button: Button::Right,
                ..
            }
        ));
        e.buttons = 0b100;
        e.phase = PHASE_ENDED;
        // Middle was never pressed: only the move goes out.
        assert!(matches!(s.send(&e)[..], [MacEvent::MouseDragged { .. }]));
    }

    #[test]
    fn scroll_moves_first_and_converts_horizontal_sign() {
        let mut s = Session::new();
        let mut e = event(KIND_SCROLL, PHASE_MOVED, 0, 0);
        e.scroll_dy = -40;
        e.scroll_dx = 10;
        let out = s.send(&e);
        assert!(matches!(out[0], MacEvent::MouseMoved { .. }));
        // Points, at two captured pixels each.
        assert_eq!(
            out[1],
            MacEvent::ScrollPixels {
                dx: -5,
                dy: -20,
                flags: 0
            }
        );
        e.scroll_dx = 0;
        e.scroll_dy = 0;
        assert_eq!(s.send(&e).len(), 1);
    }

    #[test]
    fn keys_carry_modifier_flags_and_modifiers_are_flags_changed() {
        let mut s = Session::new();
        let command = hid_to_kvk(0xe3).unwrap();
        let c = hid_to_kvk(0x06).unwrap();
        assert_eq!(
            s.key(0xe3, true),
            [MacEvent::FlagsChanged {
                kvk: command,
                down: true,
                flags: FLAG_COMMAND | 0x8
            }]
        );
        assert_eq!(
            s.key(0x06, true),
            [MacEvent::Key {
                kvk: c,
                down: true,
                flags: FLAG_COMMAND | 0x8
            }]
        );
        s.key(0x06, false);
        assert_eq!(
            s.key(0xe3, false),
            [MacEvent::FlagsChanged {
                kvk: command,
                down: false,
                flags: 0
            }]
        );
        // A release of a key that isn't held posts nothing.
        assert!(s.key(0x06, false).is_empty());
        assert!(s.key(0xe3, false).is_empty());
        // Unknown usages post nothing.
        assert!(s.key(0x66, true).is_empty());
        // Caps Lock toggles on its press.
        s.key(0x39, true);
        s.key(0x39, false);
        assert!(matches!(
            s.key(0x04, true)[..],
            [MacEvent::Key { flags, .. }] if flags == FLAG_ALPHA_SHIFT
        ));
    }

    #[test]
    fn text_joins_surrogate_pairs_and_drops_orphans() {
        let mut s = Session::new();
        let mut type_unit = |unit: u16| {
            let mut e = event(KIND_TEXT, PHASE_BEGAN, 0, 0);
            e.keycode = unit;
            s.send(&e)
        };
        assert_eq!(type_unit(0xe9), [MacEvent::Text { units: vec![0xe9] }]);
        assert!(type_unit(0xd83d).is_empty());
        assert_eq!(
            type_unit(0xde00),
            [MacEvent::Text {
                units: vec![0xd83d, 0xde00]
            }]
        );
        // A lone low half, then a high half followed by plain text.
        assert!(type_unit(0xde00).is_empty());
        assert!(type_unit(0xd83d).is_empty());
        assert_eq!(type_unit(0x41), [MacEvent::Text { units: vec![0x41] }]);
        // Two highs in a row keep only the second.
        type_unit(0xd83c);
        type_unit(0xd83d);
        assert_eq!(
            type_unit(0xdc4d),
            [MacEvent::Text {
                units: vec![0xd83d, 0xdc4d]
            }]
        );
    }

    #[test]
    fn a_pen_stroke_enters_proximity_draws_with_pressure_and_leaves() {
        let mut s = Session::new();
        let hover = s.send(&pen(PHASE_MOVED, 0, 100, 0));
        assert!(matches!(
            hover[..],
            [
                MacEvent::TabletProximity { enter: true, .. },
                MacEvent::Pen {
                    stroke: PenStroke::Hover,
                    ..
                }
            ]
        ));
        let down = s.send(&pen(PHASE_BEGAN, 1, 200, 750));
        let [MacEvent::Pen {
            stroke: PenStroke::Down,
            at,
            pressure,
            tilt,
            clicks: 1,
            flags: 0,
        }] = down[..]
        else {
            panic!("{down:?}")
        };
        assert!(inside(at));
        assert_eq!((pressure, tilt), (0.75, (0.5, -1.0)));
        assert!(matches!(
            s.send(&pen(PHASE_MOVED, 1, 300, 1000))[..],
            [MacEvent::Pen {
                stroke: PenStroke::Drag,
                pressure: 1.0,
                ..
            }]
        ));
        let up = s.send(&pen(PHASE_ENDED, 1, 300, 0));
        assert!(matches!(
            up[..],
            [
                MacEvent::Pen {
                    stroke: PenStroke::Up,
                    pressure: 0.0,
                    ..
                },
                MacEvent::TabletProximity { enter: false, .. }
            ]
        ));
        // A replayed up after the stroke posts nothing.
        assert!(s.send(&pen(PHASE_ENDED, 1, 300, 0)).is_empty());
        // A Pencil that never hovers starts its next stroke in proximity.
        assert!(matches!(
            s.send(&pen(PHASE_BEGAN, 1, 300, 500))[..],
            [
                MacEvent::TabletProximity { enter: true, .. },
                MacEvent::Pen {
                    stroke: PenStroke::Down,
                    ..
                }
            ]
        ));
    }

    #[test]
    fn lost_pen_edges_recover() {
        let mut s = Session::new();
        // A lost down: the first move starts the stroke.
        assert!(matches!(
            s.send(&pen(PHASE_MOVED, 1, 10, 400))[..],
            [
                MacEvent::TabletProximity { enter: true, .. },
                MacEvent::Pen {
                    stroke: PenStroke::Down,
                    ..
                }
            ]
        ));
        // A lost up: the next down ends the old stroke where it was first.
        let first = VIRTUAL.point(NormPoint { x: 10, y: 32_768 });
        let out = s.send(&pen(PHASE_BEGAN, 1, 900, 400));
        assert!(matches!(
            out[..],
            [
                MacEvent::Pen { stroke: PenStroke::Up, at, .. },
                MacEvent::TabletProximity { enter: false, .. },
                MacEvent::TabletProximity { enter: true, .. },
                MacEvent::Pen { stroke: PenStroke::Down, .. },
            ] if at == first
        ));
        // Hover after a lost up lifts first.
        assert!(matches!(
            s.send(&pen(PHASE_MOVED, 0, 900, 0))[..],
            [
                MacEvent::Pen {
                    stroke: PenStroke::Up,
                    ..
                },
                MacEvent::TabletProximity { enter: false, .. },
                MacEvent::TabletProximity { enter: true, .. },
                MacEvent::Pen {
                    stroke: PenStroke::Hover,
                    ..
                },
            ]
        ));
        // Leaving range ends proximity once.
        assert!(matches!(
            s.send(&pen(PHASE_ENDED, 0, 900, 0))[..],
            [MacEvent::TabletProximity { enter: false, .. }]
        ));
        assert!(s.send(&pen(PHASE_CANCELLED, 0, 900, 0)).is_empty());
    }

    /// The flags of each event, by kind.
    fn pointer_flags(events: &[MacEvent]) -> Vec<u64> {
        events
            .iter()
            .filter_map(|event| match *event {
                MacEvent::MouseMoved { flags, .. }
                | MacEvent::MouseDragged { flags, .. }
                | MacEvent::MouseDown { flags, .. }
                | MacEvent::MouseUp { flags, .. }
                | MacEvent::ScrollPixels { flags, .. }
                | MacEvent::Pen { flags, .. } => Some(flags),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_held_modifier_counts_for_clicks_drags_scrolling_and_the_pen() {
        for (usage, flag) in [
            (0xe0, keys::FLAG_CONTROL | 0x1),
            (0xe1, FLAG_SHIFT | 0x2),
            (0xe2, keys::FLAG_ALTERNATE | 0x20),
            (0xe3, FLAG_COMMAND | 0x8),
        ] {
            let mut s = Session::new();
            let everything = |s: &mut Session| {
                let mut scroll = event(KIND_SCROLL, PHASE_MOVED, 100, 100);
                scroll.scroll_dy = 40;
                let mut all = Vec::new();
                for e in [
                    event(KIND_HOVER, PHASE_MOVED, 90, 90),
                    event(KIND_TOUCH, PHASE_BEGAN, 100, 100),
                    event(KIND_TOUCH, PHASE_MOVED, 900, 100),
                    event(KIND_TOUCH, PHASE_ENDED, 900, 100),
                    scroll,
                    pen(PHASE_MOVED, 0, 100, 0),
                    pen(PHASE_BEGAN, 1, 100, 500),
                    pen(PHASE_MOVED, 1, 200, 500),
                    pen(PHASE_ENDED, 1, 200, 0),
                ] {
                    all.extend(s.send(&e));
                }
                pointer_flags(&all)
            };
            s.key(usage, true);
            let held = everything(&mut s);
            assert!(held.len() >= 9, "{held:?}");
            assert!(
                held.iter().all(|flags| *flags == flag),
                "{usage:#x}: {held:x?}"
            );
            s.key(usage, false);
            let after = everything(&mut s);
            assert!(after.iter().all(|flags| *flags == 0), "{after:x?}");
        }
    }

    #[test]
    fn reset_releases_everything_held_once() {
        let mut s = Session::new();
        s.key(0xe1, true); // left Shift
        s.key(0x04, true); // A
        s.send(&event(KIND_TOUCH, PHASE_BEGAN, 50, 50));
        s.send(&pen(PHASE_BEGAN, 1, 60, 300));
        s.input.reset(&mut s.out);
        let released = s.out.take();
        let shift = hid_to_kvk(0xe1).unwrap();
        assert_eq!(released.len(), 5, "{released:?}");
        assert!(matches!(
            released[0],
            MacEvent::Pen {
                stroke: PenStroke::Up,
                ..
            }
        ));
        assert!(matches!(
            released[1],
            MacEvent::TabletProximity { enter: false, .. }
        ));
        assert!(matches!(
            released[2],
            MacEvent::MouseUp {
                button: Button::Left,
                ..
            }
        ));
        assert_eq!(
            released[3],
            MacEvent::Key {
                kvk: hid_to_kvk(0x04).unwrap(),
                down: false,
                flags: FLAG_SHIFT | 0x2
            }
        );
        assert_eq!(
            released[4],
            MacEvent::FlagsChanged {
                kvk: shift,
                down: false,
                flags: 0
            }
        );
        s.input.reset(&mut s.out);
        assert!(s.out.take().is_empty());
    }

    #[test]
    fn a_pencil_double_tap_is_a_double_click() {
        let mut s = Session::new();
        let mut downs = Vec::new();
        for x in [200, 300] {
            downs.extend(s.send(&pen(PHASE_BEGAN, 1, x, 500)));
            s.send(&pen(PHASE_ENDED, 1, x, 0));
            s.now += Duration::from_millis(200);
        }
        let clicks: Vec<i64> = downs
            .iter()
            .filter_map(|event| match event {
                MacEvent::Pen {
                    stroke: PenStroke::Down,
                    clicks,
                    ..
                } => Some(*clicks),
                _ => None,
            })
            .collect();
        assert_eq!(clicks, [1, 2]);
    }

    #[test]
    fn a_lock_releases_what_is_held_and_nothing_replays_after() {
        let mut s = Session::new();
        s.key(0xe3, true);
        s.key(0x39, true);
        s.send(&event(KIND_TOUCH, PHASE_BEGAN, 50, 50));
        s.send(&pen(PHASE_BEGAN, 1, 60, 300));
        s.out.blocked = Some(InputBlocked::ScreenLocked);
        // The next key only finds the lock: what was held goes up.
        let released = s.key(0x06, true);
        assert_eq!(released.len(), 5, "{released:?}");
        assert!(released.iter().all(|event| !matches!(
            event,
            MacEvent::Key { .. } | MacEvent::FlagsChanged { down: true, .. }
        )));
        assert!(!s.input.holds());
        assert!(s.key(0x06, true).is_empty());
        s.input.reset(&mut s.out);
        assert!(s.out.take().is_empty());
        s.out.blocked = None;
        // No Command on the next key, a plain move instead of a drag.
        assert!(matches!(
            s.key(0x06, true)[..],
            [MacEvent::Key { flags, .. }] if flags & FLAG_COMMAND == 0
        ));
        assert!(matches!(
            s.send(&event(KIND_TOUCH, PHASE_MOVED, 60, 60))[..],
            [MacEvent::MouseMoved { .. }]
        ));
    }

    #[test]
    fn a_stroke_cut_by_a_lock_does_not_go_on_after_it() {
        for dropped_sample in [false, true] {
            let mut s = Session::new();
            s.send(&pen(PHASE_BEGAN, 1, 60, 300));
            s.out.blocked = Some(InputBlocked::ScreenLocked);
            assert!(!s.input.check(&mut s.out));
            assert_eq!(s.out.take().len(), 2, "up, and out of range");
            if dropped_sample {
                assert!(s.send(&pen(PHASE_MOVED, 1, 61, 300)).is_empty());
            }
            s.out.blocked = None;
            assert!(s.send(&pen(PHASE_MOVED, 1, 62, 300)).is_empty());
            assert!(s.send(&pen(PHASE_ENDED, 1, 62, 0)).is_empty());
            assert_eq!(s.send(&pen(PHASE_BEGAN, 1, 70, 300)).len(), 2);
        }
    }

    #[test]
    fn releases_are_owed_while_accessibility_is_off() {
        let mut s = Session::new();
        s.key(0xe3, true);
        s.send(&event(KIND_TOUCH, PHASE_BEGAN, 50, 50));
        s.out.blocked = Some(InputBlocked::NoPermission);
        assert!(s.key(0x06, true).is_empty());
        s.input.reset(&mut s.out);
        assert!(s.out.take().is_empty(), "macOS would drop them");
        s.out.blocked = None;
        // Posted before anything new, and once.
        let after = s.key(0x06, true);
        assert!(
            matches!(
                after[..],
                [
                    MacEvent::MouseUp { .. },
                    MacEvent::FlagsChanged { down: false, .. },
                    MacEvent::Key { flags: 0, .. }
                ]
            ),
            "{after:?}"
        );
        assert_eq!(s.key(0x07, true).len(), 1);
    }

    #[test]
    fn tilt_scale_matches_qt() {
        assert_eq!(tilt_unit(60), 1.0);
        assert_eq!(tilt_unit(-90), -1.0);
        assert_eq!(tilt_unit(30), 0.5);
        assert_eq!(tilt_unit(0), 0.0);
    }

    const A: u16 = 0x04;
    const CMD: u16 = 0xe3;
    const LEFT_CMD: u64 = FLAG_COMMAND | 0x0008;
    const LEFT_SHIFT: u64 = FLAG_SHIFT | 0x0002;

    #[test]
    fn a_shortcut_from_the_on_screen_keyboard_follows_the_layout_and_a_hardware_key_does_not() {
        let mut s = Session::new();
        s.out.layout = Some(Arc::new(layout::tests::french()));
        s.key(CMD, true);
        for (typed, kvk) in [(true, 0x0c), (false, 0x00)] {
            for down in [true, false] {
                let events = if typed {
                    s.typed(A, down)
                } else {
                    s.key(A, down)
                };
                let flags = LEFT_CMD;
                assert_eq!(events, [MacEvent::Key { kvk, down, flags }]);
            }
        }
        // The layout is looked at for each key.
        s.out.layout = None;
        let us = MacEvent::Key {
            kvk: 0x00,
            down: true,
            flags: LEFT_CMD,
        };
        assert_eq!(s.typed(A, true), [us]);
    }

    #[test]
    fn a_shortcut_lets_go_of_the_key_it_pressed_if_the_layout_changes_in_between() {
        let mut s = Session::new();
        s.key(CMD, true);
        s.out.layout = Some(Arc::new(layout::tests::french()));
        s.typed(A, true);
        s.out.layout = Some(Arc::new(layout::tests::russian()));
        let up = |kvk| MacEvent::Key {
            kvk,
            down: false,
            flags: LEFT_CMD,
        };
        assert_eq!(s.typed(A, false), [up(0x0c)]);
        assert!(s.typed(A, false).is_empty(), "it is up already");

        // Its release was lost: the next press lets go of it first.
        s.typed(A, true);
        s.out.layout = Some(Arc::new(layout::tests::french()));
        let events = s.typed(A, true);
        assert_eq!(events[0], up(0x00));
        assert_eq!(events.len(), 2);
        // And the end of the session lets go of the last one.
        s.input.reset(&mut s.out);
        assert_eq!(s.out.take()[0], up(0x0c));
        assert!(!s.input.holds());
        assert!(s.typed(A, false).is_empty());
    }

    #[test]
    fn a_shortcut_gets_the_shift_its_sign_needs_on_this_layout() {
        let mut s = Session::new();
        s.out.layout = Some(Arc::new(layout::tests::french()));
        s.key(CMD, true);
        let key = |kvk, down, flags| [MacEvent::Key { kvk, down, flags }];
        // `.` needs Shift on a French layout.
        assert_eq!(s.typed(0x37, true), key(0x2b, true, LEFT_CMD | LEFT_SHIFT));
        assert_eq!(
            s.typed(0x37, false),
            key(0x2b, false, LEFT_CMD | LEFT_SHIFT)
        );
        // `"` needs none there; the client holds the one of a US keyboard.
        s.key(0xe1, true);
        assert_eq!(s.typed(0x34, true), key(0x14, true, LEFT_CMD));
        assert_eq!(s.typed(0x34, false), key(0x14, false, LEFT_CMD));
        // Cmd+Shift+A stays that.
        assert_eq!(s.typed(A, true), key(0x0c, true, LEFT_CMD | LEFT_SHIFT));
        assert_eq!(s.typed(A, false), key(0x0c, false, LEFT_CMD | LEFT_SHIFT));
        // A key that types nothing keeps its place.
        assert_eq!(s.typed(0x28, true), key(0x24, true, LEFT_CMD | LEFT_SHIFT));
    }

    #[test]
    fn a_sign_no_key_types_never_becomes_a_letter() {
        let mut s = Session::new();
        // Like a Turkish F layout: W where a US keyboard has the grave.
        s.out.layout = Some(Arc::new(KeyLayout::new(|kvk, _| {
            Some(if kvk == 0x32 { 'w' } else { '.' })
        })));
        s.key(CMD, true);
        assert!(s.typed(0x35, true).is_empty());
        assert!(s.typed(0x35, false).is_empty());
        assert!(s.input.keys.is_empty());
    }

    #[test]
    fn a_shortcut_no_key_types_uses_the_us_position() {
        let mut s = Session::new();
        s.out.layout = Some(Arc::new(layout::tests::russian()));
        s.key(0xe0, true); // Control: no Latin letters then.
        let events = s.typed(A, true);
        assert!(matches!(
            events[..],
            [MacEvent::Key {
                kvk: 0x00,
                down: true,
                ..
            }]
        ));
    }
}
