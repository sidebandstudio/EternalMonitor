// Run with node --test scripts/browser_page.test.mjs. No host or display required.
import assert from 'node:assert/strict';
import test from 'node:test';
import {readFile} from 'node:fs/promises';

async function page(name) {
  const file = new URL('../host/src/browser/page/' + name + '.js', import.meta.url);
  return import('data:text/javascript;base64,' + (await readFile(file)).toString('base64'));
}

test('a screen reports its pixels and preserves its shape at lower resolution', async () => {
  const {screenSize} = await page('connection');
  assert.deepEqual(screenSize({width: 1024, height: 768}, 2, false), {width: 2048, height: 1536});
  assert.deepEqual(screenSize({width: 1080, height: 1920}, 2, true), {width: 1080, height: 1920});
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
