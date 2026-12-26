// Hosted viewer setup. The PC address, the page's offer and the answer stay
// inside the pairing exchange. The relay is only involved until WebRTC starts.
const fail = code => { throw Object.assign(new Error(code), {code}); };
const digits = text => /^[0-9]{6}$/.test(text);
const short = text => /^[0-9a-f]{8}$/.test(text);

export function invitation() {
  const [room, code = ''] = location.hash.slice(1).toLowerCase().split('.');
  if (location.hash) history.replaceState(null, '', location.pathname);
  return {typed: !!room && !short(room), room: short(room) ? room : '', code: short(room) && digits(code) ? code : ''};
}

let loaded;
async function module() {
  const lib = await import('./pairing.js');
  await lib.default();
  return lib;
}

async function send(room, data, saved, signal) {
  if (!data) fail(saved ? 'saved_expired' : 'wrong_code');
  const response = await fetch('/v1/exchange', {
    method: 'POST', credentials: 'omit', redirect: 'error', cache: 'no-store',
    headers: {'Content-Type': 'application/json'}, signal,
    body: JSON.stringify({room, data: btoa(String.fromCharCode(...data))}),
  });
  if (response.status === 404) fail(saved ? 'offline' : 'code_expired');
  if (response.status === 429 || response.status === 503) fail('crowded');
  if (!response.ok) fail('unavailable');
  const result = await response.json();
  if (typeof result.data !== 'string' || result.data.length > 44000) fail('bad_request');
  const bytes = Uint8Array.from(atob(result.data), c => c.charCodeAt(0));
  if (bytes.length === 1) {
    const reason = ['bad_request', saved ? 'saved_expired' : 'wrong_code',
      'rate_limited', 'code_expired', 'crowded', 'unavailable'][bytes[0]];
    fail(reason || 'bad_request');
  }
  return bytes;
}

function platform() {
  const ua = navigator.userAgent;
  const browser = /Edg[AiOS]*\//.test(ua) ? 'Edge' : /Firefox|FxiOS/.test(ua) ? 'Firefox'
    : /Chrome|CriOS/.test(ua) ? 'Chrome' : /Safari/.test(ua) ? 'Safari' : 'Browser';
  const os = /Android/.test(ua) ? 'Android' : /CrOS/.test(ua) ? 'ChromeOS'
    : /Windows/.test(ua) ? 'Windows' : /iPad|iPhone/.test(ua) ? 'iOS'
    : /Macintosh/.test(ua) ? 'macOS' : /Linux/.test(ua) ? 'Linux' : '';
  return {browser, os};
}

export async function exchange(sdp, {room, code, saved, pass, ...login}, signal) {
  if (location.protocol !== 'https:' || !isSecureContext) fail('unavailable');
  if (saved && (!/^[0-9a-f]{32}$/.test(pass) || !/^[0-9a-f]{64}$/.test(saved))) fail('saved_expired');
  if (!saved && (!short(room) || !digits(code))) fail('wrong_code');
  const target = saved ? pass : room;
  const {Pairing} = await (loaded ||= module().catch(() => { loaded = undefined; fail('unavailable'); }));
  const proof = new Pairing(target, saved || code);
  try {
    const step = data => send(target, data, !!saved, signal);
    // A scan can arrive before the PC's first long poll for the new card.
    // Retry only the opening request. It does not use a pairing attempt.
    const start = proof.start();
    const until = performance.now() + 4000;
    let nonce;
    for (;;) {
      try { nonce = await step(start); break; }
      catch (error) {
        if (signal?.aborted || performance.now() >= until ||
            !['code_expired', 'offline'].includes(error.code)) throw error;
        await new Promise(resolve => setTimeout(resolve, 750));
      }
    }
    const point = await step(proof.share(nonce));
    const answer = proof.answer(await step(proof.offer(point, sdp)));
    if (!answer) fail(saved ? 'saved_expired' : 'wrong_code');
    const description = JSON.parse(new TextDecoder().decode(answer));
    if (description.type !== 'answer' || typeof description.sdp !== 'string') fail('bad_request');
    return {answer:description, login:{...login, ...platform()}};
  } finally { proof.free(); }
}
