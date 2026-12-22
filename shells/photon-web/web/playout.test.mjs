// node --test shells/photon-web/web/playout.test.mjs — receiver playout-buffer policy tests,
// ported from accreleus/quasar web/src/webrtc/playout.test.ts (integration/0.6.8 @ 0344734d).
import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

import {
  PlayoutController,
  PRESENT_MIN_SAMPLES,
  DEFAULT_PLAYOUT_MS,
  PLAYOUT_FLOOR_MS,
  PLAYOUT_CAP_MS,
  STEP_DOWN_MS,
  STEP_UP_FACTOR,
  HOLD_MS,
  HOLD_FAST_MS,
  STEP_DOWN_FAST_MS,
  HEALTHY_SD_MS,
  DEGRADED_SD_MS,
  HEALTHY_STREAK_FOR_FAST,
  EVAL_INTERVAL_MS,
  applyPlayout,
  resolvePlayoutMs,
  playoutOverride,
  resolveInitialPlayoutMs,
  median,
  stddev,
} from "./playout.js";

const EVAL_MS = 5_000;

function stubReceiver() {
  return { playoutDelayHint: null, jitterBufferTarget: null };
}

/**
 * Build a controller whose applied targets are recorded, plus a driver that feeds N
 * telemetry samples of a given health and advances one 5 s evaluation window.
 */
function harness(t, playout0Ms) {
  if (!t._timersEnabled) {
    t.mock.timers.enable({ apis: ["setInterval", "Date"] });
    t.mock.method(console, "info", () => {});
    t._timersEnabled = true;
  }
  const receiver = stubReceiver();
  const applied = [];
  const ctl = new PlayoutController({
    receiver,
    playout0Ms,
    onChange: (ms) => applied.push(ms),
    now: () => Date.now(),
  });
  t.after(() => ctl.stop());
  ctl.start();
  return {
    ctl,
    receiver,
    applied,
    /** Feed one healthy window (σ well below the 12 ms healthy line) and evaluate. */
    healthyWindow() {
      ctl.sample({ sdMs: 2, freezeCount: 0 });
      t.mock.timers.tick(EVAL_MS);
    },
    /** Feed one degraded window (a freeze) and evaluate. */
    freezeWindow() {
      ctl.sample({ sdMs: 2, freezeCount: 1 });
      t.mock.timers.tick(EVAL_MS);
    },
    /** Feed one degraded window (high present σ, no freeze) and evaluate. */
    degradedSigmaWindow(sdMs = 20) {
      ctl.sample({ sdMs, freezeCount: 0 });
      t.mock.timers.tick(EVAL_MS);
    },
    /** Feed one hysteresis-band window (12 < σ < 18, no freeze) and evaluate. */
    bandWindow() {
      ctl.sample({ sdMs: 15, freezeCount: 0 });
      t.mock.timers.tick(EVAL_MS);
    },
  };
}

describe("playout thresholds — pinned to fixtures/quasar-thresholds/playout.json", () => {
  it("matches every value in the golden threshold file", () => {
    const here = dirname(fileURLToPath(import.meta.url));
    const golden = JSON.parse(
      readFileSync(join(here, "../../../fixtures/quasar-thresholds/playout.json"), "utf8"),
    );
    const val = (key) => golden.thresholds[key].value;
    assert.equal(PRESENT_MIN_SAMPLES, val("web.present_cadence.min_samples"));
    assert.equal(DEFAULT_PLAYOUT_MS, val("web.playout.default_ms"));
    assert.equal(PLAYOUT_FLOOR_MS, val("web.playout.floor_ms"));
    assert.equal(PLAYOUT_CAP_MS, val("web.playout.cap_ms"));
    assert.equal(STEP_DOWN_MS, val("web.playout.step_down_ms"));
    assert.equal(STEP_UP_FACTOR, val("web.playout.step_up_factor"));
    assert.equal(HOLD_MS, val("web.playout.hold_ms"));
    assert.equal(HOLD_FAST_MS, val("web.playout.hold_fast_ms"));
    assert.equal(STEP_DOWN_FAST_MS, val("web.playout.step_down_fast_ms"));
    assert.equal(HEALTHY_SD_MS, val("web.playout.healthy_sd_ms"));
    assert.equal(DEGRADED_SD_MS, val("web.playout.degraded_sd_ms"));
    assert.equal(HEALTHY_STREAK_FOR_FAST, val("web.playout.healthy_streak_for_fast"));
    assert.equal(EVAL_INTERVAL_MS, val("web.playout.eval_interval_ms"));
  });
});

describe("PlayoutController — IL-1 verdict-aware fast descent", () => {
  it("descends to the floor within ~15 s of evaluations once a healthy streak establishes fast descent", (t) => {
    const h = harness(t, 100);
    let windows = 0;
    while (h.ctl.currentMs() > PLAYOUT_FLOOR_MS && windows < 20) {
      h.healthyWindow();
      windows++;
    }
    assert.equal(h.ctl.currentMs(), PLAYOUT_FLOOR_MS);
    // Slow (-10) for the first 2 windows: 100->90->80, then fast (-15): 80->65->50 (floor).
    assert.deepEqual(h.applied, [100, 90, 80, 65, 50]);
    assert.equal(h.receiver.playoutDelayHint, 0.05);
    assert.equal(h.receiver.jitterBufferTarget, 50);
  });

  it("collapses the post-up-step hold to ~10 s once healthy (vs the base 30 s), then resumes descent", (t) => {
    const h = harness(t, 50);
    h.freezeWindow();
    assert.equal(h.ctl.currentMs(), 75);

    // window 1 (t=+5s): streak 1, slow, hold active (30 s) -> HOLD (75)
    h.healthyWindow();
    assert.equal(h.ctl.currentMs(), 75);
    // window 2 (t=+10s): streak 2, slow, hold active -> HOLD (75)
    h.healthyWindow();
    assert.equal(h.ctl.currentMs(), 75);
    // window 3 (t=+15s): streak 3 -> FAST; hold clamped to upStep+10s (< t) -> -15 -> 60
    h.healthyWindow();
    assert.equal(h.ctl.currentMs(), 60);
    // window 4 (t=+20s): still fast -> -15 -> 45, clamped to 50 ms floor
    h.healthyWindow();
    assert.equal(h.ctl.currentMs(), PLAYOUT_FLOOR_MS);
  });

  it("a degradation mid-descent steps up x1.5, re-arms the full 30 s hold, and resets the streak (asymmetry preserved)", (t) => {
    const h = harness(t, 100);
    h.healthyWindow(); // 90
    h.healthyWindow(); // 80
    h.healthyWindow(); // 65 (fast)
    h.healthyWindow(); // 50 (fast)
    assert.equal(h.ctl.currentMs(), 50);

    // Degrade: immediate x1.5 up-step (50 -> 75) regardless of healthy history.
    h.freezeWindow();
    assert.equal(h.ctl.currentMs(), 75);

    // Full 30 s hold is re-armed AND streak reset: first two healthy windows hold.
    h.healthyWindow(); // streak 1 -> HOLD
    assert.equal(h.ctl.currentMs(), 75);
    h.healthyWindow(); // streak 2 -> HOLD
    assert.equal(h.ctl.currentMs(), 75);
    // 3rd fresh healthy window arms fast and clears the shortened 10 s hold -> -15 -> 60.
    h.healthyWindow(); // streak 3 -> 60
    assert.equal(h.ctl.currentMs(), 60);
  });

  it("re-inflates x1.5 when median present sigma reaches the 18 ms degraded line", (t) => {
    const h = harness(t, 60);
    h.degradedSigmaWindow(18);
    assert.equal(h.ctl.currentMs(), 90);
  });

  it("hysteresis-band windows (12 < sigma < 18) neither trim, inflate, nor advance the streak", (t) => {
    const h = harness(t, 100);
    h.bandWindow();
    h.bandWindow();
    assert.equal(h.ctl.currentMs(), 100);

    h.healthyWindow(); // streak 1 -> slow -10 -> 90
    h.bandWindow(); // streak paused at 1 -> 90
    h.healthyWindow(); // streak 2 -> slow -10 -> 80
    assert.equal(h.ctl.currentMs(), 80);
    h.healthyWindow(); // streak 3 -> fast -15 -> 65
    assert.equal(h.ctl.currentMs(), 65);
  });

  it("never descends below the floor and clamps the floor to playout0 when it starts low", (t) => {
    const h = harness(t, 90);
    for (let i = 0; i < 10; i++) h.healthyWindow();
    assert.equal(h.ctl.currentMs(), PLAYOUT_FLOOR_MS);

    // Start below the 50 ms default floor, step UP past 50 first, then descend:
    // must pass through 50 down to 20 (fails if min(floor, playout0) clamp is removed)
    // and must not go below 20.
    const low = harness(t, 20);
    low.freezeWindow(); // 20 -> 30
    low.freezeWindow(); // 30 -> 45
    low.freezeWindow(); // 45 -> 68
    assert.equal(low.ctl.currentMs(), 68);
    for (let i = 0; i < 10; i++) low.healthyWindow();
    assert.equal(low.ctl.currentMs(), 20);
  });

  it("caps re-inflation at 150 ms under sustained degradation and emits no change at the cap", (t) => {
    const h = harness(t, 120);
    h.freezeWindow(); // 120 * 1.5 = 180 -> capped 150
    assert.equal(h.ctl.currentMs(), 150);
    assert.deepEqual(h.applied, [120, 150]);
    h.freezeWindow(); // stays at cap, no change emitted
    assert.equal(h.ctl.currentMs(), 150);
    assert.deepEqual(h.applied, [120, 150]);
  });

  it("boundary cases: sigma == 12 is healthy, sigma == 18 is degraded, odd x1.5 uses Math.round", (t) => {
    // sigma === 12 (<= HEALTHY_SD_MS) counts as healthy and descends.
    const h12 = harness(t, 100);
    h12.ctl.sample({ sdMs: 12, freezeCount: 0 });
    t.mock.timers.tick(EVAL_MS);
    assert.equal(h12.ctl.currentMs(), 90);

    // sigma === 18 (>= DEGRADED_SD_MS) counts as degraded and re-inflates.
    const h18 = harness(t, 60);
    h18.ctl.sample({ sdMs: 18, freezeCount: 0 });
    t.mock.timers.tick(EVAL_MS);
    assert.equal(h18.ctl.currentMs(), 90);

    // Odd values under x1.5 use Math.round (matching React playout.ts:191), not Math.floor:
    // 55 * 1.5 = 82.5 -> 83 (floor would give 82); 75 * 1.5 = 112.5 -> 113 (floor would give 112).
    const h55 = harness(t, 55);
    h55.freezeWindow();
    assert.equal(h55.ctl.currentMs(), 83);

    const h75 = harness(t, 75);
    h75.freezeWindow();
    assert.equal(h75.ctl.currentMs(), 113);
  });

  it("holds (does not guess) when a window has neither sigma samples nor freezes", (t) => {
    const h = harness(t, 100);
    t.mock.timers.tick(EVAL_MS);
    assert.equal(h.ctl.currentMs(), 100);
    // Empty window must not advance the healthy streak.
    h.healthyWindow(); // streak 1 -> slow -> 90
    h.healthyWindow(); // streak 2 -> slow -> 80
    h.healthyWindow(); // streak 3 -> fast -> 65
    assert.equal(h.ctl.currentMs(), 65);
  });

  it("start() is idempotent and stop() halts further evaluation", (t) => {
    const h = harness(t, 100);
    h.ctl.start();
    assert.deepEqual(h.applied, [100]);
    h.ctl.stop();
    h.healthyWindow();
    assert.equal(h.ctl.currentMs(), 100);
    assert.deepEqual(h.applied, [100]);
  });
});

describe("playout override / resolution", () => {
  it("?playout= override parses non-negative numbers and rejects absent/negative/invalid", () => {
    assert.equal(playoutOverride("?playout=30"), 30);
    assert.equal(playoutOverride("?playout=0"), 0);
    assert.equal(playoutOverride(""), null);
    assert.equal(playoutOverride("?foo=1"), null);
    assert.equal(playoutOverride("?playout=-5"), null);
    assert.equal(playoutOverride("?playout=nope"), null);
  });

  it("initial playout resolves override > tier playout0 > default", () => {
    assert.equal(resolveInitialPlayoutMs(50, "?playout=30"), 30);
    assert.equal(resolveInitialPlayoutMs(50, ""), 50);
    assert.equal(resolveInitialPlayoutMs(0, ""), 0);
    assert.equal(resolveInitialPlayoutMs(undefined, ""), 100);
    assert.equal(resolveInitialPlayoutMs(null, ""), 100);
    assert.equal(resolveInitialPlayoutMs(-10, ""), 100);
  });

  it("resolvePlayoutMs falls back to the default on absent/invalid", () => {
    assert.equal(resolvePlayoutMs("?playout=30"), 30);
    assert.equal(resolvePlayoutMs("?playout=0"), 0);
    assert.equal(resolvePlayoutMs(""), 100);
    assert.equal(resolvePlayoutMs("?playout=-1"), 100);
    assert.equal(resolvePlayoutMs("?playout=nope"), 100);
  });
});

describe("applyPlayout", () => {
  it("sets both playoutDelayHint (seconds) and jitterBufferTarget (ms) when present", () => {
    const receiver = { playoutDelayHint: null, jitterBufferTarget: null };
    applyPlayout(receiver, 100);
    assert.equal(receiver.playoutDelayHint, 0.1);
    assert.equal(receiver.jitterBufferTarget, 100);
  });

  it("sets playoutDelayHint and skips jitterBufferTarget when absent", () => {
    const receiver = {};
    applyPlayout(receiver, 50);
    assert.equal(receiver.playoutDelayHint, 0.05);
    assert.equal("jitterBufferTarget" in receiver, false);
  });

  it("handles throwing setters best-effort independently", () => {
    let jb = null;
    const receiver = {
      set playoutDelayHint(_) {
        throw new Error("unsupported");
      },
      get jitterBufferTarget() {
        return jb;
      },
      set jitterBufferTarget(v) {
        jb = v;
      },
    };
    assert.doesNotThrow(() => applyPlayout(receiver, 75));
    assert.equal(jb, 75);

    const bothThrow = {
      set playoutDelayHint(_) {
        throw new Error("unsupported");
      },
      set jitterBufferTarget(_) {
        throw new Error("unsupported");
      },
    };
    assert.doesNotThrow(() => applyPlayout(bothThrow, 75));
  });
});

describe("stats helpers", () => {
  it("median uses true median (averages middle pair for even count)", () => {
    assert.equal(median([]), null);
    assert.equal(median([5, 1, 3]), 3);
    assert.equal(median([4, 1, 3, 2]), 2.5);
  });

  it("stddev computes population standard deviation", () => {
    assert.equal(stddev([]), null);
    assert.equal(stddev([16, 16, 16, 16, 16]), 0);
    assert.equal(stddev([10, 20]), 5);
  });
});
