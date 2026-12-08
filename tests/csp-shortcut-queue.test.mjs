import test from "node:test";
import assert from "node:assert/strict";
import { createCspShortcutQueue } from "../src/csp-shortcut-queue.js";

function setup(t) {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const reads = [];
  const writes = [];
  let ready = true;
  let time = 0;
  const queue = createCspShortcutQueue({
    canStart: () => ready,
    refresh: (target) => new Promise((resolve) => reads.push({ target, resolve })),
    apply: (batch, sample) => writes.push([batch.actions, sample]),
    now: () => time,
  });
  return {
    queue, reads, writes,
    tick: () => t.mock.timers.tick(30),
    wait: (ms) => { time += ms; },
    ready: (value) => { ready = value; },
  };
}

test("repeats share a fresh sample and additional presses start a new batch", async (t) => {
  const { queue, reads, writes, tick } = setup(t);
  queue.push("hue_next", "1");
  queue.push("hue_next", "1");
  tick();
  queue.push("light_up", "1");
  assert.equal(reads.length, 1);
  reads[0].resolve("fresh color");
  await Promise.resolve();
  assert.deepEqual(writes, [[["hue_next", "hue_next"], "fresh color"]]);
  tick();
  reads[1].resolve(null);
  await Promise.resolve();
  assert.equal(writes.length, 1);
  assert.equal(queue.active, false);
});

test("hiding or changing CSP windows invalidates an in-flight shortcut read", async (t) => {
  const { queue, reads, writes, tick } = setup(t);
  queue.push("light_up", "1");
  tick();
  queue.push("chroma_up", "2");
  reads[0].resolve("stale color");
  await Promise.resolve();
  tick();
  assert.equal(reads[1].target, "2");
  queue.clear();
  reads[1].resolve("now hidden");
  await Promise.resolve();
  assert.deepEqual(writes, []);
  assert.equal(queue.active, false);
});

test("blocked input expires while a local write is pending", (t) => {
  const { queue, reads, tick, wait, ready } = setup(t);
  ready(false);
  queue.push("light_down", "1");
  tick();
  wait(600);
  ready(true);
  tick();
  assert.deepEqual(reads, []);
  assert.equal(queue.active, false);
});
