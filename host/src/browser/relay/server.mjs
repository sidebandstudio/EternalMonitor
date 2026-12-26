// A rendezvous for the hosted page. Run behind the site's HTTPS endpoint.
// Each browser request waits for the PC's response. Nothing goes to disk.
import {randomBytes} from 'node:crypto';
import {createServer} from 'node:http';
import {isIP} from 'node:net';
import {pathToFileURL} from 'node:url';

const key = s => typeof s === 'string' && /^[0-9a-f]{32}$/.test(s);
const short = s => typeof s === 'string' && /^[0-9a-f]{8}$/.test(s);
const envelope = s => typeof s === 'string' && /^[a-zA-Z0-9+/=]{1,44000}$/.test(s);
const send = (res, status, body = {}) => {
  if (res.writableEnded || res.destroyed) return;
  res.writeHead(status, {'content-type':'application/json', 'cache-control':'no-store',
    'x-content-type-options':'nosniff'}).end(JSON.stringify(body));
};

// A direct connection uses its peer. Behind a configured reverse proxy,
// use the address it appended, grouping IPv6 clients by their /64.
function source(req, trustProxy) {
  const forwarded = trustProxy && req.headers['x-forwarded-for']?.split(',').at(-1).trim();
  const ip = forwarded && isIP(forwarded) ? forwarded : req.socket.remoteAddress;
  if (isIP(ip) !== 6) return ip;
  const canonical = new URL('http://[' + ip.split('%')[0] + ']').hostname.slice(1, -1);
  if (/^::ffff:[\da-f]+:[\da-f]+$/.test(canonical)) {
    return canonical.slice(7).split(':').flatMap(hex => {
      const n = parseInt(hex, 16);
      return [n >> 8, n & 255];
    }).join('.');
  }
  const [head, tail] = canonical.split('::');
  const left = head ? head.split(':') : [], right = tail ? tail.split(':') : [];
  return [...left, ...Array(8 - left.length - right.length).fill('0'), ...right].slice(0, 4).join(':');
}

export function relay({limit = 8192, life = 12000, poll = 3000, savedPoll = 25000, reply = 8000, trustProxy = false,
                       roomsPerAddress = 128, ownersPerAddress = 8, waitingPerAddress = 24,
                       burst = 12, now = () => performance.now()} = {}) {
  if (!Number.isSafeInteger(limit) || limit < 1 || limit > 65536) throw RangeError('Room limit must be 1 to 65536');
  const rooms = new Map(), owners = new Map(), requests = new Map(), addresses = new Map();
  const counts = [0, 0];

  function release(client) {
    if (!client.owners && !client.waiting && !client.refill) addresses.delete(client.address);
  }
  function exchangeAllowed(client) {
    const time = now();
    client.tokens = Math.min(burst, client.tokens + (time - client.at) / 2000);
    client.at = time;
    if (client.tokens < 1) return false;
    client.tokens--;
    clearTimeout(client.refill);
    client.refill = setTimeout(() => {
      client.refill = null;
      release(client);
    }, burst * 2000).unref();
    return true;
  }
  function finish(q, status, body) {
    clearTimeout(q.timer);
    requests.delete(q.id);
    q.room.pending = null;
    send(q.res, status, body);
  }
  function retire(host) {
    clearTimeout(host.expiry);
    if (host.listener) send(host.listener, 200);
    host.listener = null;
    for (const room of host.rooms) {
      if (room.pending) finish(room.pending, 404);
      rooms.delete(room.name);
    }
    counts[host.kind] -= host.rooms.length;
    owners.delete(host.owner);
    host.client.owners--;
    host.client.rooms -= host.rooms.length;
    release(host.client);
  }
  function deliver(room) {
    const {host, pending:q} = room;
    if (!q || !host.listener || host.listener.writableEnded || q.delivered) return;
    q.delivered = true;
    send(host.listener, 200, {id:q.id, room:room.name, data:q.data});
  }
  function listen(res, {rooms:asked, owner, hold}, client) {
    if (!key(owner) || !Array.isArray(asked) || asked.length > 32 ||
        new Set(asked).size !== asked.length) return send(res, 400);
    let names = asked;
    let host = owners.get(owner);
    if (!names.length) {
      if (host) retire(host);
      return send(res, 200);
    }
    const kind = Number(key(names[0]));
    if (!names.every(kind ? key : short)) return send(res, 400);
    // A name somebody else holds must not cost this PC its other ones.
    names = names.filter(name => !rooms.has(name) || rooms.get(name).host === host);
    if (!names.length) return send(res, 409);
    const previous = host?.client === client ? host.rooms.length : 0;
    if (client.rooms + names.length - previous > roomsPerAddress ||
        (!previous && client.owners >= ownersPerAddress)) return send(res, 429);
    if (counts[kind] + names.length - (host?.kind === kind ? host.rooms.length : 0) > limit)
      return send(res, 503);
    if (host && (host.client !== client || host.rooms.length !== names.length || !names.every(name => rooms.has(name)))) {
      retire(host);
      host = null;
    }
    if (!host) {
      host = {owner, kind, client, rooms:[]};
      client.owners++;
      client.rooms += names.length;
      for (const name of names) {
        const room = {host, name};
        rooms.set(name, room);
        host.rooms.push(room);
      }
      counts[kind] += names.length;
      owners.set(owner, host);
    }
    const wait = kind && hold === true ? savedPoll : poll;
    clearTimeout(host.expiry);
    host.expiry = setTimeout(() => retire(host), wait + life).unref();
    if (host.listener) send(host.listener, 200);
    host.listener = res;
    const deadline = setTimeout(() => send(res, 200), wait);
    res.on('close', () => {
      clearTimeout(deadline);
      if (host.listener !== res) return;
      host.listener = null;
      clearTimeout(host.expiry);
      host.expiry = setTimeout(() => retire(host), res.writableEnded ? life : Math.min(1000, life)).unref();
    });
    host.rooms.forEach(deliver);
  }
  async function handle(req, res) {
    const type = req.headers['content-type'] || '';
    if (req.method !== 'POST' || !/^application\/json(?:\s*;\s*charset=utf-8)?$/i.test(type))
      return send(res, 400);
    const address = source(req, trustProxy);
    let client = addresses.get(address);
    if (!client) {
      if (addresses.size >= Math.max(1024, limit * 4)) return send(res, 503);
      client = {address, owners:0, rooms:0, waiting:0, tokens:burst, at:now()};
      addresses.set(address, client);
    }
    // Replies finish a wait rather than starting one.
    if (req.url !== '/v1/reply') {
      if (client.waiting >= waitingPerAddress) return send(res, 429);
      client.waiting++;
      res.once('close', () => { client.waiting--; release(client); });
    } else release(client);
    let body = '';
    for await (const chunk of req) {
      if (body.length + chunk.length > 44500) return send(res, 413);
      body += chunk.toString('latin1');
    }
    if (res.destroyed) return;
    const msg = JSON.parse(body);
    if (req.url === '/v1/listen') return listen(res, msg, client);
    if (!envelope(msg.data)) return send(res, 400);
    if (req.url === '/v1/exchange') {
      if (!exchangeAllowed(client)) return send(res, 429);
      const room = rooms.get(msg.room);
      if (!room) return send(res, 404);
      if (room.pending) return send(res, 503);
      const id = randomBytes(16).toString('hex');
      const q = {id, room, res, data:msg.data};
      room.pending = q;
      requests.set(id, q);
      q.timer = setTimeout(() => finish(q, 504), reply);
      res.on('close', () => { if (requests.has(id)) finish(q, 504); });
      return deliver(room);
    }
    if (req.url === '/v1/reply') {
      const q = requests.get(msg.id);
      if (!q?.delivered || q.room.host.owner !== msg.owner) return send(res, 404);
      finish(q, 200, {data:msg.data});
      return send(res, 200);
    }
    send(res, 404);
  }
  const server = createServer({connectionsCheckingInterval:1000, headersTimeout:5000, requestTimeout:10000, maxHeaderSize:8192},
    (req, res) => handle(req, res).catch(() => send(res, 400)));
  server.maxConnections = limit * 6;
  server.on('close', () => {
    for (const host of owners.values()) retire(host);
    for (const client of addresses.values()) clearTimeout(client.refill);
  });
  return server;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  relay({limit:Number(process.env.ROOM_LIMIT || 8192), trustProxy:process.env.TRUST_PROXY === '1'}).listen(Number(process.env.PORT || 8901), '127.0.0.1');
}
