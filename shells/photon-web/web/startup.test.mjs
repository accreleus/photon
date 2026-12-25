// node --test shells/photon-web/web/startup.test.mjs
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import {
  WORKER_ERROR_CHANNEL,
  BUILD_FAILURE_MS,
  checkIsolation,
  watchWorkers,
  startWatchdog,
  checkClassicFlag,
  rememberClassicChoice,
  rememberBuildFailure,
  probeRenderer,
  buildDeviceFacts,
  fallbackStickyForError,
  loadAnewOnReturn,
} from "./startup.js";
import { CLASSIC_KEY } from "./routes.js";

test("checkIsolation rejects missing crossOriginIsolated or SharedArrayBuffer on threaded builds", () => {
  assert.deepEqual(
    checkIsolation(true, { crossOriginIsolated: false, SharedArrayBuffer: function () {} }),
    { reason: "cross-origin isolation required", sticky: false },
  );
  assert.deepEqual(
    checkIsolation(true, { crossOriginIsolated: true, SharedArrayBuffer: undefined }),
    { reason: "SharedArrayBuffer unavailable", sticky: "build" },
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

function memoryStore(entries = {}) {
  const map = new Map(Object.entries(entries));
  return {
    getItem: (k) => (map.has(k) ? map.get(k) : null),
    setItem: (k, v) => map.set(k, String(v)),
    removeItem: (k) => map.delete(k),
  };
}

test("a failed renderer probe falls back without persisting classic", async () => {
  const store = memoryStore();
  assert.equal(
    checkClassicFlag(store, { params: new URLSearchParams(), build: "/play/assets/photon-a.js" }),
    false,
  );
  const noGpuEnv = {
    WebAssembly: {},
    navigator: {},
    document: { createElement: () => ({ getContext: () => null }) },
  };
  assert.equal(await probeRenderer(noGpuEnv), null);
  assert.equal(store.getItem(CLASSIC_KEY), null, "failed probe must not write classic key");
});

test("build-failure markers redirect for the same build within 24 h and clear otherwise", () => {
  const t0 = Date.parse("2026-12-22T00:00:00.000Z");
  const buildA = "/play/assets/photon-a.js";
  const buildB = "/play/assets/photon-b.js";

  // Same build within 24 h -> redirects to classic and keeps marker.
  const sameBuild = memoryStore();
  rememberBuildFailure(sameBuild, "wasm: compile failed", buildA, t0);
  assert.equal(
    checkClassicFlag(sameBuild, { build: buildA, now: t0 + BUILD_FAILURE_MS - 1 }),
    true,
  );
  assert.ok(sameBuild.getItem(CLASSIC_KEY), "active build marker is preserved");

  // Different build id -> does not redirect and clears marker.
  const otherBuild = memoryStore();
  rememberBuildFailure(otherBuild, "wasm: compile failed", buildA, t0);
  assert.equal(
    checkClassicFlag(otherBuild, { build: buildB, now: t0 + 1_000 }),
    false,
  );
  assert.equal(otherBuild.getItem(CLASSIC_KEY), null, "old-build marker is cleared");

  // Same build older than 24 h -> does not redirect and clears marker.
  const expired = memoryStore();
  rememberBuildFailure(expired, "wasm: compile failed", buildA, t0);
  assert.equal(
    checkClassicFlag(expired, { build: buildA, now: t0 + BUILD_FAILURE_MS }),
    false,
  );
  assert.equal(expired.getItem(CLASSIC_KEY), null, "expired build marker is cleared");
});

test("legacy browser keys preserve explicit choices by migrating to choice and delete probe/plain keys", () => {
  // Old explicit classic choices (`kind: "browser"` with reason "chosen" or "asked for") are
  // preserved and migrated to `kind: "choice"`.
  for (const reason of ["chosen", "asked for"]) {
    const store = memoryStore({
      [CLASSIC_KEY]: JSON.stringify({
        reason,
        kind: "browser",
        build: "/play/assets/photon-old.js",
        at: "2026-12-01T00:00:00.000Z",
      }),
    });
    assert.equal(
      checkClassicFlag(store, { build: "/play/assets/photon-new.js" }),
      true,
      `legacy explicit choice (${reason}) must stay active`,
    );
    const migrated = JSON.parse(store.getItem(CLASSIC_KEY));
    assert.equal(migrated.kind, "choice");
    assert.equal(migrated.reason, reason);
  }

  // Other legacy `kind: "browser"` entries (failed probe / graphics unavailable) are deleted.
  const probeLegacy = memoryStore({
    [CLASSIC_KEY]: JSON.stringify({
      reason: "no WebGPU or WebGL2",
      kind: "browser",
      build: "/play/assets/photon-old.js",
      at: "2026-12-01T00:00:00.000Z",
    }),
  });
  assert.equal(checkClassicFlag(probeLegacy, { build: "/play/assets/photon-new.js" }), false);
  assert.equal(probeLegacy.getItem(CLASSIC_KEY), null, "stale browser probe key is cleared");

  // Legacy plain-string entries (non-JSON) are deleted.
  const plainLegacy = memoryStore({ [CLASSIC_KEY]: "1" });
  assert.equal(checkClassicFlag(plainLegacy, { build: "/play/assets/photon-new.js" }), false);
  assert.equal(plainLegacy.getItem(CLASSIC_KEY), null, "plain-string legacy key is cleared");
});

test("an explicit classic choice is remembered until ?classic=0 clears it", () => {
  const store = memoryStore();
  rememberClassicChoice(store, "chosen", "/play/assets/photon-a.js", Date.parse("2026-12-22T00:00:00Z"));
  const stored = JSON.parse(store.getItem(CLASSIC_KEY));
  assert.equal(stored.kind, "choice");

  assert.equal(
    checkClassicFlag(store, { params: new URLSearchParams(), build: "/play/assets/photon-b.js" }),
    true,
  );

  // `?classic=0` clears the explicit choice.
  assert.equal(
    checkClassicFlag(store, { params: new URLSearchParams("classic=0"), build: "/play/assets/photon-b.js" }),
    false,
  );
  assert.equal(store.getItem(CLASSIC_KEY), null);
});

test("probeRenderer requires a WebGPU adapter and device, and buildDeviceFacts pins webgpu to the probe outcome", async () => {
  let destroyed = 0;
  const webgpuEnv = {
    WebAssembly: {},
    navigator: {
      gpu: {
        requestAdapter: async () => ({
          requestDevice: async () => ({ destroy() { destroyed += 1; } }),
        }),
      },
    },
    document: { createElement: () => ({ getContext: () => null }) },
  };
  const renderer = await probeRenderer(webgpuEnv);
  assert.deepEqual(renderer, { renderer: "webgpu", webgpuHardware: true });
  assert.equal(destroyed, 1, "temporary probe device is destroyed");
  assert.deepEqual(
    buildDeviceFacts("dev-1", { hevc: false, av1: true, maxHeight: 2160 }, renderer),
    { key: "dev-1", hevc: false, av1: true, maxHeight: 2160, webgpu: true },
  );

  // Adapter returned, but requestDevice fails -> falls through to webgl2 and webgpu is false.
  let glLost = 0;
  const webglFallbackEnv = {
    WebAssembly: {},
    navigator: {
      gpu: {
        requestAdapter: async () => ({
          requestDevice: async () => { throw new Error("device lost"); },
        }),
      },
    },
    document: {
      createElement: () => ({
        getContext: (kind) => (kind === "webgl2"
          ? { getExtension: () => ({ loseContext() { glLost += 1; } }) }
          : null),
      }),
    },
  };
  const fallback = await probeRenderer(webglFallbackEnv);
  assert.deepEqual(fallback, { renderer: "webgl2", webgpuHardware: false });
  assert.equal(glLost, 1);
  assert.deepEqual(
    buildDeviceFacts("dev-1", { hevc: false, av1: false, maxHeight: 1080 }, fallback),
    { key: "dev-1", hevc: false, av1: false, maxHeight: 1080, webgpu: false },
  );
  assert.equal(buildDeviceFacts("dev-1", { hevc: false, av1: false, maxHeight: 1080 }, null).webgpu, false);
});

test("a software/fallback WebGPU adapter still selects renderer webgpu but sets webgpu fact false", async () => {
  for (const adapter of [
    {
      info: { isFallbackAdapter: true },
      requestDevice: async () => ({ destroy() {} }),
    },
    {
      isFallbackAdapter: true,
      requestDevice: async () => ({ destroy() {} }),
    },
  ]) {
    const env = {
      WebAssembly: {},
      navigator: { gpu: { requestAdapter: async () => adapter } },
      document: { createElement: () => ({ getContext: () => null }) },
    };
    const probe = await probeRenderer(env);
    assert.equal(probe?.renderer, "webgpu");
    assert.equal(probe?.webgpuHardware, false);
    const facts = buildDeviceFacts("dev-1", { hevc: false, av1: false, maxHeight: 1080 }, probe);
    assert.equal(facts.webgpu, false, "software adapter must not claim webgpu capability");
  }
});

test("fallbackStickyForError pins deterministic wasm compile/link/runtime errors per build and leaves network errors non-sticky", () => {
  assert.equal(fallbackStickyForError(new WebAssembly.CompileError("bad magic")), "build");
  assert.equal(fallbackStickyForError(new WebAssembly.LinkError("missing import")), "build");
  assert.equal(fallbackStickyForError(new WebAssembly.RuntimeError("unreachable")), "build");
  assert.equal(fallbackStickyForError(new TypeError("HTTP 503")), false);
  assert.equal(fallbackStickyForError(new Error("transient")), false);
});

/** A page as [loadAnewOnReturn] sees it: what was done, in order, with the listeners the module
 *  adds later (its record for a reload), and whether the page is drawn. */
function page({ hideThrows = false } = {}) {
  const target = new EventTarget();
  const seen = { done: [], drawn: true };
  loadAnewOnReturn(target, {
    hide: () => {
      seen.done.push("hide");
      if (hideThrows) throw new Error("made-up failure");
      seen.drawn = false;
    },
    reload: () => seen.done.push("reload"),
  });
  target.addEventListener("pagehide", () => seen.done.push("module: record"));
  target.addEventListener("pageshow", () => seen.done.push("module: shown"));
  const send = (type, persisted) =>
    target.dispatchEvent(Object.assign(new Event(type), { persisted }));
  return { seen, send };
}

test("a page shown for the first time is as it was, and does not load itself again", () => {
  for (const persisted of [false, undefined]) {
    const { seen, send } = page();
    send("pageshow", persisted);
    assert.deepEqual(seen, { done: ["module: shown"], drawn: true });
  }
});

test("a page that goes away is taken off the screen, and the module still writes its record", () => {
  for (const persisted of [false, true]) {
    const { seen, send } = page();
    send("pageshow", false);
    send("pagehide", persisted);
    assert.deepEqual(seen, { done: ["module: shown", "hide", "module: record"], drawn: false });
  }
});

test("a page the browser returns to loads anew, once, and is not drawn before that", () => {
  // Whatever the event says: the page was hidden as it went, so it may not stay.
  for (const persisted of [true, false, undefined]) {
    const { seen, send } = page();
    send("pagehide", persisted);
    seen.done.length = 0;
    send("pageshow", persisted);
    assert.deepEqual(seen, { done: ["hide", "reload"], drawn: false });
  }
});

test("a page the browser says it kept loads anew, also when nothing said it went away", () => {
  const { seen, send } = page();
  send("pageshow", true);
  assert.deepEqual(seen, { done: ["hide", "reload"], drawn: false });
});

test("the load of a return leaves the module's record as it was when the page was left", () => {
  const { seen, send } = page();
  send("pagehide", true);
  send("pageshow", true);
  seen.done.length = 0;
  send("pagehide", false);
  assert.deepEqual(seen.done, [], "not written afresh");
});

test("a page that cannot be hidden still loads anew", () => {
  const { seen, send } = page({ hideThrows: true });
  send("pagehide", true);
  send("pageshow", true);
  assert.deepEqual(seen.done, ["hide", "module: record", "hide", "reload"]);
});

test("the bootstrap listens for a return before anything can leave the page or start the module", () => {
  const text = readFileSync(new URL("./bootstrap.js", import.meta.url), "utf8");
  const at = (part) => {
    const index = text.indexOf(part);
    assert.ok(index >= 0, part);
    return index;
  };
  const listens = at("loadAnewOnReturn(globalThis, {");
  assert.ok(listens < at("if (checkClassicFlag("));
  assert.ok(listens < at("if (!leaving && !fixture && !webToken("));
  assert.ok(listens < at("await glue.default("));
  assert.ok(listens < at("if (!leaving) boot();"));
  assert.equal(text.match(/addEventListener\("page(?:hide|show)"/g), null);
});

test("a page that went away does nothing else: no sign-in page, no classic view, no store touched", () => {
  const text = readFileSync(new URL("./bootstrap.js", import.meta.url), "utf8");
  const body = (start, end) => {
    const from = text.indexOf(start);
    assert.ok(from >= 0, start);
    return text.slice(from, text.indexOf(end, from));
  };
  // The bootstrap's own functions, run on a made-up page.
  const run = new Function("env", `
    const { document, localStorage, sessionStorage, location, loadAnewOnReturn, globalThis } = env;
    const TOKEN_KEY = "t", EXPIRES_KEY = "e", USER_KEY = "u", fixture = false, stay = false;
    const here = "/play", classic = "/app", loginPath = () => "/login", console = { warn() {} };
    const setClassic = () => env.did.push("classic view kept");
    let leaving = false, cancelWatchdog = () => {}, stopWatchingWorkers = () => {};
    ${body("function fallBack(", "\n}\n")}\n}
    ${body("function signIn(", "\n}\n")}\n}
    ${body("loadAnewOnReturn(globalThis, {", "\n});")}\n});
    return { fallBack, signIn };
  `);
  const page = () => {
    const did = [];
    const target = new EventTarget();
    const store = { removeItem: (key) => did.push(`removed ${key}`) };
    const env = {
      did, loadAnewOnReturn, globalThis: target, localStorage: store, sessionStorage: store,
      document: { documentElement: { style: {}, dataset: {} } },
      location: { replace: (to) => did.push(`to ${to}`), reload: () => did.push("reload") },
    };
    return { did, target, env, ...run(env) };
  };
  // The page as it runs: a refused sign-in goes to the sign-in page.
  const running = page();
  running.signIn(true);
  assert.equal(running.did.at(-1), "to /login");
  // The same after it went away and is shown again.
  const returned = page();
  returned.target.dispatchEvent(new Event("pagehide"));
  returned.target.dispatchEvent(new Event("pageshow"));
  returned.signIn(true);
  returned.fallBack("graphics device lost", "build");
  assert.deepEqual(returned.did, ["reload"]);
  assert.equal(returned.env.document.documentElement.style.visibility, "hidden");
});
