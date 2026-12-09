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
  let channel = null;
  if (typeof env.BroadcastChannel === "function") {
    try {
      channel = new env.BroadcastChannel(WORKER_ERROR_CHANNEL);
      channel.onmessage = (event) => {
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
      worker.addEventListener?.("error", (event) => {
        onError(`worker failed: ${event?.message || "worker error"}`);
      });
      worker.addEventListener?.("messageerror", () => {
        onError("worker message error");
      });
      return worker;
    };
    TrackedWorker.prototype = OrigWorker.prototype;
    Object.setPrototypeOf(TrackedWorker, OrigWorker);
    env.Worker = TrackedWorker;
    wrapped = true;
  }

  return () => {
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
 * `timeoutMs` (e.g., when `photon:ready` never fires).
 */
export function startWatchdog(onTimeout, timeoutMs = STARTUP_TIMEOUT_MS, setTimer = setTimeout, clearTimer = clearTimeout) {
  let settled = false;
  const id = setTimer(() => {
    if (settled) return;
    settled = true;
    onTimeout(`startup timed out after ${Math.round(timeoutMs / 1000)} s`);
  }, timeoutMs);
  return () => {
    if (settled) return;
    settled = true;
    clearTimer(id);
  };
}
