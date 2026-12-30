#!/usr/bin/env node
/* Checks the browser viewer in a real browser: it starts the host headless
   with a synthetic desktop, then opens its page, pairs, watches, controls and
   listens, reloads, opens a second tab, loses packets, and quits the host.
   host/tests/browser_viewer.rs covers the same against a test peer; this is
   the page's own code and the browser's own WebRTC.

   Playwright is not a dependency of this repository. Run with one installed:
     cargo build -p eternal-host --features browser-viewer,test-hooks
     NODE_PATH=/path/to/node_modules node scripts/browser_viewer_check.js
   It uses the installed Google Chrome, headless. BROWSER=webkit or firefox
   uses Playwright's (BROWSER_PATH= for one it did not install), HOST= another
   host binary, ADDRESS= another address of this machine, and SHOTS= a folder
   to keep screenshots in. Exits 1 if a check fails. */
'use strict';
const dgram = require('dgram');
const fs = require('fs');
const os = require('os');
const path = require('path');
const { spawn } = require('child_process');
const playwright = require('playwright-core');

const HOST = process.env.HOST || path.join(__dirname, '..', 'target', 'debug', 'eternal-host');
const NAME = process.env.BROWSER || 'chrome';
const ADDRESS = process.env.ADDRESS || '127.0.0.1';
const SHOTS = process.env.SHOTS;
const sleep = ms => new Promise(done => setTimeout(done, ms));

let fails = 0, running;
const check = (ok, what, detail) => {
  console.log(`${ok ? 'PASS' : 'FAIL'} ${what}${detail === undefined ? '' : ': ' + JSON.stringify(detail)}`);
  if (!ok) {
    fails++;
    process.exitCode = 1;
  }
};
async function until(what, test, limit = 20000) {
  const end = Date.now() + limit;
  while (Date.now() < end) {
    const value = await test();
    if (value) return value;
    await sleep(50);
  }
  throw new Error(`never ${what}`);
}

async function freePort(type) {
  const socket = dgram.createSocket('udp4');
  await new Promise(done => socket.bind(0, '0.0.0.0', done));
  const { port } = socket.address();
  await new Promise(done => socket.close(done));
  return port;
}

async function startHost() {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'em-browser-check-'));
  const [stream, page] = [await freePort(), await freePort()];
  const host = spawn(HOST, [String(stream)], {
    stdio: ['ignore', 'pipe', 'ignore'],
    env: {
      ...process.env,
      APPDATA: dir,
      LOCALAPPDATA: path.join(dir, 'local'),
      ETERNAL_KEYRING_IN_MEMORY: '1',
      ETERNAL_HEADLESS: '1',
      ETERNAL_TRANSPORT_V3: '0',
      ETERNAL_CAPTURE: 'synthetic',
      ETERNAL_SYNTH_SIZE: '1280x720',
      ETERNAL_AUDIO: 'synthetic',
      ETERNAL_ENCODER: 'libx264',
      ETERNAL_USB_DIRECT: '127.0.0.1:0',
      ETERNAL_INPUT_RECORDER_LOG: '1',
      ETERNAL_BROWSER_PORT: String(page),
    },
  });
  running = host;
  // Both the goodbye check and cleanup wait for this same process. Waiting
  // for a second exit can let Node finish before it reports a failing check.
  const gone = new Promise(done => host.once('close', done));
  // The log keeps the pairing code out; the terminal shows it.
  let shown = '';
  host.stdout.on('data', text => { shown += text; });
  const file = path.join(dir, 'EternalMonitor', 'logs', 'eternal-host-session.log');
  const log = () => (fs.existsSync(file) ? fs.readFileSync(file, 'utf8') : '');
  await until('ready', () => log().includes('Browser viewer ready') && log().includes('UDP transport ready'));
  return {
    log,
    url: `http://${ADDRESS}:${page}/`,
    code: () => [...shown.replace(/\x1b\[\d*m/g, '').matchAll(/pairing_code=(\d{6})/g)].pop()[1],
    quit: async () => {
      if (running === host) {
        host.kill('SIGTERM');
        running = undefined;
      }
      await gone;
      fs.rmSync(dir, { recursive: true, force: true });
    },
  };
}

/* Passes one connection's packets on, losing some of the PC's video. */
async function lossyRelay(target, percent) {
  const [front, back] = [dgram.createSocket('udp4'), dgram.createSocket('udp4')];
  let browser;
  front.on('message', (packet, from) => { browser = from; back.send(packet, target.port, target.address); });
  back.on('message', packet => {
    const video = packet.length > 300 && packet[0] >> 6 === 2;
    if (browser && !(video && Math.random() * 100 < percent)) front.send(packet, browser.port, browser.address);
  });
  await Promise.all([front, back].map(socket => new Promise(done => socket.bind(0, ADDRESS, done))));
  return { port: front.address().port, close: () => { front.close(); back.close(); } };
}

const shown = page => page.evaluate(() => new Promise(done => {
  const video = document.querySelector('video');
  let first;
  const count = (now, frame) => {
    first ??= { now, frames: frame.presentedFrames };
    if (now - first.now < 2000) return video.requestVideoFrameCallback(count);
    done({
      fps: Math.round((frame.presentedFrames - first.frames) * 1000 / (now - first.now)),
      size: [video.videoWidth, video.videoHeight],
    });
  };
  video.requestVideoFrameCallback(count);
  setTimeout(() => done({ fps: 0 }), 6000);
}));
const status = page => page.textContent('#status');
const open = page => page.evaluate(() => !document.querySelector('#viewer').hidden);
const viewing = page => until('showed the picture', () => open(page));
const rate = page => page.textContent('#bitrate');

/* What the form says once an offer nobody answers is given up. It takes thirty
   seconds, so it runs beside the rest. */
async function offerUnanswered(browser, host) {
  const context = await browser.newContext();
  try {
    const page = await context.newPage();
    await page.route('**/offer', () => {});
    await page.goto(host.url);
    await page.fill('#code', '123456');
    await until('gave up', () => page.isEnabled('#start'), 40000);
    return await status(page);
  } catch (error) {
    return String(error);
  } finally {
    await context.close();
  }
}

async function run() {
  const host = await startHost();
  const type = playwright[NAME === 'chrome' ? 'chromium' : NAME];
  const browser = await type.launch({
    headless: true,
    ...(process.env.BROWSER_PATH ? { executablePath: process.env.BROWSER_PATH } : NAME === 'chrome' && { channel: 'chrome' }),
  });
  let main;
  try {
    const context = await browser.newContext({ viewport: { width: 1280, height: 720 } });
    const page = main = await context.newPage();
    const problems = [];
    page.on('console', message => { if (message.type() === 'error') problems.push(message.text()); });
    page.on('pageerror', error => problems.push(String(error)));
    const shot = name => SHOTS && page.screenshot({ caret: 'initial', path: path.join(SHOTS, `${NAME}-${name}.png`) });

    const unanswered = offerUnanswered(browser, host);
    await page.goto(host.url);
    await shot('form');
    for (const choice of ['#remember', '#control']) {
      check(await page.isVisible(choice) && !await page.isChecked(choice), choice + ' starts visible and off');
    }
    await page.fill('#code', '000001');
    await until('turned away', async () => (await status(page)).includes('code is not right'));
    check(true, 'a wrong code is explained');

    await page.click('#options summary');
    for (const box of ['#remember', '#control', '#sound']) await page.check(box);
    const clicked = Date.now();
    await page.fill('#code', host.code());
    await viewing(page);
    await page.waitForFunction(() => document.querySelector('video').videoWidth > 0);
    check(true, 'connected, with a picture', { ms: Date.now() - clicked });
    const first = await shown(page);
    check(first.fps >= 40 && first.size.join() === '1280,720', 'the picture moves', first);
    await sleep(1500);
    await shot('viewing');
    check(!/—/.test(await page.textContent('#stats')), 'stats', (await page.textContent('#stats')).replace(/\s+/g, ' ').trim());

    const recorded = () => host.log().split('\n').filter(line => /inject/i.test(line)).join('\n');
    await page.mouse.move(600, 300);
    await page.mouse.down();
    await page.mouse.up();
    await page.mouse.wheel(0, 120);
    if (await page.isHidden('#keyboard')) await page.click('#toggle');
    await page.click('#keyboard');
    await page.keyboard.type('hé');
    await page.keyboard.press('Enter');
    const input = await until('controlled the PC', () => {
      const log = recorded();
      return ['LeftDown', 'LeftUp', 'Wheel', 'Unicode(104)', 'Unicode(233)', 'KeyDown'].every(part => log.includes(part)) && log;
    }).catch(() => false);
    check(input, 'clicks, scrolls and types on the PC', input ? undefined : recorded().slice(-600));
    if (await page.isHidden('#more')) await page.click('#toggle');
    if (await page.isHidden('#mute')) await page.click('#more');
    if (await page.evaluate(() => document.querySelector('audio').muted)) await page.click('#mute');
    await page.waitForFunction(() => document.querySelector('audio').currentTime > 0);
    const audio = await page.evaluate(async () => {
      const player = document.querySelector('audio');
      return { paused: player.paused, muted: player.muted, time: player.currentTime };
    });
    check(!audio.paused && !audio.muted && audio.time > 0, 'PC audio plays', audio);

    await page.reload();
    check(await page.isHidden('#code') && !(await open(page)), 'the pairing is remembered');
    check(!await page.isChecked('#control') && !await page.isChecked('#sound'),
      'a reload waits with control and sound off');
    await page.click('#start');
    await viewing(page);
    const resumed = await shown(page);
    check(resumed.fps >= 40, 'one tap reconnects without a code', resumed);

    // Held as the view ends, in each way it can. Playwright shows no page as
    // hidden, so that one is told.
    const releases = () => recorded().split('LeftUp').length;
    const endings = {
      'by Disconnect': () => page.evaluate(() => document.querySelector('#disconnect').click()),
      'by hiding the page': () => page.evaluate(() => {
        Object.defineProperty(document, 'hidden', { configurable: true, get: () => true });
        document.dispatchEvent(new Event('visibilitychange'));
        delete document.hidden;
      }),
      'by an error on the page': () => page.evaluate(() => { setTimeout(() => { throw new Error('on purpose'); }); }),
      'by leaving it': () => page.goto('about:blank'),
    };
    // Somewhere else each time: the log folds lines that say the same.
    let across = 500;
    for (const [how, act] of Object.entries(endings)) {
      if (await open(page)) {
        if (await page.isHidden('#disconnect')) await page.click('#toggle');
        await page.click('#disconnect');
      }
      await page.check('#control');
      await page.click('#start');
      await viewing(page);
      await page.waitForFunction(() => document.querySelector('video').videoWidth > 0);
      await until('took control', () => page.evaluate(() => document.querySelector('video').classList.contains('controlling')));
      await sleep(300);
      const before = releases(), pressed = recorded().split('LeftDown').length;
      await page.mouse.move(across += 40, 300);
      await page.evaluate(() => {
        document.querySelector('video').addEventListener('pointerdown', event => {
          window.testMouseId = event.pointerId;
        }, {once: true});
      });
      await page.mouse.down();
      await until('pressed', () => recorded().split('LeftDown').length > pressed);
      const captured = () => page.evaluate(() =>
        document.querySelector('video').hasPointerCapture(window.testMouseId));
      if (!await captured()) throw new Error('the video never captured the pointer ' + how);
      const from = Date.now();
      await act();
      const let_go = await until('let go', () => releases() > before, 2500).catch(() => false);
      // A stale capture can send a later click in another tab back here.
      // Check before the physical release, while this document still exists.
      const retained = !how.includes('leaving') && await captured();
      await page.mouse.up().catch(() => {});
      if (retained) throw new Error('the video kept pointer capture ' + how);
      check(let_go, `a held button is let go ${how}`, { ms: Date.now() - from });
      if (how.includes('error')) check((await status(page)).includes('Reload this page') && !(await open(page)), 'and the form is back');
    }
    await page.goto(host.url);

    check((await unanswered).includes('did not answer in time'), 'an offer has a deadline', await unanswered);
    await page.click('#start');
    await viewing(page);

    const second = await context.newPage();
    await second.goto(host.url);
    await until('offered to switch tabs', async () => (await second.textContent('#start')) === 'Show it here');
    check(await open(page) && !(await open(second)), 'opening another tab leaves the first alone');
    main = second;
    await second.click('#start');
    await viewing(second);
    main = page;
    await until('told the first tab', async () => (await status(page)).includes('another'));
    check(!(await open(page)), 'a second tab takes over, and the first says so');
    if (await second.isHidden('#disconnect')) await second.press('#toggle', 'Enter');
    await second.press('#disconnect', 'Enter');
    check((await status(second)) === 'Disconnected.', 'Disconnect goes back to the form');
    const available = await second.textContent('#start');
    await until('the first tab offers the saved PC again', async () => (await page.textContent('#start')) === available);
    check(available.startsWith('Connect to ') && !(await open(page)), 'ending the view leaves both tabs idle');
    await second.close();
    await until('ended the session', () => {
      const count = line => host.log().match(line)?.length;
      return count(/Client session established/g) === count(/session_summary v=1 role=pc session_id=\d/g);
    });

    // The same connection with one video packet in ten lost on the way.
    let relay;
    await page.route('**/offer', async route => {
      const response = await route.fetch();
      const answer = await response.json();
      const [, address, port] = answer.sdp.match(/a=candidate:\S+ \d+ udp \d+ (\S+) (\d+) typ host/i);
      relay = await lossyRelay({ address, port: Number(port) }, 10);
      answer.sdp = answer.sdp.replace(` ${port} typ host`, ` ${relay.port} typ host`);
      await route.fulfill({ response, json: answer });
    });
    await page.click('#start');
    await viewing(page);
    await until('eased the bitrate', () => /ABR stepping bitrate down/.test(host.log()));
    await sleep(3000);
    const lossy = await shown(page);
    check(lossy.fps >= 20, 'with a tenth of the packets lost the picture goes on, at a lower bitrate', {
      ...lossy, loss: await page.textContent('#loss'), bitrate: await rate(page),
      steps: [...host.log().matchAll(/ABR stepping bitrate down from=(\d+) to=(\d+)/g)].map(step => step[2] / 1e6),
      report: host.log().split('\n').filter(line => line.includes('Receiver report')).pop().replace(/.*Receiver report /, ''),
    });
    relay.close();
    await until('noticed the silence', async () => (await page.isVisible('#notice')) || !(await open(page)), 30000);
    check(true, 'a dead connection is noticed', await page.isVisible('#notice') ? await page.textContent('#notice') : await status(page));
    await until('gave up', async () => !(await open(page)), 30000);
    await page.unroute('**/offer');
    await until('reconnected automatically', () => open(page), 45000);

    await host.quit();
    await until('heard the goodbye', async () => (await status(page)).includes('stopped on the PC'), 10000);
    check(true, 'quitting the host is explained');
    await shot('stopped');
    await page.click('#start');
    await until('explained the offline saved PC', async () =>
      (await status(page)).includes('The PC is offline or this pairing has ended.'));
    check(await page.isVisible('#forget') && await page.isHidden('#code'),
      'a saved PC that is offline can be forgotten without entering another code');
    // The host is gone by now, which each browser puts in its own words, and
    // Playwright takes WebKit's screenshots with a style the page's policy refuses.
    const expected = [
      /ERR_CONNECTION_REFUSED|Failed to fetch|Load failed|NetworkError|connect to the server|^JSHandle@object$|on purpose/i,
      ...(SHOTS ? [/Refused to apply a stylesheet/] : []),
    ];
    const unexpected = problems.filter(problem => !expected.some(known => known.test(problem)));
    check(unexpected.length === 0, 'no errors on the page', unexpected);
  } catch (error) {
    check(false, String(error), await main?.textContent('#status').catch(() => undefined));
    console.log(host.log().split('\n').slice(-12).join('\n'));
  } finally {
    await browser.close();
    await host.quit().catch(() => {});
  }
  process.exit(fails ? 1 : 0);
}

// A browser that stops answering must not leave a host behind.
setTimeout(() => { check(false, 'done in time'); running?.kill(); process.exit(1); }, 145000).unref();
run();
