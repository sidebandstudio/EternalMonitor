// Turns pointer, wheel and keyboard events into the PC's input events:
// [kind, phase, buttons, x, y, pressure, scroll x, scroll y, key, tilt x, tilt y].

const TOUCH = 0, PENCIL = 1, MOUSE = 2, SCROLL = 3, KEY = 4, TEXT = 5, HOVER = 6;
const BEGAN = 0, MOVED = 1, ENDED = 2, CANCELLED = 3;
const FULL = 65535;
// The least time between two moves, and how much may wait before moves do.
const MOVE_EVERY = 8;
const BACKLOG = 256;
// USB keyboard page usages for the positions both hosts understand.
const KEYS = {
  Enter: 40, Escape: 41, Backspace: 42, Tab: 43, Delete: 76,
  Insert: 73, Home: 74, PageUp: 75, End: 77, PageDown: 78,
  ArrowRight: 79, ArrowLeft: 80, ArrowDown: 81, ArrowUp: 82,
  Space: 44, Minus: 45, Equal: 46, BracketLeft: 47, BracketRight: 48, Backslash: 49,
  Semicolon: 51, Quote: 52, Backquote: 53, Comma: 54, Period: 55, Slash: 56, CapsLock: 57,
  PrintScreen: 70, ScrollLock: 71, Pause: 72, NumLock: 83, NumpadDivide: 84,
  NumpadMultiply: 85, NumpadSubtract: 86, NumpadAdd: 87, NumpadEnter: 88,
  NumpadDecimal: 99, IntlBackslash: 100, ContextMenu: 101,
  ControlLeft: 224, ShiftLeft: 225, AltLeft: 226, MetaLeft: 227,
  ControlRight: 228, ShiftRight: 229, AltRight: 230, MetaRight: 231,
};

for (let i = 0; i < 26; i++) KEYS['Key' + String.fromCharCode(65 + i)] = 4 + i;
for (let i = 1; i <= 10; i++) {
  KEYS['Digit' + i % 10] = 29 + i;
  KEYS['Numpad' + i % 10] = 88 + i;
}
for (let i = 1; i <= 12; i++) KEYS['F' + i] = 57 + i;

export class Controls {
  // `connection` takes the events; `video` shows the PC; `typing` is a text
  // field, which brings up a touch keyboard.
  constructor(connection, video, typing) {
    this.connection = connection;
    this.video = video;
    this.typing = typing;
    this.keys = new Set();
    this.fingers = new Map();
    this.contact = 0;
    this.listeners = new AbortController();
    const on = (target, types, handler, options) => types.split(' ').forEach(type =>
      target.addEventListener(type, handler, {signal: this.listeners.signal, ...options}));
    on(video, 'pointerdown pointermove pointerup pointercancel lostpointercapture pointerleave', event => this.pointer(event));
    on(video, 'wheel', event => this.wheel(event), {passive: false});
    on(video, 'keydown keyup', event => this.hardware(event));
    on(video, 'blur', () => this.unlockKeyboard());
    on(video, 'auxclick contextmenu', event => event.preventDefault());
    on(window, 'blur', () => this.release());
    on(document, 'visibilitychange', () => { if (document.hidden) this.release(); });
    on(typing, 'keydown', event => this.key(event));
    on(typing, 'compositionstart', () => {
      this.composing = true;
      this.committed = undefined;
    });
    on(typing, 'compositionend', event => {
      this.composing = false;
      this.commit(event.data || '');
      // Some keyboards repeat the finished text as input in the same edit.
      this.committed = event.data;
      clearTimeout(this.commitTimer);
      this.commitTimer = setTimeout(() => { this.committed = undefined; }, 0);
    });
    on(typing, 'beforeinput', event => {
      if (!this.lineBreak(event)) return;
      event.preventDefault();
      if (!this.enterKey) this.tap(KEYS.Enter);
      this.enterKey = false;
    });
    on(typing, 'input', event => this.text(event));
  }

  stop() {
    this.listeners.abort();
    try {
      this.release();
    } finally {
      clearTimeout(this.commitTimer);
      clearTimeout(this.enterTimer);
      clearTimeout(this.moveTimer);
      clearTimeout(this.holdTimer);
      clearTimeout(this.restTimer);
      this.keys.clear();
      this.unlockKeyboard();
    }
  }

  showKeyboard() {
    this.typing.value = ' ';
    this.typing.focus({preventScroll: true});
    this.typing.setSelectionRange(1, 1);
  }

  emit(kind, phase, {buttons = 0, at = [0, 0], pressure = 0, scroll = [0, 0], key = 0, tilt = [0, 0]} = {}) {
    this.flushMove();
    this.connection.send([kind, phase, buttons, ...at, pressure, ...scroll, key, ...tilt]);
  }

  // A newer move replaces one that has not left. Presses, scrolls and keys
  // are never dropped and never overtake a move.
  move(kind, details) {
    this.pendingMove = () => this.emit(kind, MOVED, details);
    if (!this.moveTimer) this.pace();
  }

  pace() {
    if (this.connection.backlog <= BACKLOG) this.flushMove();
    this.moveTimer = setTimeout(() => {
      this.moveTimer = undefined;
      if (this.pendingMove) this.pace();
    }, MOVE_EVERY);
  }

  flushMove() {
    const move = this.pendingMove;
    this.pendingMove = undefined;
    move?.();
  }

  // Where the event is on the PC's screen. Outside it, nowhere, unless a
  // press that began inside is dragged out.
  position(event, held) {
    const videoWidth = this.video.tablet?.width ?? this.video.videoWidth;
    const videoHeight = this.video.tablet?.height ?? this.video.videoHeight;
    if (!videoWidth || !videoHeight) return;
    const box = this.video.getBoundingClientRect();
    const scale = Math.min(box.width / videoWidth, box.height / videoHeight);
    if (!(scale > 0) || !Number.isFinite(scale)) return;
    const across = (point, start, room, size) => (point - start - (room - size * scale) / 2) / (size * scale);
    const at = [
      across(event.clientX, box.left, box.width, videoWidth),
      across(event.clientY, box.top, box.height, videoHeight),
    ];
    if (!held && at.some(part => part < 0 || part > 1)) return;
    return at.map(part => Math.round(Math.min(1, Math.max(0, part)) * FULL));
  }

  pointer(event) {
    const id = event.pointerId;
    const end = ['pointerup', 'pointercancel', 'lostpointercapture'].includes(event.type);
    const held = this.held;
    if (event.type === 'pointerleave') {
      if (!held && this.hover && event.pointerType === 'pen') this.leavePen();
      return;
    }
    if (end && !this.fingers.has(id) && held?.id !== id) return;
    const at = this.position(event, held?.id === id || this.fingers.has(id));
    if (event.pointerType === 'touch') {
      if (held && held.kind !== TOUCH) return;
      if (this.touchscreen) return this.contactEvent(event, at, end);
      return this.touch(event, at, end);
    }
    if (held && held.id !== id || this.fingers.size) return;
    if (end) {
      if (at && event.type === 'pointerup') held.at = at;
      return this.releasePointer(event.type === 'pointerup' ? ENDED : CANCELLED);
    }
    if (!at) return;
    event.preventDefault();
    const kind = event.pointerType === 'pen' ? PENCIL : MOUSE;
    const details = {
      at,
      pressure: Math.round(Math.min(1, event.pressure || 0) * 1000),
      tilt: [event.tiltX, event.tiltY].map(tilt => Math.round(tilt || 0)),
    };
    if (event.type === 'pointerdown') {
      if (held) return;
      this.capture(event);
      this.hover = undefined;
      this.held = {id, kind, buttons: 0, at};
      if (kind === MOUSE) this.buttons(event.buttons, at);
      else {
        this.held.buttons = 1;
        this.emit(kind, BEGAN, {...details, buttons: 1});
      }
    } else if (held) {
      held.at = at;
      // Pointer events report intermediate button changes as moves.
      if (kind === MOUSE) this.buttons(event.buttons, at);
      this.move(kind, {...details, buttons: held.buttons & 7});
    } else {
      if (kind === PENCIL) this.hover = at;
      this.move(kind === MOUSE ? HOVER : kind, details);
    }
  }

  capture(event) {
    this.video.focus({preventScroll: true});
    this.video.setPointerCapture(event.pointerId);
  }

  // Windows' input relay uses one button per event. Back and forward
  // have keyboard equivalents on the PC.
  buttons(next, at, release = ENDED) {
    const was = this.held.buttons;
    for (const buttons of [1, 2, 4]) {
      if ((was ^ next) & buttons) this.emit(MOUSE, next & buttons ? BEGAN : release, {at, buttons});
    }
    for (const [mask, arrow] of [[8, KEYS.ArrowLeft], [16, KEYS.ArrowRight]]) {
      if (next & ~was & mask) {
        const alt = this.keys.has(KEYS.AltLeft) || this.keys.has(KEYS.AltRight);
        if (!alt) this.emit(KEY, BEGAN, {key: KEYS.AltLeft});
        this.tap(arrow);
        if (!alt) this.emit(KEY, ENDED, {key: KEYS.AltLeft});
      }
    }
    this.held.buttons = next;
  }

  useTouchscreen(on) {
    if (this.touchscreen === on) return;
    this.release();
    this.touchscreen = on;
  }

  // One snapshot of every contact. The input channel is reliable and
  // ordered, so a lift only needs to travel once. Windows also needs to
  // hear from a resting finger at least every half second.
  sendContacts() {
    clearTimeout(this.restTimer);
    this.connection.send([[...this.fingers.values()]]);
    if (this.fingers.size) this.restTimer = setTimeout(() => this.sendContacts(), 100);
  }

  contactEvent(event, at, end) {
    const id = event.pointerId;
    const finger = this.fingers.get(id);
    if (end) {
      this.flushMove();
      finger[1] = event.type === 'pointerup' ? 1 : 2;
      if (at && finger[1] === 1) [finger[2], finger[3]] = at;
      this.sendContacts();
      this.fingers.delete(id);
      if (!this.fingers.size) clearTimeout(this.restTimer);
      return;
    }
    if (!at || !finger && event.type !== 'pointerdown') return;
    event.preventDefault();
    const box = this.video.getBoundingClientRect();
    const width = Math.min(box.width, box.height * this.video.videoWidth / this.video.videoHeight);
    const radius = event.width > 1 ? Math.min(FULL, Math.round(event.width / width * FULL / 2)) : 0;
    if (!finger) {
      if (this.fingers.size >= 10) return;
      this.flushMove();
      this.capture(event);
      const contacts = [...this.fingers.values()].map(f => f[0]);
      while (contacts.includes(this.contact & 255)) this.contact++;
      this.fingers.set(id, [this.contact++ & 255, 0, ...at, radius]);
      this.sendContacts();
    } else {
      this.fingers.set(id, [finger[0], 0, ...at, radius]);
      this.pendingMove = () => this.sendContacts();
      if (!this.moveTimer) this.pace();
    }
  }

  touch(event, at, end) {
    const id = event.pointerId;
    const previous = this.fingers.get(id);
    if (end) {
      clearTimeout(this.holdTimer);
      this.fingers.delete(id);
      if (this.held?.id === id) {
        if (at && event.type === 'pointerup') this.held.at = at;
        this.releasePointer(event.type === 'pointerup' ? ENDED : CANCELLED);
      } else if (this.tapStart && event.type === 'pointerup') {
        this.click(this.tapStart.at, 1);
      }
      this.tapStart = undefined;
      return;
    }
    if (!at || !previous && event.type !== 'pointerdown') return;
    event.preventDefault();
    const point = {x: event.clientX, y: event.clientY, at};
    this.fingers.set(id, point);
    if (!previous) {
      this.capture(event);
      clearTimeout(this.holdTimer);
      if (this.fingers.size > 1) {
        this.tapStart = undefined;
        this.releasePointer(CANCELLED);
        this.remainder = [0, 0];
        if (this.fingers.size > 2) this.suppressed = true;
      } else {
        this.suppressed = false;
        this.tapStart = point;
        this.holdTimer = setTimeout(() => {
          this.tapStart = undefined;
          this.held = {id, kind: TOUCH, buttons: 2, at};
          this.emit(TOUCH, BEGAN, this.held);
        }, 500);
      }
      return;
    }
    if (this.suppressed) return;
    if (this.fingers.size === 2) {
      const scroll = [previous.x - point.x, point.y - previous.y].map((delta, i) => {
        const pixels = delta / 2 + this.remainder[i];
        this.remainder[i] = pixels - Math.round(pixels);
        return Math.max(-1200, Math.min(1200, Math.round(pixels)));
      });
      if (scroll.some(Boolean)) this.emit(SCROLL, MOVED, {at, scroll});
      return;
    }
    const start = this.tapStart;
    if (start && Math.hypot(point.x - start.x, point.y - start.y) >= 6) {
      clearTimeout(this.holdTimer);
      this.tapStart = undefined;
      this.held = {id, kind: TOUCH, buttons: 1, at: start.at};
      this.emit(TOUCH, BEGAN, this.held);
    }
    if (this.held) {
      this.held.at = at;
      this.move(TOUCH, {at, buttons: this.held.buttons});
    }
  }

  click(at, buttons) {
    this.emit(TOUCH, BEGAN, {at, buttons});
    this.emit(TOUCH, ENDED, {at, buttons});
  }

  leavePen() {
    if (this.hover) this.emit(PENCIL, ENDED, {at: this.hover});
    this.hover = undefined;
  }

  releasePointer(phase) {
    const held = this.held;
    if (held?.kind === MOUSE) this.buttons(0, held.at, phase);
    else if (held) this.emit(held.kind, phase, held);
    this.held = undefined;
  }

  releaseKeys() {
    for (const key of [...this.keys].reverse()) this.emit(KEY, CANCELLED, {key});
    this.keys.clear();
  }

  release() {
    // Ending control can precede pointerup, including navigation with a
    // button down. Firefox can keep routing the next tab's click here.
    const captures = new Set(this.fingers.keys());
    if (this.held) captures.add(this.held.id);
    for (const id of captures) {
      try {
        if (this.video.hasPointerCapture(id)) this.video.releasePointerCapture(id);
      } catch {
        // A pointer can disappear as the page closes. Still let go on the PC.
      }
    }
    clearTimeout(this.holdTimer);
    this.tapStart = undefined;
    if (this.touchscreen && this.fingers.size) {
      this.pendingMove = undefined;
      for (const finger of this.fingers.values()) finger[1] = 2;
      this.sendContacts();
      clearTimeout(this.restTimer);
    }
    this.fingers.clear();
    this.releasePointer(CANCELLED);
    this.leavePen();
    this.releaseKeys();
    this.pendingMove = undefined;
  }

  hardware(event) {
    // Leave a way back to the toolbar even with a keyboard lock.
    if (event.code === 'Escape' || event.code === 'Tab' && !this.locked) {
      this.releaseKeys();
      if (event.code === 'Escape') document.getElementById('toggle').focus();
      return;
    }
    const key = KEYS[event.code];
    if (!Number.isInteger(key)) return;
    // An IME can start after a physical press. Its release still belongs to the PC.
    if (event.isComposing && (event.type !== 'keyup' || !this.keys.has(key))) return;
    event.preventDefault();
    if (event.type === 'keydown') {
      this.keys.add(key);
      this.emit(KEY, BEGAN, {key});
    } else if (this.keys.delete(key)) {
      this.emit(KEY, ENDED, {key});
    }
  }

  async lockKeyboard() {
    if (!navigator.keyboard?.lock) return;
    try {
      await navigator.keyboard.lock(Object.keys(KEYS).filter(code => code !== 'Escape'));
      this.locked = true;
      if (this.listeners.signal.aborted || !document.fullscreenElement) this.unlockKeyboard();
    } catch { /* Reserved keys stay with the browser. */ }
  }

  unlockKeyboard() {
    if (this.locked) navigator.keyboard.unlock();
    this.locked = false;
    this.releaseKeys();
  }

  wheel(event) {
    const at = this.position(event);
    if (!at) return;
    event.preventDefault();
    const pixels = delta => Math.round(Math.max(-1200, Math.min(1200, delta * [1, 16, 400][event.deltaMode]))) || 0;
    this.emit(SCROLL, MOVED, {at, scroll: [pixels(event.deltaX), pixels(-event.deltaY)]});
  }

  key(event) {
    if (event.key === 'Tab') return;
    if (event.key === 'Escape') {
      this.video.focus({preventScroll: true});
      return;
    }
    const key = KEYS[event.key];
    if (!Number.isInteger(key) || key > 82 || event.isComposing) return;
    event.preventDefault();
    this.tap(key);
    if (key === KEYS.Enter) {
      this.enterKey = true;
      clearTimeout(this.enterTimer);
      this.enterTimer = setTimeout(() => { this.enterKey = false; }, 0);
    }
  }

  lineBreak(event) {
    return !this.composing && !event.isComposing &&
      (event.inputType === 'insertParagraph' || event.inputType === 'insertLineBreak');
  }

  tap(key) {
    this.emit(KEY, BEGAN, {key});
    this.emit(KEY, ENDED, {key});
  }

  // The field always holds one space, so a touch keyboard has something to
  // delete.
  text(event) {
    if (this.composing || event.isComposing) return;
    const text = this.typing.value.replace(/^ /, '');
    if (event.inputType === 'deleteContentBackward') this.tap(KEYS.Backspace);
    this.commit(this.lineBreak(event) || text === this.committed ? '' : text);
    this.committed = undefined;
  }

  commit(text) {
    for (let i = 0; i < text.length; i++) this.emit(TEXT, BEGAN, {key: text.charCodeAt(i)});
    this.typing.value = ' ';
    this.typing.setSelectionRange(1, 1);
  }
}
