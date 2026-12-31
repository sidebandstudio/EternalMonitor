// One WebRTC connection to the PC, from the offer to the goodbye. It knows
// nothing of the page: what happens arrives through the callbacks it is given.

import {exchange, invitation} from './door.js';
export {invitation};

const OFFER_LIMIT = 30000;
const LOGIN_LIMIT = 20000;
// A connection that drops for a moment can come back by itself.
const INTERRUPTED_LIMIT = 6000;
// How often the PC hears that this page still shows the picture, and how.
const WORD_EVERY = 500;

export class Connection {
  // `events`: ready({saved, input}), picture(track), sound(track), input(),
  // interrupted(true or false), leaving(), the last moment to send input, and
  // ended(reason). A reason is one of the PC's codes, or "lost", "timeout",
  // "unsupported", "crowded", "offline", "page_error" or "left". Nothing
  // comes after it.
  constructor(events) {
    this.events = events;
    this.screen = new Screen();
    this.over = false;
    this.ready = false;
    // The page has played the PC's sound, which may then fall silent there.
    this.playsSound = false;
    this.timers = new Set();
    this.offer = new AbortController();
  }

  // `login`: {code, saved, remember, input, audio, width, height}. `pass` is
  // from an earlier login, or empty.
  async open(login, pass) {
    if (!window.RTCPeerConnection) return this.end('web_rtc');
    try {
      const peer = this.peer = new window.RTCPeerConnection({iceServers: []});
      this.session = this.channel('session');
      this.session.onmessage = this.guard(event => this.heard(JSON.parse(event.data)));
      if (login.input) {
        this.input = this.channel('input');
        this.input.onopen = this.guard(() => this.showInput());
      }
      this.tracks = {};
      const video = peer.addTransceiver('video', {direction: 'recvonly'});
      if (!preferH264(video)) return this.end('unsupported');
      showAtOnce(video.receiver);
      if (login.audio) peer.addTransceiver('audio', {direction: 'recvonly'});
      peer.ontrack = this.guard(event => { this.tracks[event.track.kind] = event.track; this.showTracks(); });
      peer.onconnectionstatechange = this.guard(() => this.changed(peer.connectionState));

      await peer.setLocalDescription(await peer.createOffer());
      if (this.over) return;
      // The offer goes without this browser's addresses, which can take
      // seconds to list: the PC learns the one it needs from the first packet.
      const late = this.after(OFFER_LIMIT, () => this.end('timeout'));
      const {answer, login: greeting} = await exchange(peer.localDescription.sdp, {...login, pass}, this.offer.signal);
      this.session.onopen = this.guard(() => this.session.send(JSON.stringify(greeting)));
      clearTimeout(late);
      if (this.over) return;
      this.answered = true;
      this.events.answered?.();
      this.loginTimer = this.after(LOGIN_LIMIT, () => this.end('timeout'));
      await peer.setRemoteDescription(answer);
    } catch (error) {
      if (this.over) return;
      this.end(typeof error?.code === 'string' ? error.code : 'offline');
    }
  }

  close() { this.end('left'); }

  // Sends one input event. False when it did not go.
  send(event) {
    if (!this.ready || this.input?.readyState !== 'open') return false;
    this.input.send(JSON.stringify([...event, clock()]));
    return true;
  }

  // Bytes of input that have not left yet.
  get backlog() { return this.input?.bufferedAmount ?? 0; }

  // The video's statistics, with the round trip in `roundTrip`.
  async stats() {
    const all = [...(await this.peer.getStats()).values()];
    const video = all.find(stat => stat.type === 'inbound-rtp' && stat.kind === 'video');
    const pair = all.find(stat => stat.type === 'candidate-pair' && stat.nominated && stat.currentRoundTripTime !== undefined);
    return video && {...video, roundTrip: pair?.currentRoundTripTime};
  }

  channel(label) {
    const channel = this.peer.createDataChannel(label);
    channel.onclose = channel.onerror = () => this.end('lost');
    return channel;
  }

  heard(message) {
    if (this.over) return;
    if (message.error || message.ended) return this.end(message.error || message.ended);
    if (this.ready && message.screen) {
      this.screen.update(message.screen);
      this.events.screen(message.screen);
    }
    if (this.ready && message.notice !== undefined) this.events.notice(message);
    if (!message.ready || this.ready) return;
    this.ready = true;
    if (message.input === false) this.input = undefined;
    this.recovery = message.recovery === true;
    this.restoreRate = message.restoreRate === true;
    clearTimeout(this.loginTimer);
    this.events.ready(message);
    this.showTracks();
    this.showInput();
    this.sayWord().catch(() => this.end('page_error'));
  }

  showTracks() {
    if (!this.ready || this.over) return;
    if (this.tracks.video) this.events.picture(this.tracks.video);
    if (this.tracks.audio) this.events.sound(this.tracks.audio);
    this.tracks = {};
  }

  showInput() {
    if (this.ready && !this.over && this.input?.readyState === 'open') this.events.input();
  }

  async sayWord() {
    let stats;
    try { stats = await this.stats(); } catch { /* Without statistics it still counts as a word. */ }
    if (this.over) return;
    const advice = this.events.progress?.(stats);
    if (this.over) return;
    const word = {time: clock(), video: counts(stats), sound: this.playsSound, screen: this.screen.pending};
    if (this.recovery && advice?.refresh) word.refresh = true;
    if (this.recovery && advice?.reduceRate) word.reduceRate = true;
    if (this.restoreRate && advice?.restoreRate) word.restoreRate = true;
    if (this.session.readyState === 'open') this.session.send(JSON.stringify(word));
    this.after(WORD_EVERY, () => this.sayWord().catch(() => this.end('page_error')));
  }

  changed(state) {
    if (this.over) return;
    clearTimeout(this.interruptedTimer);
    if (state === 'failed' || state === 'closed') return this.end('lost');
    if (state === 'disconnected') this.interruptedTimer = this.after(INTERRUPTED_LIMIT, () => this.end('lost'));
    if (this.ready) this.events.interrupted(state === 'disconnected');
  }

  // What goes wrong in a callback ends the connection, not just the callback.
  guard(act) {
    return event => { try { act(event); } catch { this.end('page_error'); } };
  }

  after(delay, act) {
    const timer = setTimeout(() => { this.timers.delete(timer); this.guard(act)(); }, delay);
    this.timers.add(timer);
    return timer;
  }

  end(reason) {
    if (this.over) return;
    this.over = true;
    this.timers.forEach(clearTimeout);
    this.offer.abort();
    try { this.events.leaving(); } catch { /* Still close the peer. */ }
    this.peer?.close();
    this.events.ended(reason);
  }
}

// Milliseconds on one clock, for input and words alike.
const clock = () => Math.round(performance.now());

// What the PC wants to know of them, in whole numbers.
const counts = stats => stats && {
  received: stats.packetsReceived || 0,
  lost: stats.packetsLost || 0,
  repaired: stats.retransmittedPacketsReceived || 0,
  nacks: stats.nackCount || 0,
  decoded: stats.framesDecoded || 0,
  jitter_us: Math.round((stats.jitter || 0) * 1e6),
  rtt_us: Math.round((stats.roundTrip || 0) * 1e6),
  fps_x10: Math.round((stats.framesPerSecond || 0) * 10),
};

function preferH264(transceiver) {
  const codecs = window.RTCRtpReceiver?.getCapabilities?.('video')?.codecs;
  // Without this API the PC still checks the offer. Some Linux browsers
  // list RTX even when they have no H.264 decoder. An RTX-only list throws.
  if (!codecs) return true;
  if (!codecs.some(codec => /^video\/h264$/i.test(codec.mimeType))) return false;
  transceiver.setCodecPreferences?.(codecs.filter(codec => /^video\/(h264|rtx)$/i.test(codec.mimeType)));
  return true;
}

function showAtOnce(receiver) {
  try {
    if ('jitterBufferTarget' in receiver) receiver.jitterBufferTarget = 0;
    else if ('playoutDelayHint' in receiver) receiver.playoutDelayHint = 0;
  } catch { /* The browser keeps its own buffer. */ }
}

// Observe presented pictures, not currentTime (it can advance on a frozen track).
export class Playback {
  constructor(rate = {light: false, wait: 45000}) {
    this.rate = rate;
  }

  observe(time, visible, stats) {
    const before = this.before;
    const frames = stats.shown ?? stats.framesDecoded;
    const advanced = frames > this.frames;
    if (!visible || !before || frames !== this.frames) {
      this.changed = time;
      this.requested = false;
    }
    this.before = visible ? stats : undefined;
    this.frames = frames;
    const stalled = visible && time - this.changed >= 3000;
    const refresh = stalled && !this.requested;
    this.requested = stalled;

    const delta = key => stats[key] - before?.[key];
    const decoded = delta('framesDecoded');
    const slow = decoded >= 10 && (delta('totalDecodeTime') > decoded * .020 ||
      (delta('framesDropped') > decoded / 4 && !delta('packetsLost')));
    this.slow = visible && slow ? (this.slow || 0) + 1 : 0;
    const rate = this.rate;
    const reduceRate = !rate.light && (refresh || this.slow === 3);
    // A hidden tab, a gap between samples or a stationary picture cannot
    // tell us that the browser could keep up with the original rate.
    if (!visible || !before || !advanced || slow || delta('packetsLost') > 0 ||
        time - this.sample > 2500) this.steady = undefined;
    else this.steady ??= time;
    this.sample = time;
    const restoreRate = rate.light && time - this.steady >= rate.wait;
    if (reduceRate) rate.light = true;
    if (restoreRate) {
      rate.light = false;
      rate.wait = Math.min(rate.wait * 2, 300000);
    }
    return {stalled, refresh, reduceRate, restoreRate,
      reconnect: stalled && time - this.changed >= 8000};
  }
}

// The panel in physical pixels. Keep its shape at either limit.
export function screenSize(panel, ratio, fast, light = false) {
  const longest = Math.max(panel.width, panel.height);
  const shortest = Math.min(panel.width, panel.height);
  const limit = light ? 720 : fast ? 1080 : 0;
  const scale = limit ? Math.min(ratio, limit * 16 / 9 / longest, limit / shortest) : Math.min(ratio, 8192 / longest);
  const pixels = side => Math.max(320, 2 * Math.round(side * scale / 2));
  return {width: pixels(panel.width), height: pixels(panel.height)};
}

// ScreenState and Wish use the same numbers as the native controls. Only
// follow a turn on entering Second screen or when the device itself turns.
// A later change on the PC stays until the next turn.
export class Screen {
  number = 0;

  choose(mode) {
    if (this.pending || !(this.state?.can & 2) || !(this.state.modes & (1 << mode))) return;
    this.pending = {number: ++this.number, mode};
  }

  orient(upright) {
    const turn = upright ? 2 : 1;
    if (this.turn === turn) return;
    this.turn = turn;
    this.changed = true;
    this.follow();
  }

  update(state) {
    if (this.pending && state.handled >= this.pending.number) this.pending = undefined;
    if (this.state?.mode !== state.mode || !(this.state?.can & 8)) this.changed = true;
    this.state = state;
    this.follow();
  }

  follow() {
    const state = this.state;
    if (!this.changed || this.pending || !this.turn || state?.mode !== 1 || !(state.can & 8) || state.busy & 10) return;
    this.changed = false;
    if (this.turn !== state.turn) this.pending = {number: ++this.number, turn: this.turn};
  }
}
