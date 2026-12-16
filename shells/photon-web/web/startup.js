// Pure startup guards for the /play bootstrap (#9): cross-origin isolation check, worker error
// forwarding, and startup watchdog so a broken worker or missing COOP/COEP headers never leave
// the page stuck on "Loading…" forever.

/** BroadcastChannel name `worker.js` posts startup/runtime failures onto. */
export const WORKER_ERROR_CHANNEL = "photon-worker-error";

/** How long `/play` waits for `photon:ready` before falling back to the classic view. */
export const STARTUP_TIMEOUT_MS = 20_000;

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
    return { reason: "SharedArrayBuffer unavailable", sticky: "browser" };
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
