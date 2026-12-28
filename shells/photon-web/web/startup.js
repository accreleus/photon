// Pure startup guards for the /play bootstrap (#9): cross-origin isolation check, worker error
// forwarding, and startup watchdog so a broken worker or missing COOP/COEP headers never leave
// the page stuck on "Loading…" forever.

/** BroadcastChannel name `worker.js` posts startup/runtime failures onto. */
export const WORKER_ERROR_CHANNEL = "photon-worker-error";

/** How long `/play` waits for `photon:ready` before falling back to the classic view. */
export const STARTUP_TIMEOUT_MS = 20_000;

/** How long a runtime failure of this build (`kind: "build"`) keeps the classic view. */
export const BUILD_FAILURE_MS = 24 * 60 * 60 * 1000;

const DEFAULT_CLASSIC_KEY = "quasar.play.classic";

function writeClassicFlag(store, reason, kind, build, now, key) {
  try {
    store?.setItem?.(key, JSON.stringify({
      reason, kind, build, at: new Date(now).toISOString(),
    }));
  } catch {
    // Storage refused (private mode): the fallback still happens, just not sticky.
  }
}

/** Remember a person's explicit choice of the classic view (`kind: "choice"`). */
export function rememberClassicChoice(
  store,
  reason,
  build,
  now = Date.now(),
  key = DEFAULT_CLASSIC_KEY,
) {
  writeClassicFlag(store, reason, "choice", build, now, key);
}

/** Remember a runtime failure of this build (`kind: "build"`), cleared on a new build or after
 *  [BUILD_FAILURE_MS]. Never used for a failed capability/renderer probe. */
export function rememberBuildFailure(
  store,
  reason,
  build,
  now = Date.now(),
  key = DEFAULT_CLASSIC_KEY,
) {
  writeClassicFlag(store, reason, "build", build, now, key);
}

/**
 * Check whether the page should go straight to the classic view before probing.
 *
 * Only an explicit user choice (`kind: "choice"`) or an active same-build crash marker
 * (`kind: "build"`, within [BUILD_FAILURE_MS]) redirects. Earlier builds wrote `kind: "browser"`
 * for both explicit choices (`reason: "chosen"` / `"asked for"`) and failed renderer probes:
 * explicit choices are preserved and migrated to `kind: "choice"`, while other legacy `browser`
 * entries and plain non-JSON strings are ignored and removed so they never trap a working GPU load.
 */
export function checkClassicFlag(
  store,
  {
    params = null,
    build = "",
    now = Date.now(),
    fixture = false,
    buildFailureMs = BUILD_FAILURE_MS,
    key = DEFAULT_CLASSIC_KEY,
  } = {},
) {
  if (params?.get("classic") === "0") {
    try { store?.removeItem?.(key); } catch { /* nothing stored */ }
  } else if (params?.get("classic") === "1") {
    rememberClassicChoice(store, "asked for", build, now, key);
  }
  let raw = null;
  try { raw = store?.getItem?.(key) ?? null; } catch { /* storage refused */ }
  if (!raw) return false;

  let flag = null;
  try { flag = JSON.parse(raw); } catch { /* legacy plain string */ }

  if (flag?.kind === "choice") {
    return !fixture;
  }
  if (flag?.kind === "browser" && (flag.reason === "chosen" || flag.reason === "asked for")) {
    // Earlier builds persisted explicit classic choices as `kind: "browser"`: preserve and migrate
    // them to `kind: "choice"` rather than discarding the user's choice.
    try {
      store?.setItem?.(key, JSON.stringify({ ...flag, kind: "choice" }));
    } catch { /* storage refused */ }
    return !fixture;
  }
  if (flag?.kind === "build") {
    const age = now - Date.parse(flag.at ?? "");
    if (flag.build === build && age >= 0 && age < buildFailureMs) {
      return !fixture;
    }
  }
  // Expired build marker, or an old automatic `kind: "browser"` / plain flag from earlier builds:
  // clear it so this load re-probes cleanly.
  try { store?.removeItem?.(key); } catch { /* nothing stored */ }
  return false;
}

/** Which backend gpui_web will get: a real WebGPU adapter + device, else WebGL2, else none.
 *  Returns `{ renderer: "webgpu" | "webgl2", webgpuHardware: boolean }` or `null`. A software
 *  (fallback) WebGPU adapter can still render GPUI (`renderer: "webgpu"`), but must not claim
 *  hardware WebGPU capability (`webgpuHardware: false`, amendment 78). */
export async function probeRenderer(env = globalThis) {
  if (typeof env.WebAssembly !== "object") return null;
  if (env.navigator?.gpu) {
    try {
      const adapter = await env.navigator.gpu.requestAdapter();
      if (adapter) {
        const device = await adapter.requestDevice?.();
        if (device) {
          device.destroy?.();
          const isFallback = Boolean(adapter.info?.isFallbackAdapter ?? adapter.isFallbackAdapter);
          return { renderer: "webgpu", webgpuHardware: !isFallback };
        }
      }
    } catch {
      // Fall through to WebGL2.
    }
  }
  try {
    const gl = env.document?.createElement?.("canvas")?.getContext?.("webgl2");
    if (gl) {
      gl.getExtension?.("WEBGL_lose_context")?.loseContext?.();
      return { renderer: "webgl2", webgpuHardware: false };
    }
  } catch {
    // No WebGL2 either.
  }
  return null;
}

/** Combine the web app's device key, decoded codec probe and renderer probe outcome into
 *  `globalThis.photonDevice`. `webgpu` reflects a hardware WebGPU adapter + device only
 *  (software/fallback adapters stay false per amendment 78). */
export function buildDeviceFacts(key, decode, probe) {
  return {
    key,
    ...decode,
    webgpu: Boolean(probe?.renderer === "webgpu" && probe?.webgpuHardware),
  };
}

/**
 * Decide whether a startup/runtime error will recur identically on this build (`"build"`) or
 * should only fall back for this visit (`false`). Wasm compile, link and runtime errors repeat for
 * the same build; network/fetch errors do not.
 */
export function fallbackStickyForError(error) {
  if (
    error instanceof WebAssembly.CompileError ||
    error instanceof WebAssembly.LinkError ||
    error instanceof WebAssembly.RuntimeError
  ) {
    return "build";
  }
  return false;
}

/**
 * Verify cross-origin isolation and `SharedArrayBuffer` before downloading the threaded wasm
 * bundle. Returns `{ reason, sticky }` when startup cannot proceed, or `null` when ready.
 */
export function checkIsolation(threaded, env = globalThis) {
  if (!threaded) return null;
  if (!env.crossOriginIsolated) {
    return { reason: "cross-origin isolation required", sticky: false };
  }
  if (typeof env.SharedArrayBuffer !== "function") {
    return { reason: "SharedArrayBuffer unavailable", sticky: "build" };
  }
  return null;
}

/**
 * Forward dedicated-worker load/runtime errors to `onError(reason)`.
 *
 * `wasm_thread` spawns workers with `new Worker(url, { type: "module" })` and only installs
 * `onmessage`, so uncaught worker errors and failed script fetches never reach `window.onerror`.
 * Wrapping `env.Worker` catches script-load and uncaught-exception `error` events; listening on
 * `BroadcastChannel` catches explicit reports from `worker.js`.
 *
 * Returns a cleanup function that restores `env.Worker` and closes the channel.
 */
export function watchWorkers(onError, env = globalThis) {
  let stopped = false;
  const cleanups = [];
  let channel = null;
  if (typeof env.BroadcastChannel === "function") {
    try {
      channel = new env.BroadcastChannel(WORKER_ERROR_CHANNEL);
      channel.onmessage = (event) => {
        if (stopped) return;
        onError(`worker failed: ${event?.data ?? "worker error"}`);
      };
    } catch {
      channel = null;
    }
  }

  const OrigWorker = env.Worker;
  let wrapped = false;
  if (typeof OrigWorker === "function") {
    const TrackedWorker = function (...args) {
      const worker = new OrigWorker(...args);
      const onWorkerError = (event) => {
        if (stopped) return;
        onError(`worker failed: ${event?.message || "worker error"}`);
      };
      const onMessageError = () => {
        if (stopped) return;
        onError("worker message error");
      };
      worker.addEventListener?.("error", onWorkerError);
      worker.addEventListener?.("messageerror", onMessageError);
      cleanups.push(() => {
        worker.removeEventListener?.("error", onWorkerError);
        worker.removeEventListener?.("messageerror", onMessageError);
      });
      return worker;
    };
    TrackedWorker.prototype = OrigWorker.prototype;
    Object.setPrototypeOf(TrackedWorker, OrigWorker);
    env.Worker = TrackedWorker;
    wrapped = true;
  }

  return () => {
    if (stopped) return;
    stopped = true;
    for (const cleanup of cleanups) cleanup();
    cleanups.length = 0;
    if (channel) {
      try { channel.close(); } catch { /* already closed */ }
    }
    if (wrapped && env.Worker !== OrigWorker) {
      env.Worker = OrigWorker;
    }
  };
}

/**
 * Arm a bounded startup watchdog that calls `onTimeout(reason)` if `cancel()` is not called within
 * `timeoutMs` of visible runtime (e.g., when `photon:ready` never fires). Pauses while the
 * document is hidden so background tabs do not time out before the browser lets them paint.
 */
export function startWatchdog(
  onTimeout,
  timeoutMs = STARTUP_TIMEOUT_MS,
  {
    doc = typeof document === "object" ? document : null,
    now = () => Date.now(),
    setTimer = setTimeout,
    clearTimer = clearTimeout,
  } = {},
) {
  let settled = false;
  let remaining = timeoutMs;
  let armedAt = null;
  let id = null;

  const disarm = () => {
    if (id !== null) {
      clearTimer(id);
      id = null;
    }
  };

  const fire = () => {
    if (settled) return;
    settled = true;
    id = null;
    armedAt = null;
    doc?.removeEventListener?.("visibilitychange", onVisibilityChange);
    onTimeout(`startup timed out after ${Math.round(timeoutMs / 1000)} s`);
  };

  const arm = () => {
    if (settled || id !== null) return;
    armedAt = now();
    id = setTimer(fire, remaining);
  };

  const pause = () => {
    if (settled || id === null) return;
    const elapsed = Math.max(0, now() - armedAt);
    remaining = Math.max(0, remaining - elapsed);
    armedAt = null;
    disarm();
  };

  const onVisibilityChange = () => {
    if (settled) return;
    if (doc?.visibilityState === "hidden") pause();
    else arm();
  };

  doc?.addEventListener?.("visibilitychange", onVisibilityChange);
  if (doc?.visibilityState !== "hidden") arm();

  return () => {
    if (settled) return;
    settled = true;
    armedAt = null;
    disarm();
    doc?.removeEventListener?.("visibilitychange", onVisibilityChange);
  };
}

/**
 * A page that goes away, and one that the browser kept and shows again on Back or Forward.
 *
 * On `pagehide` (the page is unloaded, or kept): `leaving()`, which ends the forms that hold a
 * secure field, and then `hide()`, which takes what the page drew off the screen. Each runs
 * whatever the other did. On a
 * `pageshow` after that (the kept page is shown again, whether the event says `persisted` or
 * not): `reload()`, so the page starts anew at its own address and checks its sign-in as every
 * load does, and no hidden page can stay. The page does not show itself again before that.
 *
 * The first
 * `pageshow` of a load has no `pagehide` before it, and changes nothing.
 *
 * Call it as the page starts: the module's own `pagehide` listener (the record a reload
 * rejoins from) is added later and so runs after these.
 */
export function startAnewWhenRestored(target, { leaving, hide, reload }) {
  let left = false;
  target.addEventListener("pagehide", () => {
    left = true;
    for (const step of [leaving, hide]) {
      try {
        step();
      } catch { /* the page is going: the next step still runs */ }
    }
  });
  target.addEventListener("pageshow", (event) => {
    if (left || event.persisted) reload();
  });
}

/**
 * Keep from the page the keys that were down before it opened (#186): the Enter that opened a
 * game's link is repeated here, where the focus is on Play, and nothing was pressed. A key's
 * repeats and its release pass only after a press this page saw. Call it before anything else
 * listens to keys on `target`, as the page starts.
 */
export function dropHeldKeys(target) {
  const pressed = new Set();
  const stop = (event) => {
    event.preventDefault();
    event.stopImmediatePropagation();
  };
  target.addEventListener("keydown", (event) => {
    if (!event.repeat) pressed.add(event.code);
    else if (!pressed.has(event.code)) stop(event);
  }, true);
  target.addEventListener("keyup", (event) => {
    if (!pressed.delete(event.code)) stop(event);
  }, true);
}

/**
 * Keep the browser's focus on the app while a session is on screen (#495). The app hears keys only
 * through its text elements, and from the picture nothing in it takes Tab: the browser would move
 * its focus on, and the session's shortcuts would be dead. This listens after the app has had the
 * key, so Tab still walks the menu, a loader's or a card's buttons there, and does nothing from the
 * picture. Tab with Ctrl, Alt or Cmd stays the browser's, and so does Tab from anywhere outside the
 * app: that is the way back in. Outside a session a person leaves the app with Tab as before.
 * With screen reader support on, the picture has an element of its own that can have the focus
 * (`data-node`, gpui_web's a11y.rs): it is the app's as the text elements are.
 *
 * `root` is the element the module marks while a session is on screen (`page::mark_session`).
 */
export function keepTabInSession(target, root) {
  target.addEventListener("keydown", (event) => {
    if (event.key !== "Tab" || event.ctrlKey || event.altKey || event.metaKey) return;
    if (root.dataset.photonSession === undefined) return;
    const from = event.target;
    if (!["TEXTAREA", "INPUT"].includes(from?.tagName) && !from?.closest?.("[data-node]")) return;
    event.preventDefault();
  });
}
