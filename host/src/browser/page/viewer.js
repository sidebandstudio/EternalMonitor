// Pair, show a screen, then explain how the view ended. Only a saved
// pairing can be tried again without another action from the user.
import {Connection, invitation, screenSize} from './connection.js';
import {Controls} from './input.js';
import {words as w} from './words.js';

const $ = id => document.getElementById(id);
const video = $('display'), player = $('player'), toolbar = $('toolbar');
const code = $('code'), slots = [...$('slots').querySelectorAll('b')];
const SAVED_KEY = 'eternal-monitor.browser.v3';
const STATS_EVERY = 1000;
const TEMPORARY = new Set(['lost', 'offline', 'sleeping', 'powering_off', 'no_answer',
  'timeout', 'reconnect', 'restarting', 'unavailable', 'network_changed']);
let connection, controls, statsTimer, shown, shownCallback, hideTimer, wake;
let saved, retryTimer, attempts = 0, returning = false;
const scan = invitation();
if (!scan.room && !scan.code) {
  try { saved = JSON.parse(localStorage.getItem(SAVED_KEY)) || undefined; } catch { /* Private browsing. */ }
}
for (const element of document.querySelectorAll('[data-word]')) element.textContent = w[element.dataset.word];
for (const element of document.querySelectorAll('[data-label]')) element.setAttribute('aria-label', w[element.dataset.label]);

function save(pairing) {
  saved = pairing;
  try {
    if (pairing) localStorage.setItem(SAVED_KEY, JSON.stringify(pairing));
    else localStorage.removeItem(SAVED_KEY);
  } catch { /* Paired for this visit only. */ }
}

function setup(reason) {
  $('viewer').hidden = true;
  $('setup').hidden = false;
  $('heading').textContent = reason && reason !== 'wrong_code' && reason !== 'code_expired' ? w.ended : saved ? w.saved : w.pair;
  $('status').textContent = reason ? w[reason] || w.lost : saved ? w.savedHint : w.instruction;
  $('pairing').hidden = code.disabled = !!saved;
  $('forget').hidden = !saved;
  $('start').textContent = saved ? w.again : w.connect;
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
  if (connection || saved) return;
  // A pasted code may have spaces, a dash, or Arabic or Persian digits.
  const clean = value.replace(/[٠-٩۰-۹]/g, d => d.charCodeAt(0) & 15).replace(/[^0-9]/g, '').slice(0, 6);
  if (clean !== code.value) code.value = clean;
  digits();
  if (clean.length === 6) $('connect').requestSubmit();
}
code.oninput = () => enter(code.value);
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
$('forget').onclick = () => { cancelRetry(); save(); setup(); code.focus(); };
$('cancel').onclick = () => {
  cancelRetry();
  if (connection) connection.close();
  else setup('left');
};
$('connect').onsubmit = event => {
  event.preventDefault();
  if (!connection) { cancelRetry(); connect(); }
};

function connect() {
  clearTimeout(retryTimer);
  $('start').disabled = $('forget').disabled = code.disabled = true;
  $('cancel').hidden = false;
  for (const option of document.querySelectorAll('.option input')) option.disabled = true;
  $('status').textContent = w.connecting;
  const login = {
    controls: true, code: saved ? '' : code.value, room: scan.room,
    saved: saved?.credential || '', remember: !!saved || $('remember').checked,
    input: $('control').checked, audio: $('sound').checked,
    ...screenSize(screen, devicePixelRatio, $('fast').checked),
  };
  code.value = '';
  digits();
  const started = connection = new Connection({
    ready: message => {
      if (message.saved) save(message.saved);
      cancelRetry();
      returning = !!saved;
      $('status').textContent = w.waiting;
      offerTouch(message.touch);
      if (message.tablet) {
        tablet(message);
        showViewer();
      }
    },
    screen: showScreen,
    notice: message => {
      if (message.touch !== undefined) offerTouch(message.touch);
      if (video.tablet) tablet(message);
      notice([null, w.locked, w.noDisplay, w.graphics, w.graphics, w.restarting, w.windows, w.recording][message.notice]);
    },
    picture: track => {
      if (video.tablet) return;
      video.srcObject = new MediaStream([track]);
      notice();
      showViewer();
      play();
      countShown();
      measure(started);
    },
    sound: track => {
      player.srcObject = new MediaStream([track]);
      player.muted = true;
      $('mute').textContent = w.sound;
      $('mute').hidden = false;
    },
    input: () => {
      controls = new Controls(started, video, $('typing'));
      controls.useTouchscreen($('touch').getAttribute('aria-pressed') === 'true');
      video.classList.add('controlling');
      if (!$('viewer').hidden) video.focus({preventScroll: true});
      $('keyboard').hidden = $('typing').hidden = false;
    },
    interrupted: now => {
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
  connection = controls = undefined;
  if (reason === 'saved_expired' || reason === 'pairing_changed') save();
  setup(reason);
  clearTimeout(statsTimer);
  clearTimeout(hideTimer);
  if (shownCallback !== undefined) video.cancelVideoFrameCallback(shownCallback);
  shownCallback = shown = video.tablet = undefined;
  $('mode').hidden = $('pad').hidden = $('play').hidden = true;
  video.classList.remove('controlling');
  video.srcObject = player.srcObject = null;
  offerTouch(false);
  $('typing').blur();
  $('keyboard').hidden = $('typing').hidden = $('mute').hidden = true;
  $('stats').open = false;
  notice();
  releaseWake();
  leaveFullscreen();
  if (returning && saved && TEMPORARY.has(reason)) {
    $('status').textContent += ' ' + w.retry;
    $('cancel').hidden = false;
    retryTimer = setTimeout(retry, Math.min(30000, 1500 * 2 ** attempts++));
  } else {
    cancelRetry();
    if (saved) $('start').focus();
    else code.focus();
  }
}

function retry() {
  if (returning && saved && !connection && !document.hidden && navigator.onLine !== false) connect();
}
window.addEventListener('online', retry);
window.addEventListener('pagehide', () => { cancelRetry(); connection?.close(); });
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
  if (!text && waiting()) text = w.waiting;
  $('notice').textContent = text || '';
  $('notice').hidden = !text;
}

async function play() {
  const current = connection;
  try { await video.play(); $('play').hidden = true; }
  catch { if (connection === current) $('play').hidden = false; }
}
$('play').onclick = play;

$('mute').onclick = async () => {
  const current = connection;
  player.muted = !player.muted;
  if (!player.muted) {
    try { await player.play(); } catch { player.muted = true; }
    if (connection !== current) return;
    if (!player.muted) current.playsSound = true;
  }
  $('mute').textContent = player.muted ? w.sound : w.mute;
};
function offerTouch(available) {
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
  if ($('tools').hidden || $('viewer').hidden || waiting()) return;
  hideTimer = setTimeout(() => {
    const hovering = matchMedia('(hover: hover)').matches && toolbar.matches(':hover');
    if (!$('stats').open && !hovering && !toolbar.querySelector(':focus-visible')) compact(true);
  }, 3600);
}
function compact(hide) {
  toolbar.classList.toggle('compact', hide);
  $('tools').hidden = hide;
  $('toggle').textContent = hide ? '•••' : '−';
  $('toggle').setAttribute('aria-expanded', String(!hide));
  $('toggle').setAttribute('aria-label', hide ? w.show : w.hide);
  autoHide();
}
$('toggle').onclick = () => compact(!$('tools').hidden);
for (const type of ['pointerleave', 'focusout', 'click']) toolbar.addEventListener(type, autoHide);
video.addEventListener('pointerdown', autoHide);

const fullscreen = () => document.fullscreenElement || document.webkitFullscreenElement;
function showFullscreen() {
  $('fullscreen').textContent = fullscreen() ? w.exit : w.full;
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

async function measure(started, before) {
  let now;
  try { now = await started.stats(); } catch { /* Not every browser has them. */ }
  if (connection !== started) return;
  if (now) now = {...now, shown: shown ?? now.framesRendered};
  showStats(now, before);
  statsTimer = setTimeout(() => measure(started, now), STATS_EVERY);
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

setup();
if (scan.code) {
  // Let the person choose control, sound and remembering before connecting.
  code.value = scan.code;
  scan.code = '';
  $('start').focus();
}
digits();
