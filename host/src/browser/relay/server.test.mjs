import assert from 'node:assert/strict';
import {once} from 'node:events';
import {test} from 'node:test';
import {relay} from './server.mjs';

async function fixture(t, opts) {
  const server = relay(opts).listen(0, '127.0.0.1');
  await once(server, 'listening');
  t.after(() => { server.close(); server.closeAllConnections(); });
  const post = async (path, body, type = 'application/json') => {
    const r = await fetch('http://127.0.0.1:' + server.address().port + '/v1/' + path, {
      method: 'POST', headers: {'content-type':type}, body: JSON.stringify(body)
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
