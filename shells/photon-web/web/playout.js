// Receiver playout-buffer policy for Photon's web client (/play), ported from the React client
// (accreleus/quasar integration/0.6.8 @ 0344734d: web/src/webrtc/playout.ts, playoutOverride.ts,
// thresholds.ts, lib/stats.ts). Thresholds are pinned to fixtures/quasar-thresholds/playout.json.

// --- thresholds (accreleus/quasar web/src/webrtc/thresholds.ts) ---------------------------------

/** Intervals needed in a window before a present-interval sigma is computed. */
export const PRESENT_MIN_SAMPLES = 5;
/** Default receiver playout target (ms) — the #108 measured smoothness knee. */
export const DEFAULT_PLAYOUT_MS = 100;
/** Smallest playout the controller descends to (ms) — the T2-measured knee. */
export const PLAYOUT_FLOOR_MS = 50;
/** Hard ceiling on the buffer (ms). */
export const PLAYOUT_CAP_MS = 150;
/** Conservative down-step per healthy 5 s window (ms). */
export const STEP_DOWN_MS = 10;
/** Multiplier applied to the buffer on a degraded window. */
export const STEP_UP_FACTOR = 1.5;
/** Default dwell after a step-up before descending again (ms). */
export const HOLD_MS = 30_000;
/** IL-1 shortened dwell once the path is confirmed locally healthy (ms). */
export const HOLD_FAST_MS = 10_000;
/** IL-1 accelerated down-step (ms). */
export const STEP_DOWN_FAST_MS = 15;
/** Present-interval sigma (ms) at or below which the controller may trim the buffer. */
export const HEALTHY_SD_MS = 12;
/** Present-interval sigma (ms) at or above which the controller re-inflates. */
export const DEGRADED_SD_MS = 18;
/** Consecutive healthy evaluations before fast descent is trusted. */
export const HEALTHY_STREAK_FOR_FAST = 3;
/** Controller evaluation cadence (ms). */
export const EVAL_INTERVAL_MS = 5_000;

// --- stats (accreleus/quasar web/src/lib/stats.ts) ----------------------------------------------

/** True median: middle value for an odd count, average of the middle pair for an even count. */
export function median(values) {
  const n = values.length;
  if (n === 0) return null;
  const sorted = [...values].sort((a, b) => a - b);
  const mid = n >> 1;
  if (n % 2 === 1) return sorted[mid];
  return (sorted[mid - 1] + sorted[mid]) / 2;
}

/** Population standard deviation (divides by n), matching web/src/lib/stats.ts. */
export function stddev(values) {
  const n = values.length;
  if (n === 0) return null;
  let sum = 0;
  for (const v of values) sum += v;
  const m = sum / n;
  let acc = 0;
  for (const v of values) acc += (v - m) * (v - m);
  return Math.sqrt(acc / n);
}

// --- override & resolution (playoutOverride.ts, playout.ts) -------------------------------------

/**
 * Explicit `?playout=` override (ms, >= 0) or null. When present, the adaptive controller stays
 * off and the override pins the receiver target for the session.
 */
let cachedOverride;
export function playoutOverride(search) {
  if (search === undefined) {
    if (cachedOverride === undefined) {
      cachedOverride = parseOverride(globalThis.location?.search ?? "");
    }
    return cachedOverride;
  }
  return parseOverride(search);
}

function parseOverride(search) {
  const raw = new URLSearchParams(search).get("playout");
  if (raw == null) return null;
  const n = parseFloat(raw);
  if (!Number.isFinite(n) || n < 0) return null;
  return n;
}

/**
 * `?playout=` override or the default; `?playout=0` disables buffering, negative or unparseable
 * falls back. No-arg result is cached; an explicit `search` bypasses the cache.
 */
let cachedDefaultPlayout;
export function resolvePlayoutMs(search) {
  if (search === undefined) {
    cachedDefaultPlayout ??= parsePlayout(globalThis.location?.search ?? "");
    return cachedDefaultPlayout;
  }
  return parsePlayout(search);
}

function parsePlayout(search) {
  const raw = new URLSearchParams(search).get("playout");
  if (raw == null) return DEFAULT_PLAYOUT_MS;
  const n = parseFloat(raw);
  if (!Number.isFinite(n) || n < 0) return DEFAULT_PLAYOUT_MS;
  return n;
}

/** Starting target: `?playout=` override, else the tier's `playout0_ms` (AS-02), else default. */
export function resolveInitialPlayoutMs(playout0Ms, search) {
  const ov = playoutOverride(search);
  if (ov != null) return ov;
  if (playout0Ms != null && Number.isFinite(playout0Ms) && playout0Ms >= 0) return playout0Ms;
  return DEFAULT_PLAYOUT_MS;
}

/**
 * Sets both knobs: `playoutDelayHint` (seconds) and `jitterBufferTarget` (ms).
 * Each set is guarded independently best-effort — a failure to tune never breaks the session.
 */
export function applyPlayout(receiver, ms) {
  try {
    receiver.playoutDelayHint = ms / 1000; // seconds
  } catch {
    /* unsupported — best effort */
  }
  try {
    if ("jitterBufferTarget" in receiver) receiver.jitterBufferTarget = ms; // ms
  } catch {
    /* unsupported — best effort */
  }
}

// --- AS-05 / IL-1 adaptive playout controller (playout.ts) --------------------------------------

/**
 * One instance per WebRTC session, created only when there is no `?playout=` override.
 * Feed it ~1 Hz rVFC present-interval sigma and getStats freezeCount deltas; it evaluates every
 * 5 s and re-targets the receiver.
 */
export class PlayoutController {
  constructor({ receiver, playout0Ms, floorMs, onChange, now = () => performance.now() }) {
    this.receiver = receiver;
    // floor never exceeds the start
    this.floor = Math.min(floorMs ?? PLAYOUT_FLOOR_MS, playout0Ms);
    this.onChange = onChange;
    this.now = now;
    this.current = playout0Ms;
    this.sdWindow = [];
    this.freezesInWindow = 0;
    this.holdUntil = 0; // performance.now() ms; no descent before this
    this.healthyStreak = 0; // consecutive healthy evaluations; gates IL-1 fast descent
    this.timer = null;
  }

  /** Recorded by telemetry as `playout_target_ms`. */
  currentMs() {
    return this.current;
  }

  /** Apply playout0 and begin adapting. Idempotent. */
  start() {
    if (this.timer !== null) return;
    applyPlayout(this.receiver, this.current);
    this.onChange?.(this.current);
    this.timer = setInterval(() => this.evaluate(), EVAL_INTERVAL_MS);
  }

  /** Stop adapting. Safe to call multiple times. */
  stop() {
    if (this.timer !== null) clearInterval(this.timer);
    this.timer = null;
  }

  /** Feed one ~1 Hz health sample. Buffered; consumed every 5 s by `evaluate()`. */
  sample(s) {
    if (s.sdMs != null && Number.isFinite(s.sdMs)) this.sdWindow.push(s.sdMs);
    if (s.freezeCount > 0) this.freezesInWindow += s.freezeCount;
  }

  evaluate() {
    const froze = this.freezesInWindow > 0;
    const sd = median(this.sdWindow);
    this.sdWindow.length = 0;
    this.freezesInWindow = 0;

    // No frames this window (e.g. a hidden tab — rVFC stops): hold, don't guess.
    if (sd == null && !froze) return;

    const now = this.now();
    const degraded = froze || (sd != null && sd >= DEGRADED_SD_MS);
    const healthy = !froze && sd != null && sd <= HEALTHY_SD_MS;

    if (degraded) {
      // Re-inflate in one step, reset the streak, re-arm the full hold — the
      // fast-up / gated-down asymmetry must survive every acceleration.
      this.healthyStreak = 0;
      this.holdUntil = now + HOLD_MS;
      const next = Math.min(PLAYOUT_CAP_MS, Math.round(this.current * STEP_UP_FACTOR));
      if (next !== this.current) this.set(next, froze ? "freeze" : `σ=${sd.toFixed(1)}`);
    } else if (healthy) {
      this.healthyStreak++;
      const fast = this.healthyStreak >= HEALTHY_STREAK_FOR_FAST;
      const stepMs = fast ? STEP_DOWN_FAST_MS : STEP_DOWN_MS;
      // Once fast, retroactively re-base a hold armed under the conservative
      // regime (set at upStep + HOLD_MS) to upStep + HOLD_FAST_MS.
      if (fast) {
        const shortened = this.holdUntil - HOLD_MS + HOLD_FAST_MS;
        if (shortened < this.holdUntil) this.holdUntil = shortened;
      }
      if (now >= this.holdUntil && this.current > this.floor) {
        const next = Math.max(this.floor, this.current - stepMs);
        this.set(next, `σ=${sd.toFixed(1)}`);
      }
    } else {
      // Hysteresis band: no change, and the streak pauses (neither advances nor
      // resets) so a wobbly path doesn't accrue toward fast descent.
    }
  }

  set(ms, why) {
    const from = this.current;
    this.current = ms;
    applyPlayout(this.receiver, ms);
    this.onChange?.(ms);
    console.info(`[playout] ${from} → ${ms} ms (${ms > from ? "up" : "down"}, ${why})`);
  }
}
