// The page: its form, the picture, the toolbar and the words for what happens.
// It finds everything by id and shows or hides it with `hidden`, so the layout
// is the stylesheet's alone.

import {Connection, screenSize} from './connection.js';
import {Controls} from './input.js';

const SAVED_KEY = 'eternal-monitor.browser.v2';
const STATS_EVERY = 1000;


const WORDS = {
  bad_request: 'The PC could not use this connection. Reload the page and try again.',
  wrong_code: 'That code is not right. Enter the one your PC shows now.',
  saved_expired: 'This saved pairing no longer works. Enter the code your PC shows.',
  pairing_off: 'Turn on pairing in EternalMonitor on the PC. A browser needs it.',
  rate_limited: 'Too many wrong codes. Wait a little, then try again.',
  busy: 'Another device is viewing this PC. Disconnect it first.',
  disconnected: 'The PC disconnected this browser.',
  stopped: 'Streaming is stopped on the PC. Start it there, then connect again.',
  restarting: 'The PC is restarting its stream. Try again in a moment.',
  failed: 'The PC could not start its stream. Check EternalMonitor there.',
  no_answer: 'EternalMonitor on the PC did not answer.',
  pairing_changed: 'Pairing changed on the PC. Connect again.',
  replaced: 'This PC is now open in another window or device.',
  network_changed: 'EternalMonitor on the PC now uses another network.',
  reconnect: 'The PC ended the connection. Connect again.',
  sleeping: 'The PC went to sleep.',
  powering_off: 'The PC is shutting down.',
  timeout: 'The PC did not answer in time. Try again.',
  unsupported: "This browser can't play the PC's H.264 video. Try another one.",
  crowded: 'Other browsers are connecting too. Try again in a moment.',
  offline: 'Could not reach the PC.',
  lost: 'The connection was lost. Connect again.',
  page_error: 'Something went wrong on this page. Connect again.',
  left: 'Disconnected.',
};

const $ = id => document.getElementById(id);
const video = $('display'), player = $('player'), toolbar = $('toolbar');
let connection, controls, statsTimer, shown, shownCallback;
// {credential, pass} from a login that was to be remembered.
let saved;
try { saved = JSON.parse(localStorage.getItem(SAVED_KEY)) || undefined; } catch { /* None, or none allowed. */ }

function save(pairing) {
  saved = pairing;
  try {
    if (pairing) localStorage.setItem(SAVED_KEY, JSON.stringify(pairing));
    else localStorage.removeItem(SAVED_KEY);
  } catch { /* Paired for this visit only. */ }
  showPairing();
}

function showPairing() {
  $('pairing').hidden = !!saved;
  $('forget').hidden = !saved;
  $('start').textContent = saved ? 'Reconnect' : 'Connect';
}

function notice(text) {
  $('notice').textContent = text || '';
  $('notice').hidden = !text;
}

$('forget').onclick = () => { save(); $('code').focus(); };

$('connect').onsubmit = event => {
  event.preventDefault();
  if (connection) return;
  $('start').disabled = $('forget').disabled = true;
  $('status').textContent = 'Connecting to the PC…';
  const audio = $('sound').checked;
  // Allowed only while the click counts, which is over once the PC answers.
  if (audio) player.play().catch(() => {});
  const started = connection = new Connection({
    ready: ({saved: pairing, tablet, width, height}) => {
      if (tablet) showTablet(width, height);
      $('code').value = '';
      if (pairing) save(pairing);
      $('status').textContent = 'Connected. Waiting for the picture…';
    },
    screen: showScreen,
    notice: message => {
      if (video.tablet) showTablet(message.width, message.height);
      notice([null, 'Unlock the PC to continue.', 'Connect a display to the PC.',
        'Check the graphics card on the PC.', 'Check the graphics card on the PC.',
        'Restarting the stream…', 'Second screen needs Windows 11.', 'Allow screen recording on the Mac.'][message.notice]);
    },
    picture: track => { if (!video.tablet) showPicture(started, track); },
    sound: showSound,
    input: () => {
      controls = new Controls(started, video, $('typing'));
      video.classList.add('controlling');
      if (!$('viewer').hidden) video.focus({preventScroll: true});
      $('keyboard').hidden = $('typing').hidden = false;
    },
    interrupted: now => {
      if (now) controls?.release();
      notice(now && 'Connection interrupted. Waiting for the PC…');
    },
    leaving: () => controls?.stop(),
    ended: over,
  });
  orient();
  started.open({
    controls: true,
    code: saved ? '' : $('code').value,
    saved: saved?.credential || '',
    remember: !!saved || $('remember').checked,
    input: $('control').checked,
    audio,
    ...screenSize(screen, devicePixelRatio, $('fast').checked),
  }, saved?.pass || '');
};

function over(reason) {
  // First what makes the form work again, whatever else goes wrong.
  connection = controls = undefined;
  $('start').disabled = $('forget').disabled = false;
  $('viewer').hidden = true;
  $('setup').hidden = false;
  $('status').textContent = WORDS[reason] || WORDS.lost;
  if (reason === 'saved_expired') save();
  clearTimeout(statsTimer);
  if (shownCallback) video.cancelVideoFrameCallback(shownCallback);
  shownCallback = shown = undefined;
  video.tablet = undefined;
  $('mode').hidden = true;
  video.classList.remove('controlling');
  video.srcObject = player.srcObject = null;
  $('typing').blur();
  $('keyboard').hidden = $('typing').hidden = $('mute').hidden = true;
  notice();
  leaveFullscreen();
}

// An error nobody expected leaves the form, not a page that does nothing.
for (const type of ['error', 'unhandledrejection']) window.addEventListener(type, () => connection?.end('page_error'));

function showPicture(started, track) {
  video.srcObject = new MediaStream([track]);
  $('viewer').hidden = false;
  $('setup').hidden = true;
  showFullscreen();
  if (controls) video.focus({preventScroll: true});
  // Some browsers wait for a touch before they play anything.
  video.play().catch(() => { video.controls = !controls; });
  countShown();
  measure(started);
}

function showSound(track) {
  player.srcObject = new MediaStream([track]);
  $('mute').hidden = false;
  listen();
}

async function listen() {
  player.muted = false;
  try { await player.play(); } catch { player.muted = true; }
  if (!player.muted && connection) connection.playsSound = true;
  $('mute').textContent = player.muted ? 'Play audio' : 'Mute';
}

$('mute').onclick = () => {
  if (player.muted) return listen();
  player.muted = true;
  $('mute').textContent = 'Play audio';
};
$('keyboard').onclick = () => controls?.showKeyboard();
$('disconnect').onclick = () => connection?.close();
window.addEventListener('pagehide', () => connection?.close());

const compact = hide => {
  toolbar.classList.toggle('compact', hide);
  $('toggle').textContent = hide ? '•••' : '−';
  $('toggle').setAttribute('aria-expanded', String(!hide));
  $('toggle').setAttribute('aria-label', hide ? 'Show controls' : 'Hide controls');
  $('stats').hidden = hide;
};
$('toggle').onclick = () => compact(!toolbar.classList.contains('compact'));

const fullscreen = () => document.fullscreenElement || document.webkitFullscreenElement;
function showFullscreen() {
  $('fullscreen').textContent = fullscreen() ? 'Exit fullscreen' : 'Fullscreen';
  compact(!!fullscreen());
  if (fullscreen() && controls) {
    video.focus({preventScroll: true});
    controls.lockKeyboard();
  } else controls?.unlockKeyboard();
}
function leaveFullscreen() {
  if (fullscreen()) (document.exitFullscreen || document.webkitExitFullscreen).call(document);
}
$('fullscreen').onclick = async () => {
  if (fullscreen()) return leaveFullscreen();
  const root = document.documentElement;
  try { await (root.requestFullscreen || root.webkitRequestFullscreen).call(root); }
  catch { notice('This browser has no fullscreen here.'); setTimeout(notice, 4000); }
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

function showTablet(width, height) {
  video.tablet = {width, height};
  $('viewer').hidden = false;
  $('setup').hidden = true;
  showFullscreen();
}

function showScreen(state) {
  const mode = $('mode');
  mode.hidden = !(state.can & 2);
  for (const option of mode.options) option.hidden = !(state.modes & (1 << option.value));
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

showPairing();
