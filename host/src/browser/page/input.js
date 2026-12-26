// Turns pointer, wheel and keyboard events into the PC's input events:
// [kind, phase, buttons, x, y, pressure, scroll x, scroll y, key, tilt x, tilt y].

const TOUCH = 0, PENCIL = 1, MOUSE = 2, SCROLL = 3, KEY = 4, TEXT = 5, HOVER = 6;
const BEGAN = 0, MOVED = 1, ENDED = 2, CANCELLED = 3;
const FULL = 65535;
// Buttons as the PC numbers them: left, right, middle.
const BUTTONS = {0: 1, 2: 2, 1: 4};
// The least time between two moves, and how much may wait before moves do.
const MOVE_EVERY = 8;
const BACKLOG = 256;
// Keys with no text of their own, as USB HID usages.
const KEYS = {
  Enter: 40, Escape: 41, Backspace: 42, Tab: 43, Delete: 76,
  Insert: 73, Home: 74, PageUp: 75, End: 77, PageDown: 78,
  ArrowRight: 79, ArrowLeft: 80, ArrowDown: 81, ArrowUp: 82,
};

export class Controls {
  // `connection` takes the events; `video` shows the PC; `typing` is a text
  // field, which brings up a touch keyboard.
  constructor(connection, video, typing) {
    this.connection = connection;
    this.video = video;
    this.typing = typing;
    this.listeners = new AbortController();
    const on = (target, types, handler, options) => types.split(' ').forEach(type =>
      target.addEventListener(type, handler, {signal: this.listeners.signal, ...options}));
    on(video, 'pointerdown pointermove pointerup pointercancel lostpointercapture', event => this.pointer(event));
    on(video, 'wheel', event => this.wheel(event), {passive: false});
    on(video, 'contextmenu', event => event.preventDefault());
    on(window, 'blur', () => this.release(CANCELLED));
    on(document, 'visibilitychange', () => { if (document.hidden) this.release(CANCELLED); });
    on(typing, 'keydown', event => this.key(event));
    on(typing, 'input', event => this.text(event));
  }

  stop() {
    this.release(CANCELLED);
    clearTimeout(this.moveTimer);
    this.listeners.abort();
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
    const held = this.held;
    if (held && held.id !== event.pointerId) return;
    const at = this.position(event, !!held);
    if (event.type === 'pointerup' || event.type === 'pointercancel' || event.type === 'lostpointercapture') {
      if (held && at) held.at = at;
      return this.release(event.type === 'pointerup' ? ENDED : CANCELLED);
    }
    if (!at) return;
    const kind = {pen: PENCIL, touch: TOUCH}[event.pointerType] ?? MOUSE;
    const details = {
      at,
      pressure: Math.round(Math.min(1, event.pressure || 0) * 1000),
      tilt: [event.tiltX, event.tiltY].map(tilt => Math.round(tilt || 0)),
    };
    event.preventDefault();
    if (event.type === 'pointerdown') {
      const buttons = kind === MOUSE ? BUTTONS[event.button] : 1;
      if (held || !buttons) return;
      this.video.setPointerCapture(event.pointerId);
      this.held = {id: event.pointerId, kind, buttons, at};
      this.emit(kind, BEGAN, {...details, buttons});
    } else if (held) {
      held.at = at;
      this.move(kind, {...details, buttons: held.buttons});
    } else if (kind !== TOUCH) {
      this.move(kind === MOUSE ? HOVER : kind, details);
    }
  }

  release(phase) {
    const held = this.held;
    this.held = undefined;
    if (held) this.emit(held.kind, phase, held);
  }

  wheel(event) {
    const at = this.position(event);
    if (!at) return;
    event.preventDefault();
    const pixels = delta => Math.round(Math.max(-1200, Math.min(1200, delta * [1, 16, 400][event.deltaMode]))) || 0;
    this.emit(SCROLL, MOVED, {at, scroll: [pixels(event.deltaX), pixels(-event.deltaY)]});
  }

  key(event) {
    const key = KEYS[event.key];
    if (!key || event.isComposing) return;
    event.preventDefault();
    this.tap(key);
  }

  tap(key) {
    this.emit(KEY, BEGAN, {key});
    this.emit(KEY, ENDED, {key});
  }

  // The field always holds one space, so a touch keyboard has something to
  // delete.
  text(event) {
    if (event.isComposing) return;
    if (event.inputType === 'deleteContentBackward') this.tap(KEYS.Backspace);
    else {
      const text = this.typing.value.replace(/^ /, '');
      for (let i = 0; i < text.length; i++) this.emit(TEXT, BEGAN, {key: text.charCodeAt(i)});
    }
    this.typing.value = ' ';
    this.typing.setSelectionRange(1, 1);
  }
}
