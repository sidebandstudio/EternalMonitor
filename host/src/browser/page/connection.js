// One WebRTC connection to the PC, from the offer to the goodbye. It knows
// nothing of the page: what happens arrives through the callbacks it is given.

const LOGIN_LIMIT = 20000;
// A connection that drops for a moment can come back by itself.
const INTERRUPTED_LIMIT = 6000;
// How often the PC hears that this page still shows the picture.
const WORD_EVERY = 1000;

export class Connection {
  // `events`: ready({saved}), picture(track), sound(track), input(open),
  // interrupted(true or false), ended(reason). A reason is one of the PC's
  // codes, or "lost", "timeout", "unsupported", "crowded", "offline" or
  // "left". Nothing comes after it.
  constructor(events) {
    this.events = events;
    this.over = false;
    this.ready = false;
    this.timers = new Set();
  }

  // `login`: {code, saved, remember, input, audio, width, height}.
  async open(login) {
    try {
      const peer = this.peer = new RTCPeerConnection({iceServers: []});
      this.session = peer.createDataChannel('session');
      this.session.onopen = () => this.session.send(JSON.stringify(login));
      this.session.onmessage = event => this.heard(JSON.parse(event.data));
      this.session.onclose = () => this.end('lost');
      if (login.input) {
        this.input = peer.createDataChannel('input');
        this.input.onopen = () => this.showInput();
        this.input.onclose = () => this.end('lost');
      }
      this.tracks = {};
      const video = peer.addTransceiver('video', {direction: 'recvonly'});
      preferH264(video);
      showAtOnce(video.receiver);
      if (login.audio) peer.addTransceiver('audio', {direction: 'recvonly'});
      peer.ontrack = event => { this.tracks[event.track.kind] = event.track; this.showTracks(); };
      peer.onconnectionstatechange = () => this.changed(peer.connectionState);

      await peer.setLocalDescription(await peer.createOffer());
      // The offer goes without this browser's addresses, which can take
      // seconds to list: the PC learns the one it needs from the first packet.
      const response = await fetch('/offer', {
        method: 'POST',
        headers: {'Content-Type': 'application/json'},
        body: JSON.stringify({sdp: peer.localDescription.sdp}),
      });
      if (!response.ok) return this.end({406: 'unsupported', 503: 'crowded'}[response.status] || 'bad_request');
      this.loginTimer = this.after(LOGIN_LIMIT, () => this.end('timeout'));
      if (!this.over) await peer.setRemoteDescription(await response.json());
    } catch (error) {
      console.error(error);
      this.end('offline');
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

  async stats() {
    const report = await this.peer.getStats();
    return [...report.values()].find(stat => stat.type === 'inbound-rtp' && stat.kind === 'video');
  }

  heard(message) {
    if (this.over) return;
    if (message.error || message.ended) return this.end(message.error || message.ended);
    if (!message.ready || this.ready) return;
    this.ready = true;
    clearTimeout(this.loginTimer);
    this.events.ready({saved: message.saved});
    this.showTracks();
    this.showInput();
    this.sayWord();
  }

  showTracks() {
    if (!this.ready || this.over) return;
    if (this.tracks.video) this.events.picture(this.tracks.video);
    if (this.tracks.audio) this.events.sound(this.tracks.audio);
    this.tracks = {};
  }

  showInput() {
    if (this.ready && !this.over && this.input?.readyState === 'open') this.events.input(true);
  }

  async sayWord() {
    let decoded = 0;
    try { decoded = (await this.stats())?.framesDecoded ?? 0; } catch { /* Without stats it still counts as a word. */ }
    if (this.over) return;
    if (this.session.readyState === 'open') this.session.send(JSON.stringify({time: clock(), decoded}));
    this.after(WORD_EVERY, () => this.sayWord());
  }

  changed(state) {
    if (this.over) return;
    clearTimeout(this.interruptedTimer);
    if (state === 'failed' || state === 'closed') return this.end('lost');
    if (state === 'disconnected') this.interruptedTimer = this.after(INTERRUPTED_LIMIT, () => this.end('lost'));
    if (this.ready) this.events.interrupted(state === 'disconnected');
  }

  after(delay, act) {
    const timer = setTimeout(() => { this.timers.delete(timer); act(); }, delay);
    this.timers.add(timer);
    return timer;
  }

  end(reason) {
    if (this.over) return;
    this.over = true;
    this.timers.forEach(clearTimeout);
    this.peer?.close();
    this.events.ended(reason);
  }
}

// Milliseconds on one clock, for input and words alike.
const clock = () => Math.round(performance.now());

function preferH264(transceiver) {
  const codecs = RTCRtpReceiver.getCapabilities?.('video')?.codecs
    .filter(codec => /^video\/(h264|rtx)$/i.test(codec.mimeType));
  if (codecs?.length) transceiver.setCodecPreferences?.(codecs);
}

function showAtOnce(receiver) {
  try {
    if ('jitterBufferTarget' in receiver) receiver.jitterBufferTarget = 0;
    else if ('playoutDelayHint' in receiver) receiver.playoutDelayHint = 0;
  } catch { /* The browser keeps its own buffer. */ }
}
