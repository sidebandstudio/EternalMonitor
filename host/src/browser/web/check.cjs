// Run by the hosted page integration test with an isolated Playwright install.
// All page requests are answered from the package or the loopback test relay.
const assert = require('node:assert/strict');
const {readFileSync} = require('node:fs');
const {join} = require('node:path');
const {engine, port, fragment} = JSON.parse(readFileSync(0, 'utf8'));
const site = process.env.ETERNAL_BROWSER_TEST_SITE;
const origin = 'https://viewer.invalid';
const types = {js:'text/javascript', wasm:'application/wasm'};

async function check() {
  const browser = await require('playwright')[engine].launch({headless:true});
  try {
    const page = await browser.newPage();
    await page.route('**/*', async route => {
      const request = route.request();
      const url = new URL(request.url());
      if (url.origin !== origin) return route.abort();
      if (url.pathname === '/') return route.fulfill({contentType:'text/html', body:'<!doctype html>'});
      if (url.pathname === '/v1/exchange') {
        const response = await fetch('http://127.0.0.1:' + port + url.pathname, {
          method:'POST', headers:{'content-type':'application/json'}, body:request.postData(),
        });
        return route.fulfill({status:response.status, contentType:'application/json', body:await response.text()});
      }
      if (!['/door.js','/pairing.js','/pairing_bg.wasm'].includes(url.pathname)) return route.abort();
      return route.fulfill({path:join(site,url.pathname), contentType:types[url.pathname.split('.').pop()]});
    });
    await page.goto(origin + '/#' + fragment);
    const ok = await page.evaluate(async () => {
      const {exchange, invitation} = await import('/door.js');
      const scan = invitation();
      if (location.hash || !scan.code || !scan.room) return false;
      const peer = new RTCPeerConnection({iceServers:[]});
      try {
        peer.createDataChannel('session');
        peer.addTransceiver('video', {direction:'recvonly'});
        await peer.setLocalDescription(await peer.createOffer());
        const greeting = {...scan, remember:true, controls:true, width:1280, height:800};
        const {answer, login} = await exchange(peer.localDescription.sdp, greeting, AbortSignal.timeout(20000));
        await peer.setRemoteDescription(answer);
        return peer.signalingState === 'stable' && login.controls && login.remember &&
          !('code' in login) && !('room' in login);
      } finally { peer.close(); }
    });
    assert.equal(ok, true);
    console.log(engine, browser.version(), 'accepted the hosted answer');
  } finally { await browser.close(); }
}

check().catch(error => { console.error(engine, error.name, error.code || 'setup failed'); process.exitCode = 1; });
