// node --test shells/photon-web/web/startup.test.mjs
import { test } from "node:test";
import assert from "node:assert/strict";
import {
  WORKER_ERROR_CHANNEL,
  checkIsolation,
  watchWorkers,
  startWatchdog,
} from "./startup.js";

test("checkIsolation rejects missing crossOriginIsolated or SharedArrayBuffer on threaded builds", () => {
  assert.deepEqual(
    checkIsolation(true, { crossOriginIsolated: false, SharedArrayBuffer: function () {} }),
    { reason: "cross-origin isolation required", sticky: false },
  );
  assert.deepEqual(
    checkIsolation(true, { crossOriginIsolated: true, SharedArrayBuffer: undefined }),
    { reason: "SharedArrayBuffer unavailable", sticky: "browser" },
  );
  assert.equal(
    checkIsolation(true, { crossOriginIsolated: true, SharedArrayBuffer: function () {} }),
    null,
  );
  assert.equal(
    checkIsolation(false, { crossOriginIsolated: false, SharedArrayBuffer: undefined }),
    null,
  );
});

test("watchWorkers forwards Worker error events and BroadcastChannel reports to fallback", () => {
  const errors = [];
  const listeners = new Map();
  let broadcastHandler = null;
  let closed = false;

  class FakeWorker {
    constructor(url, opts) {
      this.url = url;
      this.opts = opts;
    }
    addEventListener(type, fn) {
      listeners.set(type, fn);
    }
  }
  class FakeChannel {
    constructor(name) {
      this.name = name;
      assert.equal(name, WORKER_ERROR_CHANNEL);
    }
    set onmessage(fn) { broadcastHandler = fn; }
    close() { closed = true; }
  }

  const env = { Worker: FakeWorker, BroadcastChannel: FakeChannel };
  const stop = watchWorkers((reason) => errors.push(reason), env);

  const worker = new env.Worker("/play/assets/worker.js", { type: "module" });
  assert.equal(worker.url, "/play/assets/worker.js");
  listeners.get("error")?.({ message: "failed to fetch module" });
  listeners.get("messageerror")?.({});
  broadcastHandler?.({ data: "wasm init trapped" });

  assert.deepEqual(errors, [
    "worker failed: failed to fetch module",
    "worker message error",
    "worker failed: wasm init trapped",
  ]);

  stop();
  assert.equal(closed, true);
  assert.equal(env.Worker, FakeWorker);

  // After stop() (called on photon:ready), later worker/channel errors are ignored.
  listeners.get("error")?.({ message: "late session worker error" });
  broadcastHandler?.({ data: "late broadcast" });
  assert.equal(errors.length, 3);
});

test("startWatchdog triggers fallback after timeout unless cancelled by ready", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] });
  const timeouts = [];
  const cancel1 = startWatchdog((reason) => timeouts.push(reason), 5000);
  t.mock.timers.tick(4999);
  assert.deepEqual(timeouts, []);
  t.mock.timers.tick(1);
  assert.deepEqual(timeouts, ["startup timed out after 5 s"]);
  cancel1();

  // Cancelled before timeout -> never fires.
  const timeouts2 = [];
  const cancel2 = startWatchdog((reason) => timeouts2.push(reason), 5000);
  t.mock.timers.tick(2000);
  cancel2();
  t.mock.timers.tick(10_000);
  assert.deepEqual(timeouts2, []);
});

test("startWatchdog pauses while the document is hidden and resumes when visible", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] });
  const listeners = new Set();
  const fakeDoc = {
    visibilityState: "hidden",
    addEventListener(type, fn) {
      if (type === "visibilitychange") listeners.add(fn);
    },
    removeEventListener(type, fn) {
      if (type === "visibilitychange") listeners.delete(fn);
    },
    setVisibility(state) {
      this.visibilityState = state;
      for (const fn of [...listeners]) fn();
    },
  };

  const timeouts = [];
  const cancel = startWatchdog((reason) => timeouts.push(reason), 5000, { doc: fakeDoc });

  // Hidden for 30 s: watchdog does not fire while backgrounded.
  t.mock.timers.tick(30_000);
  assert.deepEqual(timeouts, []);

  // Visible for 3 s, then hidden again for 30 s: still 2 s remaining.
  fakeDoc.setVisibility("visible");
  t.mock.timers.tick(3000);
  assert.deepEqual(timeouts, []);
  fakeDoc.setVisibility("hidden");
  t.mock.timers.tick(30_000);
  assert.deepEqual(timeouts, []);

  // Visible again: fires after the remaining 2 s.
  fakeDoc.setVisibility("visible");
  t.mock.timers.tick(1999);
  assert.deepEqual(timeouts, []);
  t.mock.timers.tick(1);
  assert.deepEqual(timeouts, ["startup timed out after 5 s"]);
  assert.equal(listeners.size, 0, "visibility listener removed after firing");
  cancel();
});
