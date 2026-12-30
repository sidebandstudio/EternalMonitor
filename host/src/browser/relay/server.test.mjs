import assert from 'node:assert/strict';
import {once} from 'node:events';
import {test} from 'node:test';
import {relay} from './server.mjs';

async function fixture(t, opts) {
  const server = relay(opts).listen(0, '127.0.0.1');
  await once(server, 'listening');
  t.after(() => { server.close(); server.closeAllConnections(); });
  const post = async (path, body, type = 'application/json', from) => {
    const r = await fetch('http://127.0.0.1:' + server.address().port + '/v1/' + path, {
      method: 'POST', headers: {'content-type':type, ...(from ? {'x-forwarded-for':from} : {})}, body: JSON.stringify(body)
    });
    return {status: r.status, body: await r.json()};
  };
  return post;
}

const room = 'af012f51', saved = 'ad'.repeat(16), owner = '13'.repeat(16);
const listen = {rooms:[room], owner};

test('a room forwards one envelope each way and then closes', async t => {
  const post = await fixture(t);
  const waiting = post('listen', listen);
  const browser = post('exchange', {room, data:'AQID'});
  const {body} = await waiting;
  assert.equal(body.room, room);
  assert.equal(body.data, 'AQID');
  assert.equal((await post('reply', {owner, id:body.id, data:'BAUG'})).status, 200);
  assert.deepEqual(await browser, {status:200, body:{data:'BAUG'}});
  assert.equal((await post('reply', {owner, id:body.id, data:'BAUG'})).status, 404);
  await post('listen', {owner, rooms:[]});
  assert.equal((await post('exchange', {room, data:'AQID'})).status, 404);
});

test('saved connections get their own capacity', async t => {
  const post = await fixture(t, {limit:1, poll:60});
  await post('listen', listen);
  assert.equal((await post('listen', {owner:'f'.repeat(32), rooms:['12345678']})).status, 503);
  assert.equal((await post('listen', {owner:'b'.repeat(32), rooms:[saved]})).status, 200);
});

test('rooms and messages have limits', async t => {
  const post = await fixture(t, {poll:20, life:90, reply:60});
  assert.equal((await post('exchange', {room, data:'a'.repeat(48000)})).status, 413);
  assert.equal((await post('exchange', {room, data:'AQID'})).status, 404);
  await post('listen', listen);
  assert.equal((await post('listen', {...listen, owner:'a'.repeat(32)})).status, 409);
  assert.equal((await post('exchange', {room, data:'AQID'})).status, 504);
  await new Promise(done => setTimeout(done, 100));
  assert.equal((await post('exchange', {room, data:'AQID'})).status, 404);
});

test('the PC can label its JSON as UTF-8', async t => {
  const post = await fixture(t, {poll:10});
  const type = 'application/json; charset=utf-8';
  assert.equal((await post('listen', listen, type)).status, 200);
  assert.equal((await post('listen', {owner, rooms:[]}, type)).status, 200);
});

const first = '192.0.2.1', other = '192.0.2.2';
const another = {owner:'d'.repeat(32), rooms:['76543210']};
const message = {room, data:'AQID'};

for (const limit of ['roomsPerAddress', 'ownersPerAddress']) {
  test(limit + ' leaves space for another address and releases space on close', async t => {
    const post = await fixture(t, {trustProxy:true, poll:10, [limit]:1});
    const send = (body, from=first) => post('listen', body, undefined, from);
    assert.equal((await send(listen)).status, 200);
    assert.equal((await send(listen)).status, 200);
    assert.equal((await send(another)).status, 429);
    assert.equal((await send(another,other)).status, 200);
    await send({...listen, rooms:[]});
    assert.equal((await send({...another, owner:'b'.repeat(32), rooms:['10101010']})).status, 200);
  });
}

test('an address has room for a limited number of waiting requests', async t => {
  const post = await fixture(t, {trustProxy:true, waitingPerAddress:1, poll:50});
  await post('listen', listen, undefined, first);
  const waiting = post('listen', listen, undefined, first);
  // A reply is not a wait. It can finish an exchange even at the limit.
  const exchange = post('exchange', message, undefined, other);
  const {body} = await waiting;
  assert.equal((await post('listen', another, undefined, other)).status, 429);
  assert.equal((await post('reply', {owner,id:body.id,data:'BAUG'}, undefined, other)).status, 200);
  assert.equal((await exchange).status, 200);
});

test('an exchange allowance is shared within one IPv6 network and refills', async t => {
  let time = 0;
  const post = await fixture(t, {trustProxy:true, burst:1, now:()=>time});
  const send = from => post('exchange', message, undefined, from);
  assert.equal((await send('2001:db8::1')).status, 404);
  assert.equal((await send('192.0.2.1, 2001:0db8:0:0:1::3')).status, 429);
  assert.equal((await send('2001:db8:1::1')).status, 404);
  time = 2000;
  assert.equal((await send('2001:db8::1')).status, 404);
});

test('direct connections use the socket address', async t => {
  const post = await fixture(t, {burst:1});
  assert.equal((await post('exchange', message, undefined, first)).status, 404);
  assert.equal((await post('exchange', message, undefined, other)).status, 429);
});

test('a change of room list still counts all its rooms', async t => {
  const post = await fixture(t, {roomsPerAddress:1, poll:10});
  assert.equal((await post('listen',listen)).status, 200);
  assert.equal((await post('listen',{...listen,rooms:[room,'23456789']})).status,429);
  assert.equal((await post('listen',listen)).status, 200);
});

test('room capacity must fit the server bounds', () => {
  for (const limit of [0, 65537, 1.5, NaN]) assert.throws(() => relay({limit}), RangeError);
});

test('an IPv4 address has one allowance in either notation', async t => {
  const post = await fixture(t, {trustProxy:true, burst:1});
  assert.equal((await post('exchange', message, undefined, first)).status, 404);
  assert.equal((await post('exchange', message, undefined, '::ffff:' + first)).status, 429);
});

test('only a returning listener can ask for a longer wait', async t => {
  const post = await fixture(t, {poll:10, savedPoll:120, life:60});
  const start = performance.now();
  await post('listen', {owner, rooms:[saved], hold:true});
  assert.ok(performance.now() - start >= 100);
  const pending = post('exchange', {room:saved, data:'AQID'});
  const {body} = await post('listen', {owner, rooms:[saved], hold:true});
  assert.equal(body.room, saved);
  await post('reply', {owner,id:body.id,data:'BAUG'});
  assert.equal((await pending).status, 200);
});

test('the PC keeps its other saved places when one is already in use', async t => {
  const post = await fixture(t, {poll:10, limit:2, roomsPerAddress:2});
  const other = 'f1'.repeat(16);
  assert.equal((await post('listen', {owner, rooms:[saved]})).status, 200);
  const second = {owner:another.owner, rooms:[saved, other]};
  assert.equal((await post('listen', second)).status, 200);
  assert.equal((await post('listen', {owner, rooms:[]})).status, 200);
  assert.equal((await post('listen', second)).status, 200);
  assert.equal((await post('listen', {owner, rooms:[other]})).status, 409);
});
