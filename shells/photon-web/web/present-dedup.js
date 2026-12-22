// Presentation samples from requestVideoFrameCallback, ported from the React client
// (accreleus/quasar integration/0.6.8 @ 0344734d: web/src/webrtc/presentFrameDedup.ts).
//
// Two sources, never mixed:
// 1. rVFC frame metadata (`feedPresentedFrames`): count presented frames from the UA's own
//    `presentedFrames` counter and take intervals from `expectedDisplayTime` (else
//    `presentationTime`). Inside a coalesced callback covering N frames, N-1 frames are taken as
//    on time (`onTimeMs`) and the remainder goes to one long interval (#1791).
// 2. Callback cadence (`feedPresentedFrame`): when `presentedFrames` or display time is absent,
//    intervals come from `performance.now()` with `presentedFrameKey` (`mediaTime`, or
//    `rtpTimestamp` when Firefox reports `mediaTime === 0`) de-duplication (#263, #686).

/** Fresh state for the start of a session or a new drain window (callback cadence). */
export const INITIAL_FRAME_DEDUP_STATE = Object.freeze({
  lastMediaTime: null,
  lastNow: null,
});

/**
 * Fold one callback tick into the running callback-cadence dedup state.
 * `mediaTime` is the frame key from `presentedFrameKey()`. `null`/`undefined` treats every
 * callback as distinct.
 */
export function feedPresentedFrame(state, mediaTime, nowMs) {
  const hasMediaTime = typeof mediaTime === "number" && Number.isFinite(mediaTime);

  if (hasMediaTime && state.lastMediaTime != null && mediaTime === state.lastMediaTime) {
    // Duplicate tick for an already-presented frame: leave state untouched so the next distinct
    // frame spans the full elapsed gap (#263).
    return { intervalMs: null, nextState: state };
  }

  const intervalMs = state.lastNow != null ? nowMs - state.lastNow : null;
  return {
    intervalMs,
    nextState: {
      lastMediaTime: hasMediaTime ? mediaTime : state.lastMediaTime,
      lastNow: nowMs,
    },
  };
}

/** Fresh state for the start of a session or a new cadence run (rVFC metadata). */
export const INITIAL_PRESENT_FRAME_METADATA_STATE = Object.freeze({
  lastPresentedFrames: null,
  lastDisplayMs: null,
});

/**
 * The instant a displayed frame is shown on the rVFC metadata clock (#552):
 * `expectedDisplayTime` when the UA supplies it, else `presentationTime`, else null.
 */
export function presentedDisplayMs(metadata) {
  const expected = metadata?.expectedDisplayTime;
  if (typeof expected === "number" && Number.isFinite(expected)) return expected;
  const presentation = metadata?.presentationTime;
  if (typeof presentation === "number" && Number.isFinite(presentation)) return presentation;
  return null;
}

/**
 * Fold one rVFC callback into the running metadata state (#552, #1791).
 * `delta === 0` is a duplicate tick (no sample, state preserved); `delta < 0` reseeds when the
 * UA counter restarts; a coalesced callback (`delta > 1`) assigns `delta - 1` intervals at
 * `min(onTimeMs, elapsed / delta)` and puts only the excess into one long interval.
 */
export function feedPresentedFrames(state, presentedFrames, displayMs, onTimeMs = null) {
  const seed = {
    frames: 0,
    intervalsMs: [],
    nextState: { lastPresentedFrames: presentedFrames, lastDisplayMs: displayMs },
  };
  if (state.lastPresentedFrames == null) return seed;
  const delta = presentedFrames - state.lastPresentedFrames;
  if (delta < 0) return seed;
  if (delta === 0) return { frames: 0, intervalsMs: [], nextState: state };

  const elapsed = state.lastDisplayMs != null ? displayMs - state.lastDisplayMs : null;
  const nextState = { lastPresentedFrames: presentedFrames, lastDisplayMs: displayMs };
  if (elapsed == null || elapsed <= 0) return { frames: delta, intervalsMs: [], nextState };
  const onTime = Math.min(onTimeMs != null && onTimeMs > 0 ? onTimeMs : Infinity, elapsed / delta);
  const intervalsMs = Array.from({ length: delta - 1 }, () => onTime);
  intervalsMs.push(elapsed - (delta - 1) * onTime);
  return { frames: delta, intervalsMs, nextState };
}

/**
 * Frame identity for `feedPresentedFrame` (#686): Firefox reports `mediaTime === 0` on every
 * WebRTC frame and carries frame identity in `rtpTimestamp`.
 */
export function presentedFrameKey(metadata) {
  if (metadata?.mediaTime === 0 && typeof metadata.rtpTimestamp === "number") {
    return metadata.rtpTimestamp;
  }
  return metadata?.mediaTime;
}
