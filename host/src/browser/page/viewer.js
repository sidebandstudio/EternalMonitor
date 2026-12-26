// Pair, show a screen, then explain how the view ended. Only a saved
// pairing can be tried again without another action from the user.
import {Connection, invitation, Playback, screenSize} from './connection.js';
import {Controls} from './input.js';
import {words as w, codeDigits} from './words.js';

const $ = id => document.getElementById(id);
const video = $('display'), player = $('player'), toolbar = $('toolbar');
const code = $('code'), slots = [...$('slots').querySelectorAll('b')];
const SAVED_KEY = 'eternal-monitor.browser.v3';
const STATS_EVERY = 1000;
const TEMPORARY = new Set(['lost', 'offline', 'sleeping', 'powering_off', 'no_answer',
  'timeout', 'reconnect', 'restarting', 'unavailable', 'network_changed']);
let connection, controls, shown, shownCallback, hideTimer, wake, stalled;
const defaultLight = navigator.maxTouchPoints > 0 && (navigator.deviceMemory <= 3 || navigator.hardwareConcurrency <= 2);
let rate, retriedPicture = false, connectionNote, noteTimer;
let saved, retryTimer, attempts = 0, returning = false;
let scan = invitation();
function remembered() {
  try { return JSON.parse(localStorage.getItem(SAVED_KEY)) || undefined; } catch { /* Private browsing. */ }
}
if (!scan.room && !scan.code && !scan.typed) saved = remembered();
for (const element of document.querySelectorAll('[data-word]')) element.textContent = w[element.dataset.word];
function label(element, text) {
  element.setAttribute('aria-label', text);
  if (element.tagName === 'BUTTON') element.title = text;
}
for (const element of document.querySelectorAll('[data-label]')) label(element, w[element.dataset.label]);

function save(pairing) {
  saved = pairing;
  if (!pairing) resetChoices();
  try {
    if (pairing) localStorage.setItem(SAVED_KEY, JSON.stringify(pairing));
    else localStorage.removeItem(SAVED_KEY);
  } catch { /* Paired for this visit only. */ }
}

function resetChoices() {
  $('connect').reset();
  $('options').open = false;
  digits();
}

function setup(reason) {
  $('viewer').hidden = true;
  $('setup').hidden = false;
  $('heading').textContent = reason && reason !== 'wrong_code' && reason !== 'code_expired' ? w.ended : saved ? w.saved : w.pair;
  const explanation = reason === 'timeout' ? w.timeout + ' ' + w.no_answer : w[reason];
  $('status').textContent = saved && reason === 'offline' ? w.missing :
    reason ? explanation || w.lost : saved ? w.savedHint : w.instruction;
  const needInvite = !saved && !scan.room && !scan.manual;
  const unsupported = !window.RTCPeerConnection || reason === 'web_rtc' || reason === 'unsupported';
  const blocked = needInvite || unsupported;
  $('pairing').hidden = $('rememberRow').hidden = code.disabled = !!saved || blocked;
  code.setAttribute('aria-invalid', String(reason === 'wrong_code'));
  $('start').hidden = $('options').hidden = $('rememberRow').parentElement.hidden = blocked;
  if (needInvite) {
    const message = reason && !['code_expired', 'left', 'saved_expired'].includes(reason) && explanation;
    $('heading').textContent = reason ? w.code_expired : w.pair;
    $('status').textContent = message || (scan.typed ? w.address : w.invite);
  } else if (unsupported) {
    $('status').textContent = reason === 'unsupported' ? w.unsupported : w.web_rtc;
  }
  $('forget').hidden = !saved;
  if (!blocked) offerConnection();
  $('cancel').hidden = true;
  $('start').disabled = $('forget').disabled = false;
  for (const option of document.querySelectorAll('.option input')) option.disabled = false;
}

function digits() {
  slots.forEach((slot, index) => {
    slot.textContent = code.value[index] || '';
    slot.classList.toggle('active', index === Math.min(5, code.selectionStart ?? code.value.length));
  });
}
function enter(value) {
  if (connection || saved || code.disabled) return;
  code.removeAttribute('aria-invalid');
  const clean = codeDigits(value);
  if (clean !== code.value) code.value = clean;
  digits();
  if (clean.length === 6) $('connect').requestSubmit();
}
// A Japanese or Chinese keyboard composes its digits. Changing the field
// before it is done would throw them away.
code.oninput = event => event.isComposing ? digits() : enter(code.value);
code.oncompositionend = () => enter(code.value);
code.onpaste = event => {
  if (!event.clipboardData) return;
  event.preventDefault();
  enter(event.clipboardData.getData('text'));
};
code.onfocus = code.onkeyup = code.onclick = code.onselect = digits;

function cancelRetry() {
  clearTimeout(retryTimer);
  returning = false;
  attempts = 0;
}
// Advertise only whether this origin's saved PC is in use. The lock
// also covers the time between attempts during a temporary interruption.
const tabs = typeof BroadcastChannel === 'function' ? new BroadcastChannel(SAVED_KEY) : null;
let elsewhere = false, release, claiming = false;
function offerConnection() {
  const name = saved?.computer;
  $('start').textContent = saved && elsewhere ? w.here :
    name ? w.named.replace('{name}', () => '\u2068' + name + '\u2069') : w.connect;
  if (saved && elsewhere) $('status').textContent = w.elsewhere;
}
function otherTab(showing) {
  if (!saved || $('start').hidden || connection || returning || claiming || release || showing === elsewhere) return;
  elsewhere = showing;
  if (!showing) $('status').textContent = w.savedHint;
  offerConnection();
}
if (tabs) tabs.onmessage = ({data}) => {
  if (data === 'query') {
    if (release) tabs.postMessage('showing');
  } else if (data === 'left') {
    otherTab(false);
    // The old tab's lock can still be listed while it is being released.
    // Ask any remaining viewer directly.
    if (saved && !release) tabs.postMessage('query');
  } else otherTab(data === 'showing');
};
function checkTabs() {
  if (!saved || connection || release) return;
  tabs?.postMessage('query');
  navigator.locks?.query().then(({held}) => otherTab(held.some(lock => lock.name === SAVED_KEY))).catch(() => {});
}
function relinquish() {
  claiming = false;
  if (!release) return;
  release();
  release = undefined;
  tabs?.postMessage('left');
}
function claim(start) {
  const request = claiming = {};
  const take = () => new Promise(done => {
    release = done;
    claiming = elsewhere = false;
    tabs?.postMessage('showing');
    start?.();
  });
  const options = elsewhere ? {steal: true} : {ifAvailable: true};
  if (!navigator.locks) { take(); return; }
  navigator.locks.request(SAVED_KEY, options, lock => {
    if (request !== claiming) return;
    if (lock) return take();
    claiming = false;
    otherTab(true);
  }).catch(() => {
    // Browsers may disable Web Locks in private mode. The host still
    // tells the old page when another tab takes over.
    if (request === claiming) take();
  });
}
function syncSaved() {
  if (scan.room) return;
  const current = remembered();
  if (current?.credential === saved?.credential && current?.pass === saved?.pass) return;
  cancelRetry();
  relinquish();
  connection?.close();
  saved = current;
  elsewhere = false;
  resetChoices();
  setup();
  checkTabs();
}
window.addEventListener('storage', event => {
  if (event.key === null || event.key === SAVED_KEY) syncSaved();
});
$('forget').onclick = () => { cancelRetry(); relinquish(); save(); setup(); $('heading').focus(); };
$('cancel').onclick = () => {
  cancelRetry();
  if (connection) connection.close();
  else { relinquish(); resetChoices(); setup('left'); }
};
$('connect').onsubmit = event => {
  event.preventDefault();
  if (connection || claiming || $('start').hidden) return;
  cancelRetry();
  retriedPicture = false;
  rate = {light: defaultLight, wait: 45000};
  if (saved && !release) claim(connect);
  else connect();
};

function connect() {
  clearTimeout(retryTimer);
  $('start').disabled = $('forget').disabled = code.disabled = true;
  $('cancel').hidden = false;
  for (const option of document.querySelectorAll('.option input')) option.disabled = true;
  $('status').textContent = w.connecting;
  const playback = new Playback(rate);
  const {light} = rate;
  let lastStats, lastCheck = -Infinity, pausedByHost = false, interrupted = false;
  const login = {
    named: true, controls: true, recovery: true, restoreRate: true, light, code: saved ? '' : code.value, room: scan.room,
    saved: saved?.credential || '', remember: !!saved || $('remember').checked,
    input: $('control').checked, audio: $('sound').checked,
    ...screenSize(screen, devicePixelRatio, $('fast').checked, light),
  };
  code.value = '';
  digits();
  const started = connection = new Connection({
    // The PC accepts each invitation once, even if the stream cannot start.
    answered: () => { scan.room = ''; },
    ready: message => {
      if (message.saved) {
        save({...message.saved, computer: message.computer});
        if (!release) claim();
      }
      cancelRetry();
      returning = !!saved;
      const readOnly = login.input && message.input === false && !rate.explained;
      connectionNote = [readOnly && w.watchOnly, message.savingFailed && w.saving_failed].filter(Boolean).join(' ');
      $('status').textContent = w.waiting;
      offerTouch(message.touch);
      if (message.tablet) {
        tablet(message);
        showViewer();
        notice();
      }
    },
    screen: showScreen,
    notice: message => {
      pausedByHost = !!message.notice;
      if (message.touch !== undefined) offerTouch(message.touch);
      if (video.tablet) tablet(message);
      notice([null, w.locked, w.noDisplay, w.graphics, w.graphics, w.restarting, w.windows, w.recording][message.notice]);
    },
    picture: track => {
      if (video.tablet) return;
      video.srcObject = new MediaStream([track]);
      showViewer();
      notice();
      play();
      countShown();
    },
    progress: stats => {
      const time = performance.now();
      if (video.tablet || time - lastCheck < STATS_EVERY) return;
      lastCheck = time;
      // Safari may keep decoding while its video element is paused.
      const presented = video.paused ? 0 : shown ?? stats?.framesRendered ??
        (stats?.framesDecoded === undefined ? video.getVideoPlaybackQuality?.().totalVideoFrames : undefined);
      const now = {...stats, shown: presented};
      showStats(now, lastStats);
      lastStats = now;
      const measurable = presented !== undefined || stats?.framesDecoded !== undefined || !video.videoWidth;
      const visible = measurable && !pausedByHost && !interrupted && !document.hidden;
      const state = playback.observe(time, visible, now);
      if (state.stalled !== stalled) {
        stalled = state.stalled;
        if (stalled) {
          if ($('viewer').hidden) $('status').textContent = w.stalled;
          else { notice(w.stalled); compact(false); }
        } else {
          if ($('notice').textContent === w.stalled) notice();
          autoHide();
        }
      }
      $('again').hidden = !state.reconnect;
      if (state.reconnect && $('viewer').hidden) showViewer();
      if (state.reconnect && saved && !retriedPicture && $('play').hidden) {
        retriedPicture = true;
        started.end('reconnect');
      }
      return state;
    },
    sound: track => {
      player.srcObject = new MediaStream([track]);
      $('mute').hidden = false;
      setSound(true);
    },
    input: () => {
      controls = new Controls(started, video, $('typing'));
      controls.useTouchscreen($('touch').getAttribute('aria-pressed') === 'true');
      video.classList.add('controlling');
      if (!$('viewer').hidden) video.focus({preventScroll: true});
      $('keyboard').hidden = $('typing').hidden = false;
    },
    interrupted: now => {
      interrupted = now;
      if (now) controls?.release();
      notice(now && w.interrupted);
    },
    leaving: () => controls?.stop(),
    ended: over,
  });
  orient();
  started.open(login, saved?.pass || '');
}

function over(reason) {
  if (connection?.answered && (reason === 'saved_expired' || reason === 'pairing_changed')) save();
  connection = controls = undefined;
  if (reason === 'code_expired') scan.room = '';
  setup(reason);
  stalled = false;
  clearTimeout(hideTimer);
  clearTimeout(noteTimer);
  noteTimer = connectionNote = undefined;
  if (shownCallback !== undefined) video.cancelVideoFrameCallback(shownCallback);
  shownCallback = shown = video.tablet = undefined;
  $('mode').hidden = $('pad').hidden = $('play').hidden = $('again').hidden = true;
  video.classList.remove('controlling');
  video.srcObject = player.srcObject = null;
  offerTouch(false);
  $('typing').blur();
  $('keyboard').hidden = $('typing').hidden = $('mute').hidden = true;
  extras(false);
  notice();
  releaseWake();
  leaveFullscreen();
  if (returning && saved && TEMPORARY.has(reason)) {
    $('status').textContent += ' ' + w.retry;
    $('cancel').hidden = false;
    retryTimer = setTimeout(retry, Math.min(30000, 1500 * 2 ** attempts++));
  } else {
    cancelRetry();
    relinquish();
    if (!scan.room) resetChoices();
    // On a normal disconnect our own lock may still be winding down.
    if (reason === 'replaced') checkTabs();
    if (saved) $('start').focus();
    else if (code.disabled) $('heading').focus();
    else code.focus();
  }
}

function retry() {
  if (returning && saved && !connection && !document.hidden && navigator.onLine !== false) connect();
}
window.addEventListener('online', retry);
window.addEventListener('pagehide', () => {
  cancelRetry();
  relinquish();
  connection?.close();
  resetChoices();
});
window.addEventListener('pageshow', event => {
  if (event.persisted) { resetChoices(); syncSaved(); setup(); checkTabs(); }
});
for (const type of ['error', 'unhandledrejection']) window.addEventListener(type, () => connection?.end('page_error'));

function showViewer() {
  $('viewer').hidden = false;
  $('setup').hidden = true;
  showFullscreen();
  video.focus({preventScroll: true});
  stayAwake();
}

function tablet(message) {
  video.tablet = {width: message.width, height: message.height};
  $('pad').hidden = false;
}

// A track can arrive well before its first picture. Keep the explanation
// and the way out visible until the browser can actually show a frame.
const waiting = () => video.srcObject && video.readyState < HTMLMediaElement.HAVE_CURRENT_DATA;
video.onloadeddata = () => {
  if ($('notice').textContent === w.waiting) notice();
  autoHide();
};
function notice(text) {
  if (!text && stalled) text = w.stalled;
  if (!text && waiting()) text = w.waiting;
  // An ordinary heartbeat carries no notice. Leave the welcome note in
  // place until its timer ends or there is more important news.
  if (!text && noteTimer !== undefined) return;
  clearTimeout(noteTimer);
  noteTimer = undefined;
  if (!text && connectionNote && !$('viewer').hidden) {
    rate.explained = true;
    text = connectionNote;
    connectionNote = undefined;
    noteTimer = setTimeout(() => {
      noteTimer = undefined;
      notice();
    }, 10000);
  }
  $('notice').textContent = text || '';
  $('notice').hidden = !text;
}

async function play() {
  const current = connection;
  try { await video.play(); $('play').hidden = true; }
  catch { if (connection === current) $('play').hidden = false; }
}
$('play').onclick = play;
video.onpause = () => {
  if (video.srcObject && video.paused && !$('viewer').hidden) $('play').hidden = false;
};
video.onplaying = () => { $('play').hidden = true; };
$('again').onclick = () => {
  if (!connection) return;
  if (!saved) {
    // One-time visits need a fresh invitation from the PC.
    connection.close();
    return;
  }
  rate = {light: defaultLight, wait: 45000};
  retriedPicture = false;
  connection.end('reconnect');
  retry();
};

async function setSound(on) {
  const current = connection;
  player.muted = !on;
  $('mute').textContent = on ? w.mute : w.sound;
  if (!on) return;
  try {
    await player.play();
    if (connection === current && !player.muted) current.playsSound = true;
  } catch {
    if (connection !== current || player.muted) return;
    // Some browsers require a tap after the track arrives.
    player.muted = true;
    $('mute').textContent = w.sound;
    compact(false);
    extras(true);
  }
}
$('mute').onclick = () => setSound(player.muted);
function offerTouch(available) {
  if (available && $('touch').hidden && navigator.maxTouchPoints > 0) {
    $('touch').setAttribute('aria-pressed', 'true');
    controls?.useTouchscreen(true);
  }
  $('touch').hidden = !available;
  if (!available && $('touch').getAttribute('aria-pressed') === 'true') {
    controls?.useTouchscreen(false);
    $('touch').setAttribute('aria-pressed', 'false');
  }
}
$('touch').onclick = () => {
  const on = $('touch').getAttribute('aria-pressed') !== 'true';
  controls?.useTouchscreen(on);
  $('touch').setAttribute('aria-pressed', String(on));
  extras(false);
  video.focus({preventScroll: true});
};
$('keyboard').onclick = () => controls?.showKeyboard();
$('disconnect').onclick = () => connection?.close();

async function stayAwake() {
  if (wake || !navigator.wakeLock || document.hidden || $('viewer').hidden) return;
  const current = connection;
  try {
    const lock = await navigator.wakeLock.request('screen');
    if (connection !== current || document.hidden || wake) await lock.release();
    else {
      wake = lock;
      lock.addEventListener('release', () => { if (wake === lock) wake = undefined; });
    }
  } catch { /* Low battery or a browser setting can prevent it. */ }
}
function releaseWake() {
  wake?.release().catch(() => {});
  wake = undefined;
}
document.addEventListener('visibilitychange', () => {
  if (document.hidden) releaseWake();
  else { stayAwake(); retry(); }
});

function autoHide() {
  clearTimeout(hideTimer);
  if ($('tools').hidden || $('viewer').hidden || waiting() || stalled) return;
  hideTimer = setTimeout(() => {
    const hovering = matchMedia('(hover: hover)').matches && toolbar.matches(':hover');
    if ($('extras').hidden && !hovering && !toolbar.querySelector(':focus-visible')) compact(true);
  }, 3600);
}
function compact(hide) {
  toolbar.classList.toggle('compact', hide);
  $('tools').hidden = hide;
  extras(false);
  $('toggle').setAttribute('aria-expanded', String(!hide));
  label($('toggle'), hide ? w.show : w.hide);
  autoHide();
}
function extras(open) {
  $('extras').hidden = !open;
  $('more').setAttribute('aria-expanded', String(open));
  if (!open) $('stats').open = false;
}
$('toggle').onclick = () => compact(!$('tools').hidden);
$('more').onclick = event => {
  extras($('extras').hidden);
  if (!event.detail && !$('extras').hidden) $('extras').querySelector(':is(button, select):not([hidden]):enabled').focus();
};
$('move').onclick = () => {
  const bottom = toolbar.classList.toggle('bottom');
  $('move').textContent = bottom ? w.top : w.bottom;
  extras(false);
  $('more').focus({preventScroll: true});
};
toolbar.addEventListener('keydown', event => {
  if (event.key !== 'Escape') return;
  if (!$('extras').hidden) { extras(false); $('more').focus(); }
  else { compact(true); video.focus({preventScroll: true}); }
});
for (const type of ['pointerleave', 'focusout', 'click']) toolbar.addEventListener(type, autoHide);
video.addEventListener('pointerdown', event => {
  if (!$('extras').hidden) {
    extras(false);
    event.preventDefault();
    event.stopImmediatePropagation();
    video.focus({preventScroll: true});
  }
  autoHide();
}, true);

const fullscreen = () => document.fullscreenElement || document.webkitFullscreenElement;
function showFullscreen() {
  label($('fullscreen'), fullscreen() ? w.exit : w.full);
  $('fullscreen').classList.toggle('full', !!fullscreen());
  compact(!!fullscreen());
  if (fullscreen() && controls) {
    video.focus({preventScroll: true});
    controls.lockKeyboard();
  } else controls?.unlockKeyboard();
}
async function leaveFullscreen() {
  if (fullscreen()) {
    try { await (document.exitFullscreen || document.webkitExitFullscreen).call(document); }
    catch { /* Already closing. */ }
  }
}
$('fullscreen').onclick = async () => {
  if (fullscreen()) return leaveFullscreen();
  const root = document.documentElement;
  try { await (root.requestFullscreen || root.webkitRequestFullscreen).call(root); }
  catch { notice(w.noFull); }
};
for (const type of ['fullscreenchange', 'webkitfullscreenchange']) document.addEventListener(type, showFullscreen);

function orient() {
  const upright = screen.orientation?.type?.startsWith('portrait')
    ?? (window.orientation === undefined ? screen.height > screen.width : Math.abs(window.orientation) !== 90);
  connection?.screen.orient(upright);
}
screen.orientation?.addEventListener?.('change', orient);
window.addEventListener('orientationchange', orient);
window.addEventListener('resize', orient);

function showScreen(state) {
  const mode = $('mode');
  // Switching to or from the graphics tablet restarts the session.
  // Only a remembered browser can return without a fresh invitation.
  mode.hidden = !(state.can & 2) || (state.mode === 3 && !saved);
  for (const option of mode.options) {
    const offered = state.modes & (1 << option.value);
    option.disabled = option.hidden = !offered || (option.value === '3' && !saved);
  }
  mode.value = String(state.mode);
  mode.disabled = !!(state.busy & 2 || connection.screen.pending);
}
$('mode').onchange = () => {
  connection.screen.choose(Number($('mode').value));
  showScreen(connection.screen.state);
};

// Counts pictures as they reach the screen, where the browser says so.
function countShown() {
  shownCallback = video.requestVideoFrameCallback?.((_, frame) => { shown = frame.presentedFrames; countShown(); });
}

function showStats(now, before) {
  const show = (id, value, unit, digits = 0) => {
    $(id).textContent = Number.isFinite(value) ? value.toFixed(digits) + unit : '—';
  };
  const since = key => now?.[key] - before?.[key];
  const seconds = since('timestamp') / 1000;
  const lost = Math.max(0, since('packetsLost'));
  show('displayed', since('shown') / seconds, ' fps');
  show('decoded', since('framesDecoded') / seconds, ' fps');
  show('bitrate', since('bytesReceived') * 8 / seconds / 1e6, ' Mbps', 1);
  show('loss', 100 * lost / (since('packetsReceived') + lost), '%', 1);
  show('decode', 1000 * since('totalDecodeTime') / since('framesDecoded'), ' ms', 1);
  show('jitter', 1000 * now?.jitter, ' ms', 1);
  show('buffer', 1000 * since('jitterBufferDelay') / since('jitterBufferEmittedCount'), ' ms', 1);
}

function begin() {
  setup();
  if (scan.code) {
    // Let the person choose control, sound and remembering before connecting.
    code.value = scan.code;
    scan.code = '';
    $('start').focus();
  } else if (saved) {
    resetChoices();
    checkTabs();
  }
  digits();
}

// Opening another invitation in this tab may only change the fragment.
window.addEventListener('hashchange', () => {
  const next = invitation();
  if (!next.room && !next.typed) return;
  cancelRetry();
  relinquish();
  connection?.close();
  elsewhere = false;
  saved = undefined;
  scan = next;
  resetChoices();
  begin();
});
begin();
