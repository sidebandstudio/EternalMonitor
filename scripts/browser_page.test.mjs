// Run with node --test scripts/browser_page.test.mjs. No host or display required.
import assert from 'node:assert/strict';
import test from 'node:test';
import {readFile} from 'node:fs/promises';

async function page(name) {
  const file = new URL('../host/src/browser/page/' + name + '.js', import.meta.url);
  const module = text => 'data:text/javascript;base64,' + Buffer.from(text).toString('base64');
  const adapter = await readFile(new URL('../web/test-door.js', file));
  return import(module((await readFile(file, 'utf8')).replace('./door.js', module(adapter))));
}

test('a screen reports its pixels and preserves its shape at lower resolution', async () => {
  const {screenSize} = await page('connection');
  assert.deepEqual(screenSize({width: 1024, height: 768}, 2, false), {width: 2048, height: 1536});
  assert.deepEqual(screenSize({width: 1080, height: 1920}, 2, true), {width: 1080, height: 1920});
  assert.deepEqual(screenSize({width: 768, height: 1024}, 2, true), {width: 1080, height: 1440});
  assert.deepEqual(screenSize({width: 768, height: 1024}, 2, false), {width: 1536, height: 2048});
});

test('a turn waits for Second screen, follows the tablet once and respects changes on the PC', async () => {
  const {Screen} = await page('connection');
  const screen = new Screen();
  const mirror = {mode: 2, modes: 6, can: 2, busy: 0, handled: 0};
  const second = {...mirror, mode: 1, can: 10, turn: 1};
  screen.orient(true);
  screen.update(mirror);
  assert.equal(screen.pending, undefined);
  screen.choose(1);
  assert.deepEqual(screen.pending, {number: 1, mode: 1});
  screen.update({...second, handled: 1, busy: 2});
  assert.equal(screen.pending, undefined);
  screen.update({...second, handled: 1});
  assert.deepEqual(screen.pending, {number: 2, turn: 2});
  screen.orient(false);
  screen.update({...second, handled: 2, turn: 2});
  assert.deepEqual(screen.pending, {number: 3, turn: 1});
  screen.update({...second, handled: 3});
  screen.update({...second, handled: 3, turn: 2});
  screen.orient(false);
  assert.equal(screen.pending, undefined);
  screen.choose(3);
  assert.equal(screen.pending, undefined);
});

function fire(target, type, props = {}) {
  target.dispatchEvent(Object.assign(new Event(type, {cancelable: true}), props));
}

async function control(t) {
  globalThis.window = new EventTarget();
  globalThis.document = new EventTarget();
  const {Controls} = await page('input');
  const events = [];
  const connection = {send: e => events.push(e), backlog: 0};
  const captured = new Set();
  const video = Object.assign(new EventTarget(), {
    videoWidth: 800, videoHeight: 600,
    getBoundingClientRect: () => ({width: 800, height: 600, top: 0, left: 0}),
    setPointerCapture(id) { captured.add(id); },
    hasPointerCapture(id) { return captured.has(id); },
    releasePointerCapture(id) { captured.delete(id); },
    focus() { document.activeElement = video; },
  });
  const typing = new EventTarget();
  const controls = new Controls(connection, video, typing);
  t.after(() => controls.stop());
  video.focus();
  const pointer = (type, id, x, y, props) => fire(video, 'pointer' + type, {
    pointerId: id, pointerType: 'touch', clientX: x, clientY: y, ...props,
  });
  return {events, pointer, video, controls};
}

test('two fingers scroll without a click, even when one lifts first', async t => {
  const {events, pointer} = await control(t);
  pointer('down', 1, 200, 200);
  pointer('down', 2, 260, 200);
  pointer('move', 2, 260, 240);
  pointer('up', 1, 200, 200);
  pointer('up', 2, 260, 240);
  assert.deepEqual(events.map(e => [e[0], e[7]]), [[3, 20]]);
});

test('a drag and a mouse chord let go on blur', async t => {
  const {events, pointer} = await control(t);
  pointer('down', 1, 200, 200);
  assert.equal(events.length, 0);
  pointer('move', 1, 300, 200);
  fire(window, 'blur');
  assert.deepEqual(events.map(e => e[1]), [0, 1, 3]);
  events.length = 0;
  const mouse = {pointerType: 'mouse', button: 0, buttons: 1};
  pointer('down', 2, 100, 100, mouse);
  pointer('move', 2, 100, 101, {...mouse, button: 2, buttons: 3});
  fire(window, 'blur');
  assert.deepEqual(events.filter(e => e[1] === 3).map(e => e[2]), [1, 2]);
});

test('ending control releases the browser capture for a mouse, pen and every finger', async t => {
  const {pointer, controls, video} = await control(t);
  for (const pointerType of ['mouse', 'pen']) {
    pointer('down', 0, 100, 100, {pointerType, buttons: 1});
    assert.equal(video.hasPointerCapture(0), true);
    fire(window, 'blur');
    assert.equal(video.hasPointerCapture(0), false);
  }
  for (const direct of [false, true]) {
    controls.useTouchscreen(direct);
    for (const id of [8, 9]) pointer('down', id, 100, 100);
    assert.ok(video.hasPointerCapture(8) && video.hasPointerCapture(9));
    if (direct) controls.stop();
    else controls.useTouchscreen(true);
    assert.ok(!video.hasPointerCapture(8) && !video.hasPointerCapture(9));
  }
});

test('a pointer gone during navigation still lets the PC release the button', async t => {
  const {events, pointer, video, controls} = await control(t);
  pointer('down', 0, 200, 200, {pointerType: 'mouse', buttons: 1});
  video.releasePointerCapture = () => { throw new DOMException('gone', 'NotFoundError'); };
  controls.stop();
  assert.deepEqual(events.map(e => e.slice(0, 3)), [[2, 0, 1], [2, 3, 1]]);
});

test('keys use physical positions and losing focus releases a shortcut exactly once', async t => {
  const {events, video, controls} = await control(t);
  for (const code of ['ControlLeft', 'KeyZ']) fire(video, 'keydown', {code});
  fire(window, 'blur');
  controls.stop();
  assert.deepEqual(events.map(e => [e[1], e[8]]), [[0, 224], [0, 29], [3, 29], [3, 224]]);
});

test('pen contact keeps pressure and signed tilt, followed by hover and leave', async t => {
  const {events, pointer, controls} = await control(t);
  const pen = {pointerType: 'pen', pressure: 0.759, tiltX: -43, tiltY: 31};
  pointer('down', 8, 100, 100, pen);
  pointer('up', 8, 130, 130, pen);
  pointer('move', 8, 150, 150, {...pen, pressure: 0});
  pointer('leave', 8, 180, 150, pen);
  controls.stop();
  assert.deepEqual(events[0].slice(5), [759, 0, 0, 0, -43, 31]);
  assert.deepEqual(events.map(e => e.slice(0, 3)), [[1,0,1], [1,2,1], [1,1,0], [1,2,0]]);
});

test('a hold is a right button until lift and a cancelled tap is silent', async t => {
  const {events, pointer} = await control(t);
  t.mock.timers.enable({apis: ['setTimeout']});
  pointer('down', 1, 100, 100);
  pointer('cancel', 1, 100, 100);
  t.mock.timers.tick(600);
  assert.equal(events.length, 0);
  pointer('down', 2, 100, 100);
  t.mock.timers.tick(500);
  assert.deepEqual(events.map(e => e.slice(0, 3)), [[0, 0, 2]]);
  pointer('up', 2, 100, 100);
  assert.deepEqual(events[1].slice(0, 3), [0, 2, 2]);
});

test('every translation covers the controls, statuses and accessible names', async () => {
  const base = new URL('../host/src/browser/page/', import.meta.url);
  const html = await readFile(new URL('index.html', base), 'utf8');
  const source = await readFile(new URL('words.js', base), 'utf8');
  const languages = ['en', 'de', 'es', 'fr', 'pt-BR', 'ru', 'zh-Hans', 'ar', 'ja', 'ko', 'hi'];
  const labels = Array.from(html.matchAll(/data-(?:word|label)="(\w+)"/g), match => match[1]);
  let keys;
  for (const lang of languages) {
    const globals = `const navigator = {languages:['${lang}']}; export const document = {documentElement:{}};`;
    const {words, document} = await import('data:text/javascript;base64,' + Buffer.from(globals + source).toString('base64'));
    keys ??= Object.keys(words).sort();
    assert.equal(document.documentElement.lang, lang);
    assert.equal(document.documentElement.dir, lang === 'ar' ? 'rtl' : 'ltr');
    assert.deepEqual(Object.keys(words).sort(), keys);
    for (const key of [...keys, ...labels]) assert.ok(words[key]?.trim(), lang + ' ' + key);
  }
});

test('a touchscreen repeats resting contacts and cancels every finger on blur', async t => {
  const {events, controls, pointer} = await control(t);
  t.mock.timers.enable({apis: ['setTimeout']});
  controls.useTouchscreen(true);
  pointer('down', 900, 400, 300, {width: 16});
  pointer('down', 909, 100, 200);
  const contacts = events.at(-1)[0];
  assert.deepEqual(contacts[0], [0, 0, 32768, 32768, 655]);
  assert.equal(contacts[1][0], 1);
  t.mock.timers.tick(100);
  assert.equal(events.length, 3);
  assert.deepEqual(events.at(-1)[0], contacts);
  pointer('up', 900, 450, 300);
  assert.deepEqual(events.at(-1)[0].map(f => f[1]), [1, 0]);
  fire(window, 'blur');
  assert.deepEqual(events.at(-1)[0].map(f => f.slice(0, 2)), [[1, 2]]);
  t.mock.timers.tick(600);
  assert.equal(events.length, 5);
  controls.useTouchscreen(false);
  pointer('down', 911, 100, 150);
  pointer('up', 911, 100, 150);
  assert.deepEqual(events.slice(-2).map(e => e.slice(0, 3)), [[0, 0, 1], [0, 2, 1]]);
});

test('side buttons can be held during a drag without losing its moves', async t => {
  const {events, pointer} = await control(t);
  pointer('down', 3, 200, 200, {pointerType: 'mouse', buttons: 1});
  pointer('move', 3, 250, 210, {pointerType: 'mouse', buttons: 9});
  pointer('up', 3, 251, 211, {pointerType: 'mouse', buttons: 0});
  assert.deepEqual(events.filter(e => e[0] === 2).map(e => [e[1], e[2]]), [[0,1], [1,1], [2,1]]);
  assert.deepEqual(events.filter(e => e[0] === 4).map(e => e[8]), [226, 80, 80, 226]);
});

test('stopping detaches input even if a release cannot be sent', async t => {
  const {video, controls, events} = await control(t);
  fire(video, 'keydown', {code: 'AltLeft'});
  const send = controls.connection.send;
  controls.connection.send = () => { throw new Error('closed'); };
  try { controls.stop(); } catch { /* A closed channel takes no releases. */ }
  controls.connection.send = send;
  fire(video, 'keydown', {code: 'KeyA'});
  assert.equal(events.length, 1);
});

test('the viewer only loads its own resources and sends no referrer', async () => {
  const html = await readFile(new URL('../host/src/browser/page/index.html', import.meta.url), 'utf8');
  const policy = html.match(/http-equiv="Content-Security-Policy" content="([^"]+)"/)?.[1];
  assert.ok(policy);
  const rules = policy.split(';').map(rule => rule.trim());
  for (const name of ['default-src', 'base-uri', 'form-action']) assert.ok(rules.includes(name + " 'none'"));
  for (const name of ['connect-src', 'font-src', 'img-src', 'style-src', 'manifest-src']) assert.ok(rules.includes(name + " 'self'"));
  assert.ok(rules.includes("script-src 'self' 'wasm-unsafe-eval'"));
  assert.match(html, /name="referrer" content="no-referrer"/);
});

test('a stalled picture requests a fresh frame once and clears when it moves again', async () => {
  const {Playback} = await page('connection');
  const playback = new Playback();
  const sample = (ms, shown, visible=true) => playback.observe(ms, visible, {shown});
  sample(0, 181);
  assert.equal(sample(2000, 181).stalled, false);
  assert.equal(sample(3200, 181).refresh, true);
  const waiting = sample(4200, 181);
  assert.equal(waiting.refresh, false);
  assert.equal(waiting.reconnect, false);
  const stuck = sample(8200, 181);
  assert.equal(stuck.stalled, true);
  assert.equal(stuck.reconnect, true);
  assert.equal(sample(9200, 182).stalled, false);
  sample(10000, 182, false);
  assert.equal(sample(32000, 182).stalled, false);
  assert.equal(sample(36500, 182).refresh, true);
});

test('recovery hints go only to a PC that offered them', async () => {
  const {Connection} = await page('connection');
  for (const recovery of [false, true]) {
    const connection = new Connection({
      ready() {}, leaving() {}, ended() {},
      progress: () => ({refresh: true, reduceRate: true}),
    });
    connection.tracks = {};
    connection.stats = async () => ({framesDecoded: 50});
    const word = await new Promise(resolve => {
      connection.session = {readyState: 'open', send: data => resolve(JSON.parse(data))};
      connection.heard({ready: true, recovery});
    });
    connection.close();
    assert.equal(word.video.decoded, 50);
    assert.equal(word.refresh, recovery || undefined);
    assert.equal(word.reduceRate, recovery || undefined);
  }
});

test('playback adapts to sustained decoder pressure without treating packet loss as slow decoding', async () => {
  const {Playback} = await page('connection');
  function run(lost, decode, drops) {
    const playback = new Playback();
    return [0,1,2,3].map(i=>playback.observe(i*1000, true, {
      framesDecoded: i*40, shown:i*35, totalDecodeTime: i*decode, framesDropped:i*drops, packetsLost:i*lost,
    }).reduceRate);
  }
  assert.deepEqual(run(0, .10, 1), [false,false,false,false]);
  assert.deepEqual(run(0, .90, 1), [false,false,false,true]);
  assert.deepEqual(run(0, .10, 20), [false,false,false,true]);
  assert.deepEqual(run(1, .10, 20), [false,false,false,false]);
});

test('a lighter stream fits a 720p panel in either orientation', async () => {
  const {screenSize} = await page('connection');
  assert.deepEqual(screenSize({width: 768, height: 1024}, 2, false, true), {width: 720, height: 960});
  assert.deepEqual(screenSize({width: 1920, height: 1080}, 1, true, true), {width: 1280, height: 720});
});

test('a key released during composition does not stay held until blur', async t => {
  const {events, video} = await control(t);
  fire(video, 'keydown', {code: 'ShiftLeft'});
  fire(video, 'keyup', {code: 'ShiftLeft', isComposing: true});
  assert.deepEqual(events.map(e => [e[1], e[8]]), [[0, 225], [2, 225]]);
});

test('a composition commits once with or without a separate input event', async t => {
  const {events, controls: {typing}} = await control(t);
  typing.value = ' ';
  typing.setSelectionRange = () => {};
  for (const data of ['日本語', '한글', '字', '가']) {
    fire(typing, 'compositionstart');
    typing.value = ' ' + data;
    fire(typing, 'input', {data, isComposing: true});
    if (data === '字') fire(typing, 'input', {data});
    fire(typing, 'compositionend', {data});
    if (data === '가') {
      typing.value = ' ' + data;
      fire(typing, 'input', {data, inputType: 'insertFromComposition'});
    }
  }
  assert.equal(String.fromCharCode(...events.map(e => e[8])), '日本語한글字가');
});

test('Enter reaches the PC once for each keyboard action', async t => {
  const {events, controls: {typing}} = await control(t);
  typing.value = ' ';
  typing.setSelectionRange = () => {};
  fire(typing, 'beforeinput', {inputType: 'insertParagraph'});
  fire(typing, 'beforeinput', {inputType: 'insertLineBreak'});
  fire(typing, 'input', {inputType: 'insertLineBreak'});
  fire(typing, 'keydown', {key: 'Enter'});
  fire(typing, 'beforeinput', {inputType: 'insertParagraph'});
  assert.deepEqual(events.map(e => [e[1], e[8]]), [[0, 40], [2, 40], [0, 40], [2, 40], [0, 40], [2, 40]]);
});

test('a steady picture earns the original rate with a longer wait on the next try', async () => {
  const {Playback} = await page('connection');
  const playback = new Playback();
  let seconds = 0, shown = 0;
  const watch = (moves, visible = true) =>
    playback.observe(1000 * seconds++, visible, {shown: moves ? ++shown : shown});
  watch(true);
  for (const wait of [45, 90, 180, 300, 300]) {
    watch(false);
    watch(false);
    assert.equal(watch(false).reduceRate, true);
    for (let i = 0; i < 10; i++) watch(true);
    watch(false, false);
    watch(true);
    for (let i = 0; i < wait; i++) assert.equal(watch(true).restoreRate, false);
    assert.equal(watch(true).restoreRate, true);
  }
});

test('a missing WebRTC connection is distinct from a missing video codec', async () => {
  const {Connection} = await page('connection');
  globalThis.window = {};
  const reasons = [];
  const connection = new Connection({leaving() {}, ended: reason => reasons.push(reason)});
  await connection.open({}, '');
  assert.deepEqual(reasons, ['web_rtc']);
});

test('the viewer reports missing H.264 before pairing, even when RTX is available', async t => {
  const {Connection} = await page('connection');
  const previous = globalThis.window;
  t.after(() => { globalThis.window = previous; });
  for (const [types, expected] of [
    [['video/VP8', 'video/rtx', 'video/VP9'], 'unsupported'],
    [['video/VP8'], 'unsupported'],
    [[], 'unsupported'],
    [['video/h264', 'video/rtx', 'video/VP8'], 'offered'],
    [undefined, 'offered'],
  ]) {
    let preferred, closed = false;
    globalThis.window = {
      RTCRtpReceiver: types && {getCapabilities: () => ({codecs: types.map(mimeType => ({mimeType}))})},
      RTCPeerConnection: class {
        createDataChannel() { return {}; }
        addTransceiver() {
          return {receiver: {}, setCodecPreferences(list) { preferred = list.map(c => c.mimeType); }};
        }
        // End here, before any offer can go to the network.
        createOffer() { throw Object.assign(new Error(), {code: 'offered'}); }
        close() { closed = true; }
      },
    };
    const reasons = [];
    const connection = new Connection({leaving() {}, ended: reason => reasons.push(reason)});
    await connection.open({}, '');
    assert.deepEqual(reasons, [expected], String(types));
    assert.equal(closed, true);
    assert.deepEqual(preferred, types?.includes('video/h264') ? ['video/h264', 'video/rtx'] : undefined);
  }
});

test('a code keeps its digits however they are written', async () => {
  const source = await readFile(new URL('../host/src/browser/page/words.js', import.meta.url), 'utf8');
  const globals = "const navigator = {languages:['en']}, document = {documentElement:{}};";
  const {codeDigits} = await import('data:text/javascript;base64,' + Buffer.from(globals + source).toString('base64'));
  for (const text of ['012 345', '012-345', '٠١٢٣٤٥', '۰۱۲۳۴۵', '０１２３４５', '०१२३४५', 'Code: 012345.', '0123456']) {
    assert.equal(codeDigits(text), '012345');
  }
  assert.equal(codeDigits('٦٧٨٩ ۶۷۸۹'), '678967');
  assert.equal(codeDigits('６７８９ ६७८९'), '678967');
  assert.equal(codeDigits('no code'), '');
});

test('the keyboard follows the PC choice even if the input channel opens later', async () => {
  const {Connection} = await page('connection');
  for (const input of [false, true]) {
    let offered = false;
    const connection = new Connection({ready() {}, input() { offered = true; }});
    connection.tracks = {};
    connection.sayWord = async () => {};
    const channel = connection.input = {readyState: 'connecting'};
    connection.heard({ready: true, input});
    assert.equal(offered, false);
    channel.readyState = 'open';
    connection.showInput();
    assert.equal(offered, input);
  }
});
