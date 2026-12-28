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
  dropHeldKeys,
  keepTabInSession,
  startAnewWhenRestored,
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

/** A page's keys: [dropHeldKeys] listening first, then what reaches the rest of the page. */
function keysPage() {
  const target = new EventTarget();
  dropHeldKeys(target);
  const seen = [];
  for (const type of ["keydown", "keyup"]) {
    target.addEventListener(type, (event) => seen.push(`${type} ${event.code}`), true);
  }
  const send = (type, code, repeat = false) => {
    const event = Object.assign(new Event(type, { cancelable: true }), { code, repeat });
    target.dispatchEvent(event);
    return event.defaultPrevented;
  };
  return { seen, send };
}

test("a key held since before the page opened reaches nothing, its release included", () => {
  for (const code of ["Enter", "Space"]) {
    const { seen, send } = keysPage();
    assert.equal(send("keydown", code, true), true);
    assert.equal(send("keydown", code, true), true);
    assert.equal(send("keyup", code), true);
    assert.deepEqual(seen, []);
    // Pressed again on the page: the press, its repeats and its release are the page's.
    assert.equal(send("keydown", code), false);
    assert.equal(send("keydown", code, true), false);
    assert.equal(send("keyup", code), false);
    assert.deepEqual(seen, [`keydown ${code}`, `keydown ${code}`, `keyup ${code}`]);
    // Its press is over: a second release, or repeats out of nowhere, are not.
    assert.equal(send("keyup", code), true);
    assert.equal(send("keydown", code, true), true);
    assert.equal(seen.length, 3);
  }
});

test("another key's press does not let a held one through", () => {
  const { seen, send } = keysPage();
  send("keydown", "Enter", true);
  send("keydown", "ShiftLeft");
  send("keydown", "Enter", true);
  send("keyup", "Enter");
  send("keyup", "ShiftLeft");
  assert.deepEqual(seen, ["keydown ShiftLeft", "keyup ShiftLeft"]);
});

test("the bootstrap drops held keys before the page listens to any", () => {
  const bootstrap = readFileSync(new URL("./bootstrap.js", import.meta.url), "utf8");
  const at = (call) => {
    const found = bootstrap.indexOf(call);
    assert.notEqual(found, -1, call);
    return found;
  };
  assert.ok(at("dropHeldKeys(globalThis);") < at("media.install(glue);"));
  assert.ok(at("media.install(glue);") < at("await glue.default("));
});

/** A page [keepTabInSession] listens on. `press` sends a key from the element `from` (its tag name),
 *  as the browser does once the app has had it, and answers whether the browser's own action is
 *  prevented and whether the event went on. */
function tabPage(session) {
  const target = new EventTarget();
  const root = { dataset: session ? { photonSession: "" } : {} };
  keepTabInSession(target, root);
  let heard = 0;
  target.addEventListener("keydown", () => { heard += 1; });
  const press = (key, held = {}, from = "TEXTAREA", takenByApp = false) => {
    const event = Object.assign(new Event("keydown", { bubbles: true, cancelable: true }),
      { key, shiftKey: false, ctrlKey: false, altKey: false, metaKey: false, ...held });
    // "NODE": an element that stands for a control or the picture, for a screen reader.
    const target_ = from === "NODE" ? { tagName: "DIV", closest: (what) => (what === "[data-node]" ? {} : null) }
      : { tagName: from, closest: () => null };
    Object.defineProperty(event, "target", { value: target_ });
    if (takenByApp) event.preventDefault();
    const before = heard;
    target.dispatchEvent(event);
    assert.equal(heard, before + 1, "the event goes on");
    return event.defaultPrevented;
  };
  return { root, press };
}

// #495: from the picture nobody in the app takes Tab, and the browser moved its focus off the
// element that hears the keys: the session's shortcuts were dead.
test("in a session Tab does not move the browser's focus off the app, however often", () => {
  const { press } = tabPage(true);
  for (const shiftKey of [false, true]) {
    for (let time = 1; time <= 3; time++) {
      assert.equal(press("Tab", { shiftKey }), true, `shift ${shiftKey}, time ${time}`);
    }
  }
  assert.equal(press("Tab", {}, "NODE"), true, "from an element for a screen reader");
  // From the element a secure text field has, too; and a Tab the app took stays taken.
  assert.equal(press("Tab", {}, "INPUT"), true);
  assert.equal(press("Tab", {}, "TEXTAREA", true), true);
});

test("in a session every other key, and Tab with another modifier, is as before", () => {
  const { press } = tabPage(true);
  for (const key of [" ", "Enter", "Escape", "F6", "q", "ArrowRight"]) {
    assert.equal(press(key), false, key);
  }
  for (const held of [{ ctrlKey: true }, { altKey: true }, { metaKey: true }, { ctrlKey: true, shiftKey: true }]) {
    assert.equal(press("Tab", held), false, JSON.stringify(held));
  }
});

test("in a session Tab from outside the app is the browser's: it is the way back in", () => {
  const { press } = tabPage(true);
  for (const from of ["BODY", "HTML", "CANVAS", "A"]) {
    assert.equal(press("Tab", {}, from), false, from);
    assert.equal(press("Tab", { shiftKey: true }, from), false, from);
  }
});

test("outside a session Tab leaves the app as before, and once a session is over", () => {
  const { root, press } = tabPage(false);
  assert.equal(press("Tab"), false);
  assert.equal(press("Tab", { shiftKey: true }), false);
  root.dataset.photonSession = "";
  assert.equal(press("Tab"), true);
  delete root.dataset.photonSession;
  assert.equal(press("Tab"), false);
  assert.equal(press("Tab", {}, "BODY"), false);
});

test("the bootstrap keeps Tab in a session, by the mark the module sets", () => {
  const bootstrap = readFileSync(new URL("./bootstrap.js", import.meta.url), "utf8");
  assert.ok(bootstrap.includes("    keepTabInSession(globalThis, document.documentElement);\n"));
  const page = readFileSync(new URL("../src/page.rs", import.meta.url), "utf8");
  assert.ok(page.includes('root.set_attribute("data-photon-session", "")'));
  assert.ok(page.includes('root.remove_attribute("data-photon-session")'));
});

/** A page as [startAnewWhenRestored] sees it: what was done, in order, and whether it is drawn. */
function leftPage({ leavingThrows = false, hideThrows = false } = {}) {
  const target = new EventTarget();
  const page = { done: [], hidden: false };
  startAnewWhenRestored(target, {
    leaving: () => {
      page.done.push("leaving");
      if (leavingThrows) throw new Error("made-up failure");
    },
    hide: () => {
      page.done.push("hide");
      if (hideThrows) throw new Error("made-up failure");
      page.hidden = true;
    },
    reload: () => page.done.push("reload"),
  });
  // What the module adds later: its own record for a reload.
  target.addEventListener("pagehide", () => page.done.push("record"));
  const send = (type, persisted) =>
    target.dispatchEvent(Object.assign(new Event(type), { persisted }));
  return { page, send };
}

test("a page that goes away ends its forms, is taken off the screen, then writes its record", () => {
  for (const persisted of [false, true]) {
    const { page, send } = leftPage();
    send("pagehide", persisted);
    assert.deepEqual(page.done, ["leaving", "hide", "record"]);
    assert.equal(page.hidden, true);
  }
});

test("a kept page that is shown again loads itself anew, and does not show itself before that", () => {
  const { page, send } = leftPage();
  send("pagehide", true);
  send("pageshow", true);
  assert.deepEqual(page.done, ["leaving", "hide", "record", "reload"]);
  assert.equal(page.hidden, true, "the page did not show itself again");
});

test("a page shown for the first time changes nothing", () => {
  const { page, send } = leftPage();
  send("pageshow", false);
  assert.deepEqual(page.done, []);
  assert.equal(page.hidden, false);
  // Nor one whose event says nothing about being kept.
  send("pageshow", undefined);
  assert.deepEqual(page.done, []);
});

test("a page shown after it went away loads itself anew, whatever the event says", () => {
  // It was hidden as it went: no hidden page may stay, also where the browser does not say
  // that it kept the page.
  for (const persisted of [false, undefined]) {
    const { page, send } = leftPage();
    send("pagehide", persisted);
    send("pageshow", persisted);
    assert.deepEqual(page.done, ["leaving", "hide", "record", "reload"]);
    assert.equal(page.hidden, true);
  }
  // A page the browser says it kept, though no `pagehide` was seen: anew as well.
  const { page, send } = leftPage();
  send("pageshow", true);
  assert.deepEqual(page.done, ["reload"]);
});

test("each step of a page that goes away runs whatever the one before it did", () => {
  const forms = leftPage({ leavingThrows: true });
  forms.send("pagehide", true);
  assert.deepEqual(forms.page.done, ["leaving", "hide", "record"]);
  assert.equal(forms.page.hidden, true);
  const canvas = leftPage({ hideThrows: true });
  canvas.send("pagehide", true);
  assert.deepEqual(canvas.page.done, ["leaving", "hide", "record"]);
});

test("the bootstrap listens for a page that goes away before the module starts", () => {
  const bootstrap = readFileSync(new URL("./bootstrap.js", import.meta.url), "utf8");
  const at = (call) => {
    const found = bootstrap.indexOf(call);
    assert.notEqual(found, -1, call);
    return found;
  };
  assert.ok(at("startAnewWhenRestored(globalThis, {") < at("await glue.default("));
  assert.ok(at('    document.dispatchEvent(new Event("photon:leaving"));\n  },')
    < at("  hide: () => {\n    leaving = true;\n    hidePage();\n  },"));
  assert.ok(at("    hidePage();\n  },") < at("reload: () => location.reload(),"));
  at('const hidePage = () => { document.documentElement.style.visibility = "hidden"; };');
  assert.equal(bootstrap.includes('visibility = "visible"'), false, "the page does not show itself again");
});

test("a page that leaves for the sign-in page is off the screen before it goes", () => {
  const bootstrap = readFileSync(new URL("./bootstrap.js", import.meta.url), "utf8");
  const from = bootstrap.indexOf("function leave(to) {");
  const body = bootstrap.slice(from, bootstrap.indexOf("\n}\n", from));
  assert.notEqual(from, -1);
  assert.ok(body.indexOf("hidePage();") !== -1, "it hides the page");
  assert.ok(body.indexOf("hidePage();") < body.indexOf("location.replace(to);"));
  assert.notEqual(body.indexOf("location.replace(to);"), -1);
});

test("a page that comes back loads itself anew, also when the stores hold the sign-in it started with", async () => {
  // A page the browser kept and shows again starts anew, whatever its stores hold by then:
  // the sign-in it started with, another one, or none. What it reads there
  // says nothing about now, and the page never decides to stay: it loads itself anew, always,
  // and nothing compares the stores from the moment it went away.
  const { signedIn, followStoredSignIn, TOKEN_KEY, EXPIRES_KEY, USER_KEY } = await import("./routes.js");
  const NOW = Date.parse("2026-12-09T00:00:00Z");
  const holding = (token) => {
    const entries = new Map(token ? [[TOKEN_KEY, token], [EXPIRES_KEY, "2026-12-10T00:00:00Z"],
      [USER_KEY, JSON.stringify({ id: "made-up-account-1" })]] : []);
    return { entries, getItem: (k) => entries.get(k) ?? null, removeItem: (k) => { entries.delete(k); } };
  };
  for (const stores of [[holding("t1"), holding(null)], [holding(null), holding("t1")], [holding("t1"), holding("t1")]]) {
    const target = new EventTarget();
    const done = [];
    const stored = followStoredSignIn(signedIn(stores, NOW), stores, () => done.push("sign-in ended"));
    startAnewWhenRestored(target, {
      leaving: () => stored.pageLeft(),
      hide: () => {},
      reload: () => done.push("reload"),
    });
    target.dispatchEvent(Object.assign(new Event("pagehide"), { persisted: true }));
    target.dispatchEvent(Object.assign(new Event("pageshow"), { persisted: true }));
    // Both stores say what they said when the page started, and it reloads all the same.
    assert.deepEqual(done, ["reload"]);
    // Whatever the stores turn out to hold after that is the next load's to read.
    for (const store of stores) store.entries.clear();
    stored.look({ key: null }, NOW);
    stored.look({ key: TOKEN_KEY, newValue: null }, NOW);
    assert.deepEqual(done, ["reload"]);
  }
  // The bootstrap: the page is marked as left before anything else of that step.
  const bootstrap = readFileSync(new URL("./bootstrap.js", import.meta.url), "utf8");
  assert.ok(bootstrap.includes(`  leaving: () => {
    stored.pageLeft();
    document.dispatchEvent(new Event("photon:leaving"));
  },`));
  const startup = readFileSync(new URL("./startup.js", import.meta.url), "utf8");
  assert.ok(startup.includes("if (left || event.persisted) reload();"), "no condition from a store");
});
