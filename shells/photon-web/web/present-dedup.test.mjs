// node --test shells/photon-web/web/present-dedup.test.mjs — rVFC presentation-sample
// de-duplication tests, ported from accreleus/quasar web/src/webrtc/presentFrameDedup.test.ts
// (integration/0.6.8 @ 0344734d).
import { describe, it } from "node:test";
import assert from "node:assert/strict";

import { median, stddev, PRESENT_MIN_SAMPLES } from "./playout.js";
import {
  feedPresentedFrame,
  feedPresentedFrames,
  presentedDisplayMs,
  presentedFrameKey,
  INITIAL_FRAME_DEDUP_STATE,
  INITIAL_PRESENT_FRAME_METADATA_STATE,
} from "./present-dedup.js";

function assertCloseTo(actual, expected, digits = 6) {
  assert.ok(
    Math.abs(actual - expected) < 10 ** -digits / 2,
    `expected ${actual} to be close to ${expected} (precision ${digits})`,
  );
}

/** Minimal cadence summary matching React's summarizePresentWindow for test assertions. */
function summarizePresentWindow(intervalsMs) {
  const n = intervalsMs.length;
  if (n < PRESENT_MIN_SAMPLES) {
    return { n, medianMs: null, maxMs: null, sdMs: null, fpsFromMedian: null, longFrames: null };
  }
  const medianMs = median(intervalsMs);
  if (medianMs == null || medianMs <= 0) {
    return { n, medianMs: null, maxMs: null, sdMs: null, fpsFromMedian: null, longFrames: null };
  }
  const maxMs = Math.max(...intervalsMs);
  const longFrames = intervalsMs.filter((iv) => iv > 2.5 * medianMs).length;
  return {
    n,
    medianMs,
    maxMs,
    sdMs: stddev(intervalsMs),
    fpsFromMedian: 1000 / medianMs,
    longFrames,
  };
}

function runSequence(samples) {
  let state = INITIAL_FRAME_DEDUP_STATE;
  const intervals = [];
  for (const { mediaTime, nowMs } of samples) {
    const { intervalMs, nextState } = feedPresentedFrame(state, mediaTime, nowMs);
    state = nextState;
    if (intervalMs != null) intervals.push(intervalMs);
  }
  return intervals;
}

function simulateVsyncTicks(sourceFps, displayHz, frames) {
  const vsyncMs = 1000 / displayHz;
  const frameMs = 1000 / sourceFps;
  const totalMs = frames * frameMs;
  const out = [];
  let mediaTime = 0;
  let nextFrameAtMs = frameMs;
  for (let t = vsyncMs; t <= totalMs; t += vsyncMs) {
    while (t >= nextFrameAtMs) {
      mediaTime = nextFrameAtMs / 1000;
      nextFrameAtMs += frameMs;
    }
    out.push({ mediaTime, nowMs: t });
  }
  return out;
}

describe("feedPresentedFrame", () => {
  it("first callback produces no interval (nothing to measure from)", () => {
    const { intervalMs, nextState } = feedPresentedFrame(INITIAL_FRAME_DEDUP_STATE, 0, 100);
    assert.equal(intervalMs, null);
    assert.deepEqual(nextState, { lastMediaTime: 0, lastNow: 100 });
  });

  it("a distinct mediaTime produces the elapsed interval", () => {
    const s1 = feedPresentedFrame(INITIAL_FRAME_DEDUP_STATE, 0, 0);
    const s2 = feedPresentedFrame(s1.nextState, 1 / 60, 16.67);
    assertCloseTo(s2.intervalMs, 16.67, 6);
  });

  it("a duplicate mediaTime (same frame re-presented) yields no sample and preserves state", () => {
    const s1 = feedPresentedFrame(INITIAL_FRAME_DEDUP_STATE, 5, 0);
    const s2 = feedPresentedFrame(s1.nextState, 5, 10);
    assert.equal(s2.intervalMs, null);
    assert.deepEqual(s2.nextState, s1.nextState);
  });

  it("a duplicate tick does not truncate the eventual distinct interval", () => {
    const seq = [
      { mediaTime: 0, nowMs: 0 },
      { mediaTime: 0, nowMs: 10 },
      { mediaTime: 1, nowMs: 20 },
    ];
    assert.deepEqual(runSequence(seq), [20]);
  });

  it("no metadata (rAF fallback path) treats every callback as distinct — unchanged pre-#263 behavior", () => {
    const seq = [
      { mediaTime: undefined, nowMs: 0 },
      { mediaTime: undefined, nowMs: 16 },
      { mediaTime: undefined, nowMs: 33 },
    ];
    assert.deepEqual(runSequence(seq), [16, 17]);
  });

  it("#263: 60fps source on a 98Hz display recovers ~60fps once vsync-duplicate ticks are dropped", () => {
    const seq = simulateVsyncTicks(60, 98, 300);
    const intervals = runSequence(seq);
    for (const iv of intervals) {
      assert.ok(iv > 9, `expected interval > 9 ms, got ${iv}`);
    }
    const meanMs = intervals.reduce((a, b) => a + b, 0) / intervals.length;
    const impliedFps = 1000 / meanMs;
    assert.ok(impliedFps > 58 && impliedFps < 62, `expected ~60 fps, got ${impliedFps}`);
  });

  it("#263: 60fps source on a 120Hz display (clean 2x multiple) also recovers ~60fps", () => {
    const seq = simulateVsyncTicks(60, 120, 300);
    const intervals = runSequence(seq);
    const meanMs = intervals.reduce((a, b) => a + b, 0) / intervals.length;
    const impliedFps = 1000 / meanMs;
    assert.ok(impliedFps > 59 && impliedFps < 61, `expected ~60 fps, got ${impliedFps}`);
  });

  it("does not mask a real dropped frame: a genuinely missing source frame still reads as a long, low-fps interval", () => {
    const seq = [
      { mediaTime: 0, nowMs: 0 },
      { mediaTime: 0, nowMs: 10 },
      { mediaTime: 0, nowMs: 20 },
      { mediaTime: 1 / 30, nowMs: 33.34 },
    ];
    const intervals = runSequence(seq);
    assert.deepEqual(intervals, [33.34]);
    assert.ok(1000 / intervals[0] < 31);
  });
});

describe("presentedFrameKey", () => {
  const run = (frames, key) => {
    let state = INITIAL_FRAME_DEDUP_STATE;
    const out = [];
    for (const f of frames) {
      const r = feedPresentedFrame(state, key(f), f.nowMs);
      state = r.nextState;
      if (r.intervalMs != null) out.push(r.intervalMs);
    }
    return out;
  };
  const viaKey = (f) => presentedFrameKey(f);
  const viaMediaTime = (f) => f.mediaTime;

  const firefox = (gapsMs) => {
    let nowMs = 0;
    let rtp = 1347462624;
    return [0, ...gapsMs].map((gap) => {
      nowMs += gap;
      rtp += Math.round(gap * 90);
      return { mediaTime: 0, rtpTimestamp: rtp, nowMs };
    });
  };

  it("Firefox: a constant mediaTime 0 no longer empties the window", () => {
    const frames = firefox(Array(40).fill(33));
    assert.deepEqual(run(frames, viaMediaTime), []);
    const intervals = run(frames, viaKey);
    assert.equal(intervals.length, 40);
    const c = summarizePresentWindow(intervals);
    assert.equal(c.n, 40);
    assertCloseTo(c.fpsFromMedian, 1000 / 33, 5);
    assert.equal(c.sdMs, 0);
  });

  it("Firefox: a stalled stream shows as long frames", () => {
    const gaps = Array(30).fill(33);
    gaps.splice(10, 0, 400, 400, 400);
    const c = summarizePresentWindow(run(firefox(gaps), viaKey));
    assert.equal(c.longFrames, 3);
    assert.ok(c.sdMs > 60);
  });

  it("Firefox: a repeated tick for the same RTP frame is still dropped", () => {
    const frames = firefox([33, 33]);
    frames.splice(2, 0, { ...frames[1], nowMs: 50 });
    assert.deepEqual(run(frames, viaKey), [33, 33]);
  });

  it("Chrome: the same trace gives the same intervals as keying on mediaTime alone", () => {
    const rtp = 1595657622;
    const chrome = [
      { mediaTime: 0, rtpTimestamp: rtp, nowMs: 0 },
      { mediaTime: 0, rtpTimestamp: rtp, nowMs: 10 },
      { mediaTime: 0.0167, rtpTimestamp: rtp + 1503, nowMs: 17 },
      { mediaTime: 0.0167, rtpTimestamp: rtp + 1503, nowMs: 27 },
      { mediaTime: 0.0333, rtpTimestamp: rtp + 3000, nowMs: 34 },
      { mediaTime: 0.0667, rtpTimestamp: rtp + 6003, nowMs: 67 },
    ];
    assert.deepEqual(run(chrome, viaKey), [17, 17, 33]);
    assert.deepEqual(run(chrome, viaKey), run(chrome, viaMediaTime));
  });

  it("passes mediaTime through when there is no rtpTimestamp or no metadata", () => {
    assert.equal(presentedFrameKey({ mediaTime: 0 }), 0);
    assert.equal(presentedFrameKey({ mediaTime: 0.5, rtpTimestamp: 9 }), 0.5);
    assert.equal(presentedFrameKey(undefined), undefined);
  });
});

describe("feedPresentedFrames (RVFC metadata, #552)", () => {
  const run = (frames, onTimeMs = null) => {
    let state = INITIAL_PRESENT_FRAME_METADATA_STATE;
    const out = [];
    for (const f of frames) {
      const r = feedPresentedFrames(state, f.presentedFrames, f.displayMs, onTimeMs);
      state = r.nextState;
      out.push({ frames: r.frames, intervalsMs: r.intervalsMs });
    }
    return out;
  };

  it("a benign coalesce (2 frames over 2 refreshes) is two on-time frames, not one long one", () => {
    const r = run(
      [
        { presentedFrames: 10, displayMs: 1000 },
        { presentedFrames: 12, displayMs: 1033.34 },
      ],
      16.67,
    );
    assert.deepEqual(r[0], { frames: 0, intervalsMs: [] });
    assert.equal(r[1].frames, 2);
    assert.equal(r[1].intervalsMs.length, 2);
    for (const iv of r[1].intervalsMs) assertCloseTo(iv, 16.67, 2);
  });

  it("a stall inside a coalesced callback is one long frame, not spread across its frames", () => {
    const r = run(
      [
        { presentedFrames: 0, displayMs: 0 },
        { presentedFrames: 7, displayMs: 166.7 },
      ],
      16.67,
    );
    assert.deepEqual(r[1].intervalsMs.slice(0, 6), Array(6).fill(16.67));
    assertCloseTo(r[1].intervalsMs[6], 66.68, 6);
    assertCloseTo(summarizePresentWindow(r[1].intervalsMs).maxMs, 66.68, 6);
  });

  it("frames faster than on time share the span evenly", () => {
    const r = run(
      [
        { presentedFrames: 0, displayMs: 0 },
        { presentedFrames: 2, displayMs: 16.67 },
      ],
      16.67,
    );
    assert.deepEqual(r[1].intervalsMs, [8.335, 8.335]);
  });

  it("with no on-time estimate yet, a coalesced span is split evenly", () => {
    const r = run([
      { presentedFrames: 0, displayMs: 0 },
      { presentedFrames: 3, displayMs: 50 },
    ]);
    assert.equal(r[1].frames, 3);
    assert.equal(r[1].intervalsMs.length, 3);
    for (const iv of r[1].intervalsMs) assertCloseTo(iv, 50 / 3, 9);
  });

  it("a duplicate tick (presentedFrames delta 0) yields no sample and preserves state", () => {
    const r = run([
      { presentedFrames: 5, displayMs: 0 },
      { presentedFrames: 5, displayMs: 10 },
      { presentedFrames: 6, displayMs: 33.34 },
    ]);
    assert.deepEqual(r[1], { frames: 0, intervalsMs: [] });
    assert.deepEqual(r[2], { frames: 1, intervalsMs: [33.34] });
  });

  it("reseeds rather than suppressing samples when the UA counter restarts", () => {
    const r = run([
      { presentedFrames: 500, displayMs: 0 },
      { presentedFrames: 2, displayMs: 100 },
      { presentedFrames: 3, displayMs: 116.67 },
    ]);
    assert.deepEqual(r[1], { frames: 0, intervalsMs: [] });
    assert.equal(r[2].frames, 1);
    assertCloseTo(r[2].intervalsMs[0], 16.67, 6);
  });

  it("a real dropped frame still reads as one long interval (delta 1)", () => {
    const r = run(
      [
        { presentedFrames: 0, displayMs: 0 },
        { presentedFrames: 1, displayMs: 33.34 },
      ],
      16.67,
    );
    assert.deepEqual(r[1], { frames: 1, intervalsMs: [33.34] });
  });

  it("the interval is the elapsed display time, independent of callback run time", () => {
    const r = run([
      { presentedFrames: 0, displayMs: 1000 },
      { presentedFrames: 1, displayMs: 1016.67 },
      { presentedFrames: 2, displayMs: 1033.34 },
    ]);
    assertCloseTo(r[1].intervalsMs[0], 16.67, 6);
    assertCloseTo(r[2].intervalsMs[0], 16.67, 6);
  });
});

describe("presentedDisplayMs (#552)", () => {
  it("prefers expectedDisplayTime", () => {
    assert.equal(presentedDisplayMs({ expectedDisplayTime: 500, presentationTime: 480 }), 500);
  });

  it("falls back to presentationTime when expectedDisplayTime is absent", () => {
    assert.equal(presentedDisplayMs({ presentationTime: 480 }), 480);
    assert.equal(
      presentedDisplayMs({ expectedDisplayTime: Number.NaN, presentationTime: 480 }),
      480,
    );
  });

  it("is null when the UA supplied no display time", () => {
    assert.equal(presentedDisplayMs({}), null);
    assert.equal(presentedDisplayMs(undefined), null);
  });
});
