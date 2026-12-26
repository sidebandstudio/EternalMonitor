// A rendezvous for the hosted page. Run behind the site's HTTPS endpoint.
// Each browser request waits for the PC's response. Nothing goes to disk.
import {randomBytes} from 'node:crypto';
import {createServer} from 'node:http';
import {pathToFileURL} from 'node:url';

const key = s => typeof s === 'string' && /^[0-9a-f]{32}$/.test(s);
const short = s => typeof s === 'string' && /^[0-9a-f]{8}$/.test(s);
const envelope = s => typeof s === 'string' && /^[a-zA-Z0-9+/=]{1,44000}$/.test(s);
const send = (res, status, body = {}) => {
  if (res.writableEnded || res.destroyed) return;
  res.writeHead(status, {'content-type':'application/json', 'cache-control':'no-store',
    'x-content-type-options':'nosniff'}).end(JSON.stringify(body));
};

export function relay({limit = 512, life = 12000, poll = 3000, reply = 8000} = {}) {
  const rooms = new Map(), owners = new Map(), requests = new Map();
  const counts = [0, 0];
  function finish(q, status, body) {
    clearTimeout(q.timer);
    requests.delete(q.id);
    q.room.pending = null;
    send(q.res, status, body);
  }
  function retire(host) {
    clearTimeout(host.expiry);
    if (host.listener) send(host.listener, 200);
    for (const room of host.rooms) {
      if (room.pending) finish(room.pending, 404);
      rooms.delete(room.name);
    }
    counts[host.kind] -= host.rooms.length;
    owners.delete(host.owner);
  }
  function deliver(room) {
    const {host, pending:q} = room;
    if (!q || !host.listener || q.delivered) return;
    q.delivered = true;
    send(host.listener, 200, {id:q.id, room:room.name, data:q.data});
    host.listener = null;
  }
  function listen(res, {rooms:names, owner}) {
    if (!key(owner) || !Array.isArray(names) || names.length > 32 ||
        new Set(names).size !== names.length) return send(res, 400);
    let host = owners.get(owner);
    if (!names.length) {
      if (host) retire(host);
      return send(res, 200);
    }
    const kind = Number(key(names[0]));
    if (!names.every(kind ? key : short)) return send(res, 400);
    if (names.some(name => rooms.has(name) && rooms.get(name).host !== host)) return send(res, 409);
    if (host && (host.rooms.length !== names.length || !names.every(name => rooms.has(name)))) {
      retire(host);
      host = null;
    }
    if (!host) {
      if (counts[kind] + names.length > limit) return send(res, 503);
      host = {owner, kind, rooms:[]};
      for (const name of names) {
        const room = {host, name};
        rooms.set(name, room);
        host.rooms.push(room);
      }
      counts[kind] += names.length;
      owners.set(owner, host);
    }
    clearTimeout(host.expiry);
    host.expiry = setTimeout(() => retire(host), life).unref();
    if (host.listener) send(host.listener, 200);
    host.listener = res;
    const deadline = setTimeout(() => send(res, 200), poll);
    res.on('close', () => {
      clearTimeout(deadline);
      if (host.listener === res) host.listener = null;
    });
    host.rooms.forEach(deliver);
  }
  async function handle(req, res) {
    const type = req.headers['content-type'] || '';
    if (req.method !== 'POST' || !/^application\/json(?:\s*;\s*charset=utf-8)?$/i.test(type))
      return send(res, 400);
    let body = '';
    for await (const chunk of req) {
      if (body.length + chunk.length > 44500) return send(res, 413);
      body += chunk.toString('latin1');
    }
    const msg = JSON.parse(body);
    if (req.url === '/v1/listen') return listen(res, msg);
    if (!envelope(msg.data)) return send(res, 400);
    if (req.url === '/v1/exchange') {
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
  const server = createServer({headersTimeout:5000, requestTimeout:10000, maxHeaderSize:8192},
    (req, res) => handle(req, res).catch(() => send(res, 400)));
  server.maxConnections = limit * 6;
  server.on('close', () => { for (const host of owners.values()) retire(host); });
  return server;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  relay().listen(Number(process.env.PORT || 8901), '127.0.0.1');
}
