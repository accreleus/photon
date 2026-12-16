// The browser's WebTransport media path, presentation half (#23): whole access units and Opus
// packets in, pixels and sound out. WebCodecs `VideoDecoder` and `AudioDecoder` decode; a 2D canvas
// shows the newest frame once per animation frame; an `AudioContext` plays the audio through a
// small jitter buffer.
//
// The connection and every protocol rule (reassembly, NACK, FEC, feedback, audio de-duplication,
// holding units for a `config_id` whose `hello_ack` has not come) belong to core's sans-IO machine,
// which the page calls. This module only decodes and presents what that machine hands it, and
// reports what happened through `deps.report(kind, ...fields)`:
//
//   "decoder-unsupported", message   the browser cannot decode the configuration; units are dropped
//   "decoder-reset"                  the decoder failed and was recreated (core stops reporting `decoded`)
//   "need-keyframe", reason          "decode_error" (waiting after a configure or error) or "late" (backlog)
//   "first-frame"                    the first frame ever drawn
//   "audio-unsupported"              the browser cannot decode this audio; audio is ignored
//
// Ported from the Quasar web client's decodeStage.ts, audioOut.ts and audioSync.ts, minus WebGPU and
// the audio worklet: frames are drawn with a 2D canvas, and each decoded audio chunk is an
// `AudioBufferSourceNode` started at a playhead this module keeps. Nothing here throws out of an
// exported function, and `stop()` leaves no timers, decoders or frames behind.

/** Frames queued in the decoder (about 50 ms at 60 fps) that count as a backlog. */
export const MAX_DECODE_QUEUE = 3;
/** How long a backlog must last before deltas skip to a keyframe. */
export const BACKLOG_MS = 50;
/** The decoder queue never grows past this, whatever the skip is doing. */
export const MAX_DECODE_QUEUE_HARD = 15;
/** Packets held for reordering; a hole with more than this behind it is concealed. */
export const REORDER_WINDOW = 2;
/** Playback starts, and re-anchors after an underrun, this far ahead of the context clock. */
export const AUDIO_LEAD_S = 0.04;
/** Audio more than this far ahead of the context clock is dropped to catch up. */
export const AUDIO_MAX_AHEAD_S = 0.15;

/** `avc1.PPCCLL` from an avcC record's profile, constraints and level bytes. */
export function avcCodecString(avcC) {
  const hex = (b) => b.toString(16).padStart(2, "0");
  return `avc1.${hex(avcC[1])}${hex(avcC[2])}${hex(avcC[3])}`;
}

/** `hvc1.<profile>.<compat, bit-reversed>.<tier><level>[.<constraints>]` from an hvcC record (ISO 14496-15 Annex E). */
export function hevcCodecString(hvcC) {
  const space = ["", "A", "B", "C"][hvcC[1] >> 6];
  const compat = new DataView(hvcC.buffer, hvcC.byteOffset, hvcC.byteLength).getUint32(2);
  let reversed = 0;
  for (let i = 0; i < 32; i++) reversed |= ((compat >>> i) & 1) << (31 - i);
  let end = 12;
  while (end > 6 && hvcC[end - 1] === 0) end--;
  const constraints = Array.from(hvcC.subarray(6, end), (b) => "." + b.toString(16).toUpperCase());
  const tier = hvcC[1] & 0x20 ? "H" : "L";
  return `hvc1.${space}${hvcC[1] & 0x1f}.${(reversed >>> 0).toString(16).toUpperCase()}.${tier}${hvcC[12]}${constraints.join("")}`;
}

/** `av01.<profile>.<level><tier>.<depth>` from an av1C record; without one, Main 8-bit level 5.1. */
export function av1CodecString(av1C) {
  if (!av1C || av1C.length < 4) return "av01.0.13M.08";
  const profile = av1C[1] >> 5;
  const level = (av1C[1] & 0x1f).toString().padStart(2, "0");
  const tier = av1C[2] & 0x80 ? "H" : "M";
  const depth = av1C[2] & 0x40 ? (av1C[2] & 0x20 ? "12" : "10") : "08";
  return `av01.${profile}.${level}${tier}.${depth}`;
}

function decodeBase64(text) {
  const binary = atob(text);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
  return bytes;
}

/** The `VideoDecoderConfig` for a `configure` argument; throws on a description too short to read. */
export function videoDecoderConfig(cfg) {
  const description = cfg.descriptionB64 ? decodeBase64(cfg.descriptionB64) : null;
  let codec;
  if (cfg.codec === "h264") {
    if (!description || description.length < 4) throw new Error("avcC description missing or too short");
    codec = avcCodecString(description);
  } else if (cfg.codec === "h265") {
    if (!description || description.length < 13) throw new Error("hvcC description missing or too short");
    codec = hevcCodecString(description);
  } else if (cfg.codec === "av1") {
    codec = av1CodecString(description);
  } else {
    throw new Error(`unknown codec ${cfg.codec}`);
  }
  const out = {
    codec,
    codedWidth: cfg.width,
    codedHeight: cfg.height,
    optimizeForLatency: true,
    hardwareAcceleration: "no-preference",
  };
  // av1C is optional for AV1 (the sequence header rides in-band).
  if (description && description.length > 0) out.description = description;
  const cs = cfg.colorSpace;
  if (cs) {
    out.colorSpace = {
      primaries: cs.primaries,
      transfer: cs.transfer,
      matrix: cs.matrix,
      fullRange: cs.full_range === true,
    };
  }
  return out;
}

/** Serial-number difference of two u32 sequence numbers: negative when `a` is before `b`. */
/** `a - b` for the audio channel's u16 `packet_seq`, wrap-around (serial) arithmetic. */
const seqDiff = (a, b) => ((((a - b) & 0xffff) + 0x8000) & 0xffff) - 0x8000;

/**
 * @param {{ canvas: any, report: (kind: string, ...fields: any[]) => void, now?: () => number,
 *           createVideoDecoder?: (init: any) => any, createAudioDecoder?: (init: any) => any,
 *           createAudioContext?: (options: any) => any,
 *           isConfigSupported?: (kind: "video" | "audio", config: any) => Promise<{ supported?: boolean }> }} deps
 */
export function createWtMedia(deps) {
  const report = (kind, ...fields) => {
    try {
      deps.report(kind, ...fields);
    } catch (error) {
      console.error("photon-web: a media report was not delivered", error);
    }
  };
  const now = deps.now ?? (() => performance.now());
  const makeVideoDecoder = deps.createVideoDecoder ?? ((init) => new VideoDecoder(init));
  const makeAudioDecoder = deps.createAudioDecoder ?? ((init) => new AudioDecoder(init));
  const makeAudioContext = deps.createAudioContext ?? ((options) => new AudioContext(options));
  const checkSupport =
    deps.isConfigSupported ??
    ((kind, config) => (kind === "video" ? VideoDecoder : AudioDecoder).isConfigSupported(config));

  let stopped = false;
  const stats = {
    framesDecoded: 0,
    framesDropped: 0,
    decodeMsTotal: 0,
    presented: 0,
    keyframeWaits: 0,
    audioPackets: 0,
    audioConcealed: 0,
  };

  // ---- Video ----

  /** configId -> the VideoDecoderConfig (null: unsupported or unreadable). */
  const configs = new Map();
  let active = null; // { id, dcfg, supported } for the latest configure()
  let decoder = null;
  let generation = 0;
  /** Deltas are useless until a keyframe: after a (re)configure, a decoder error or a skip. */
  let needKey = true;
  let askedKey = false;
  /** The decoder has output a frame since its last configure (a recovery frame is decodable). */
  let decodedSinceConfigure = false;
  let backlogSince = null;
  let skipArmed = true;
  let rearmAt = null;
  /** ts90k unwrapped across u32 wraps, and the last raw value. */
  let lastTs90k = null;
  let unwrapped90k = 0;
  /** chunk timestamp (us) -> decode() time, for the decode-time counters. */
  const decodeStarts = new Map();

  function chunkTimestampUs(ts90k) {
    const raw = ts90k >>> 0;
    if (lastTs90k === null) {
      unwrapped90k = raw;
    } else {
      // A step under half the range is forward, else backward (a late unit from before a wrap).
      const step = (raw - lastTs90k) | 0;
      unwrapped90k += step;
    }
    lastTs90k = raw;
    return Math.round((unwrapped90k * 1000) / 90);
  }

  function closeDecoder() {
    const old = decoder;
    decoder = null;
    decodeStarts.clear();
    if (!old) return;
    try {
      if (old.state !== "closed") old.close();
    } catch {
      /* already closed */
    }
  }

  /** Wait for a keyframe. A skip (`late`) keeps the decoder and its picture, so a recovery frame
   *  can still end the wait; a configure or a decoder error (`keepPicture` false) cannot. */
  function wantKey(reason, keepPicture = reason === "late") {
    needKey = true;
    if (!keepPicture) decodedSinceConfigure = false;
    askedKey = reason !== undefined;
    if (reason) {
      stats.keyframeWaits++;
      report("need-keyframe", reason);
    }
  }

  function buildDecoder(dcfg) {
    const created = makeVideoDecoder({
      output: (frame) => onOutput(created, frame),
      error: (error) => onDecoderError(created, error),
    });
    created.configure(dcfg);
    return created;
  }

  function onDecoderError(which, error) {
    if (stopped || which !== decoder) return;
    console.warn("photon-web: video decoder error", error);
    report("decoder-reset");
    resetDecoder();
  }

  /** A decode error closes the decoder: make a new one under the same configuration and wait for a keyframe. */
  function resetDecoder() {
    closeDecoder();
    wantKey();
    backlogSince = null;
    if (!active || !active.dcfg) return;
    try {
      decoder = buildDecoder(active.dcfg);
    } catch (error) {
      decoder = null;
      report("decoder-unsupported", String(error?.message ?? error));
    }
  }

  function configure(cfg) {
    if (stopped) return;
    try {
      if (active && active.id === cfg.configId) return; // a resync of the live configuration
      const gen = ++generation;
      let dcfg = null;
      try {
        dcfg = videoDecoderConfig(cfg);
      } catch (error) {
        report("decoder-unsupported", String(error?.message ?? error));
      }
      configs.set(cfg.configId, dcfg);
      // Units that arrive while the support check runs wait for the decoder (the first keyframe
      // comes within milliseconds of the hello_ack), instead of being dropped and asked for again.
      active = { id: cfg.configId, dcfg, checking: !!dcfg, waiting: [] };
      closeDecoder();
      wantKey();
      if (!dcfg) return;
      Promise.resolve()
        .then(() => checkSupport("video", dcfg))
        .catch(() => ({ supported: false }))
        .then((support) => {
          if (stopped || gen !== generation) return;
          const waiting = active.waiting;
          active.checking = false;
          active.waiting = [];
          if (!support || !support.supported) {
            report("decoder-unsupported", `${dcfg.codec} is not supported`);
            return;
          }
          try {
            decoder = buildDecoder(dcfg);
          } catch (error) {
            decoder = null;
            report("decoder-unsupported", String(error?.message ?? error));
            return;
          }
          for (const u of waiting) unit(u);
        });
    } catch (error) {
      console.error("photon-web: video configure failed", error);
    }
  }

  function unit(u) {
    if (stopped) return;
    try {
      if (active && active.checking && u.configId === active.id) {
        if (active.waiting.length < 120) active.waiting.push(u);
        return;
      }
      if (!active || !decoder || u.configId !== active.id) {
        stats.framesDropped++; // no decoder for this configuration (yet)
        return;
      }
      const queued = decoder.decodeQueueSize ?? 0;
      // A decoder that never catches up would queue without bound: at the cap, drop and ask again.
      if (queued >= MAX_DECODE_QUEUE_HARD) {
        stats.framesDropped++;
        if (u.keyframe || !needKey) wantKey("late");
        return;
      }
      // A burst of jank drains on its own; only a backlog lasting over BACKLOG_MS is worth a skip.
      if (queued <= MAX_DECODE_QUEUE) backlogSince = null;
      else backlogSince ??= now();
      if (!u.keyframe && !needKey && skipArmed && backlogSince !== null && now() - backlogSince > BACKLOG_MS) {
        skipArmed = false;
        backlogSince = null;
        wantKey("late");
      }
      const timestamp = chunkTimestampUs(u.ts90k);
      if ((u.keyframe || (u.recovery && needKey)) && !skipArmed) rearmAt ??= timestamp;
      if (needKey && !u.keyframe) {
        // A recovery frame refreshes the picture, but only on a decoder that has a picture to refresh.
        // §Loss recovery 6: for the wait it is a keyframe: given as a delta, it ends the wait.
        if (u.recovery && decodedSinceConfigure) {
          needKey = false;
        } else {
          stats.framesDropped++;
          if (!askedKey) {
            askedKey = true;
            stats.keyframeWaits++;
            report("need-keyframe", "decode_error");
          }
          return;
        }
      } else if (u.keyframe) {
        needKey = false;
      }
      const chunk = new EncodedVideoChunk({
        type: u.keyframe ? "key" : "delta",
        timestamp,
        data: u.data, // already copied out of the module's shared memory (wt.js)
      });
      decodeStarts.set(timestamp, now());
      decoder.decode(chunk);
    } catch (error) {
      console.warn("photon-web: video decode failed", error);
      if (decoder) onDecoderError(decoder, error);
    }
  }

  // ---- Present ----

  let pendingFrame = null;
  let rafId = null;
  let ctx2d = null;
  let drewFirst = false;

  function onOutput(which, frame) {
    try {
      if (stopped || which !== decoder) {
        frame.close();
        return;
      }
      decodedSinceConfigure = true;
      const started = decodeStarts.get(frame.timestamp);
      if (started !== undefined) {
        decodeStarts.delete(frame.timestamp);
        stats.framesDecoded++;
        stats.decodeMsTotal += Math.max(0, now() - started);
      }
      if (rearmAt !== null && frame.timestamp >= rearmAt) {
        skipArmed = true;
        rearmAt = null;
      }
      if (pendingFrame) {
        stats.framesDropped++;
        closeQuietly(pendingFrame);
      }
      pendingFrame = frame;
      if (rafId === null) rafId = globalThis.requestAnimationFrame(present);
    } catch (error) {
      console.warn("photon-web: a decoded frame was not queued", error);
      closeQuietly(frame);
    }
  }

  function closeQuietly(thing) {
    try {
      thing.close();
    } catch {
      /* already closed */
    }
  }

  function present() {
    rafId = null;
    const frame = pendingFrame;
    pendingFrame = null;
    if (!frame) return;
    try {
      if (stopped) return;
      const canvas = deps.canvas;
      const w = frame.displayWidth ?? frame.codedWidth;
      const h = frame.displayHeight ?? frame.codedHeight;
      if (canvas.width !== w) canvas.width = w;
      if (canvas.height !== h) canvas.height = h;
      ctx2d ??= canvas.getContext("2d");
      ctx2d.drawImage(frame, 0, 0, canvas.width, canvas.height);
      stats.presented++;
      if (!drewFirst) {
        drewFirst = true;
        report("first-frame");
      }
    } catch (error) {
      console.warn("photon-web: a frame was not drawn", error);
    } finally {
      closeQuietly(frame);
    }
  }

  // ---- Audio ----

  let audioCtx = null;
  let gain = null;
  let audioDecoder = null;
  let audioGen = 0;
  let audioPtimeS = 0.01;
  let held = false;
  let nextSeq = null;
  /** packetSeq -> packet, waiting for its turn. */
  const reorder = new Map();
  let playhead = null;
  const sources = new Set();

  function teardownAudio() {
    audioGen++;
    for (const source of sources) {
      try {
        source.onended = null;
        source.stop();
        source.disconnect();
      } catch {
        /* never started, or already stopped */
      }
    }
    sources.clear();
    reorder.clear();
    nextSeq = null;
    playhead = null;
    if (audioDecoder) {
      try {
        if (audioDecoder.state !== "closed") audioDecoder.close();
      } catch {
        /* already closed */
      }
      audioDecoder = null;
    }
    if (audioCtx) {
      try {
        const closing = audioCtx.close();
        if (closing && closing.catch) closing.catch(() => {});
      } catch {
        /* already closed */
      }
      audioCtx = null;
      gain = null;
    }
  }

  function audioConfig(a) {
    if (stopped) return;
    try {
      teardownAudio();
      if (!a) return;
      const gen = audioGen;
      audioPtimeS = (a.ptimeMs > 0 ? a.ptimeMs : 10) / 1000;
      const dcfg = { codec: "opus", sampleRate: a.sampleRate, numberOfChannels: a.channels };
      Promise.resolve()
        .then(() => checkSupport("audio", dcfg))
        .catch(() => ({ supported: false }))
        .then((support) => {
          if (stopped || gen !== audioGen) return;
          if (!support || !support.supported) {
            report("audio-unsupported");
            return;
          }
          try {
            audioCtx = makeAudioContext({ sampleRate: 48000, latencyHint: "interactive" });
            gain = audioCtx.createGain();
            gain.gain.value = held ? 0 : 1;
            gain.connect(audioCtx.destination);
            audioDecoder = makeAudioDecoder({
              output: (data) => onAudioOutput(gen, data),
              error: (error) => {
                console.warn("photon-web: audio decoder error", error);
                if (gen === audioGen) teardownAudio();
              },
            });
            audioDecoder.configure(dcfg);
            tryResume();
          } catch (error) {
            console.warn("photon-web: audio setup failed", error);
            teardownAudio();
            report("audio-unsupported");
          }
        });
    } catch (error) {
      console.error("photon-web: audio configure failed", error);
    }
  }

  function tryResume() {
    try {
      if (audioCtx && audioCtx.state === "suspended") {
        const resuming = audioCtx.resume();
        if (resuming && resuming.catch) resuming.catch(() => {});
      }
    } catch {
      /* needs a user gesture; resumeAudio() retries */
    }
  }

  function decodePacket(p) {
    stats.audioPackets++;
    try {
      audioDecoder.decode(
        new EncodedAudioChunk({
          type: "key",
          timestamp: Number.isFinite(p.captureUs) ? p.captureUs : 0,
          data: p.data.slice(), // p.data may view a SharedArrayBuffer
        }),
      );
    } catch (error) {
      console.warn("photon-web: audio decode failed", error);
    }
  }

  function drainReorder() {
    while (reorder.has(nextSeq)) {
      const p = reorder.get(nextSeq);
      reorder.delete(nextSeq);
      nextSeq = (nextSeq + 1) & 0xffff;
      decodePacket(p);
    }
  }

  function audio(p) {
    if (stopped || !audioDecoder) return;
    try {
      const seq = p.packetSeq & 0xffff;
      if (nextSeq === null) nextSeq = seq;
      if (seqDiff(seq, nextSeq) < 0) return; // behind what was already decoded or concealed
      reorder.set(seq, p);
      drainReorder();
      // At most REORDER_WINDOW packets wait for a hole: past that the hole is lost, and concealed.
      while (reorder.size > REORDER_WINDOW) {
        let lowest = null;
        for (const key of reorder.keys()) {
          if (lowest === null || seqDiff(key, lowest) < 0) lowest = key;
        }
        const gap = seqDiff(lowest, nextSeq);
        stats.audioConcealed += gap;
        // Keep the stream's timing: the lost packets' time plays as silence.
        if (playhead !== null) playhead += gap * audioPtimeS;
        nextSeq = lowest;
        drainReorder();
      }
    } catch (error) {
      console.warn("photon-web: an audio packet was not handled", error);
    }
  }

  function onAudioOutput(gen, data) {
    try {
      if (stopped || gen !== audioGen || !audioCtx || !gain) return;
      tryResume();
      const channels = data.numberOfChannels;
      const frames = data.numberOfFrames;
      const buffer = audioCtx.createBuffer(channels, frames, data.sampleRate);
      for (let ch = 0; ch < channels; ch++) {
        const plane = new Float32Array(frames);
        data.copyTo(plane, { planeIndex: ch, format: "f32-planar" });
        if (buffer.copyToChannel) buffer.copyToChannel(plane, ch);
        else buffer.getChannelData(ch).set(plane);
      }
      const clock = audioCtx.currentTime;
      if (playhead === null || playhead < clock) {
        playhead = clock + AUDIO_LEAD_S; // first packet, or an underrun: re-anchor
      } else if (playhead - clock > AUDIO_MAX_AHEAD_S) {
        return; // drifted too far ahead: drop this chunk to catch up
      }
      const source = audioCtx.createBufferSource();
      source.buffer = buffer;
      source.connect(gain);
      source.onended = () => sources.delete(source);
      sources.add(source);
      source.start(playhead);
      playhead += frames / data.sampleRate;
    } catch (error) {
      console.warn("photon-web: an audio chunk was not scheduled", error);
    } finally {
      closeQuietly(data);
    }
  }

  function holdAudio(value) {
    held = !!value;
    try {
      if (gain) gain.gain.value = held ? 0 : 1;
    } catch {
      /* the context closed */
    }
  }

  function resumeAudio() {
    if (!stopped) tryResume();
  }

  function counters() {
    return { ...stats, audioState: audioCtx?.state ?? null };
  }

  function stop() {
    if (stopped) return;
    stopped = true;
    generation++;
    try {
      closeDecoder();
      if (rafId !== null && globalThis.cancelAnimationFrame) globalThis.cancelAnimationFrame(rafId);
      rafId = null;
      if (pendingFrame) closeQuietly(pendingFrame);
      pendingFrame = null;
      teardownAudio();
      const canvas = deps.canvas;
      try {
        const c = ctx2d ?? canvas.getContext?.("2d");
        if (c && c.clearRect) c.clearRect(0, 0, canvas.width, canvas.height);
      } catch {
        /* nothing to clear */
      }
    } catch (error) {
      console.error("photon-web: stop failed", error);
    }
  }

  return { configure, unit, audioConfig, audio, holdAudio, resumeAudio, counters, stop };
}
export const seqDiffForTest = seqDiff;
