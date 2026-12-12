import { test } from 'node:test';
import assert from 'node:assert/strict';
import { LEAD, MAX_AHEAD, RdpAudio, deinterleave, startAt } from './rdpAudio.ts';

test('blocks follow each other, a dry or overlong queue starts over', () => {
  assert.equal(startAt(10, 0), 10 + LEAD, 'first block');
  assert.equal(startAt(10, 10.3), 10.3, 'right after the queued ones');
  assert.equal(startAt(10, 9.9), 10 + LEAD, 'the queue ran dry');
  assert.equal(startAt(10, 10 + MAX_AHEAD + 0.1), 10 + LEAD, 'too far ahead: latency is cut');
});

test('interleaved 16-bit samples split into channels', () => {
  // Left 0x4000 (0.5), right -0x8000 (-1), then left 0, right 0x7fff; a stray byte is ignored.
  const pcm = new Uint8Array([0x00, 0x40, 0x00, 0x80, 0x00, 0x00, 0xff, 0x7f, 0x01]);
  const [l, r] = deinterleave(pcm, 2);
  assert.deepEqual([...l], [0.5, 0]);
  assert.deepEqual([...r], [-1, 0x7fff / 32768]);
  assert.deepEqual([...deinterleave(new Uint8Array([0x00, 0x40]), 1)[0]], [0.5]);
});

test('a server sending faster than real time never keeps more than about MAX_AHEAD queued', () => {
  // A stand-in for WebAudio whose clock never moves: every block arrives "at once".
  let playing = 0;
  let latest = 0;
  class Ctx {
    state = 'running';
    currentTime = 0;
    destination = {};
    createBuffer(_c: number, frames: number, rate: number) {
      return { duration: frames / rate, copyToChannel() {} };
    }
    createBufferSource() {
      let on = false;
      return {
        buffer: null, onended: null, connect() {},
        start(at: number) { on = true; playing++; latest = Math.max(latest, at); },
        stop() { if (on) { on = false; playing--; } },
      };
    }
    close() { return Promise.resolve(); }
  }
  (globalThis as { AudioContext?: unknown }).AudioContext = Ctx;
  const audio = new RdpAudio();
  const block = new Uint8Array(4410 * 4); // 0.1 s of 44.1 kHz stereo
  for (let i = 0; i < 200; i++) audio.play(44_100, 2, block); // 20 s of sound
  assert.ok(playing <= Math.ceil(MAX_AHEAD / 0.1) + 2, `${playing} blocks still queued`);
  assert.ok(latest <= MAX_AHEAD + 0.2, `queued up to ${latest} s ahead`);
  delete (globalThis as { AudioContext?: unknown }).AudioContext;
});
