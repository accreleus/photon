// node --test shells/photon-web/web/wt-media.test.mjs — the WebTransport presentation half
// (wt-media.js) against fake WebCodecs, canvas and AudioContext: no browser needed.
import { test } from "node:test";
import assert from "node:assert/strict";
import {
  createWtMedia,
  avcCodecString,
  hevcCodecString,
  av1CodecString,
} from "./wt-media.js";

const tick = () => new Promise((resolve) => setImmediate(resolve));

class FakeChunk {
  constructor(init) { Object.assign(this, init); }
}
globalThis.EncodedVideoChunk = FakeChunk;
globalThis.EncodedAudioChunk = FakeChunk;

let rafQueue = [];
globalThis.requestAnimationFrame = (fn) => { rafQueue.push(fn); return rafQueue.length; };
globalThis.cancelAnimationFrame = () => { rafQueue = []; };
const runFrame = () => { const q = rafQueue; rafQueue = []; q.forEach((fn) => fn(0)); };

const b64 = (bytes) => Buffer.from(bytes).toString("base64");
const AVCC = [1, 0x64, 0x00, 0x1f, 0xff];
const HVCC = [1, 0x01, 0x60, 0, 0, 0, 0xb0, 0, 0, 0, 0, 0, 93, 0xf0];
const AV1C = [0x81, 0x08, 0x0c, 0x00];

class FakeVideoDecoder {
  constructor(init) { this.init = init; this.state = "unconfigured"; this.decodeQueueSize = 0; this.chunks = []; this.configs = []; }
  configure(c) { this.configs.push(c); this.state = "configured"; }
  decode(chunk) { this.chunks.push(chunk); }
  close() { this.state = "closed"; }
}
class FakeFrame {
  constructor(timestamp, w = 1280, h = 720) { this.timestamp = timestamp; this.displayWidth = w; this.displayHeight = h; this.closed = false; }
  close() { this.closed = true; }
}
function fakeCanvas() {
  const calls = [];
  const c = { width: 0, height: 0, calls, getContext: () => ({
    drawImage: (...a) => calls.push(["draw", ...a]),
    clearRect: (...a) => calls.push(["clear", ...a]),
  }) };
  return c;
}

function rig(extra = {}) {
  const reports = [];
  const decoders = [];
  const canvas = fakeCanvas();
  let t = 0;
  const media = createWtMedia({
    canvas,
    report: (...r) => reports.push(r),
    now: () => t,
    createVideoDecoder: (init) => { const d = new FakeVideoDecoder(init); decoders.push(d); return d; },
    isConfigSupported: async () => ({ supported: true }),
    ...extra,
  });
  return { media, reports, decoders, canvas, advance: (ms) => { t += ms; } };
}
const cfg = (over = {}) => ({ configId: 1, codec: "h264", descriptionB64: b64(AVCC), width: 1280, height: 720, fps: 60, ...over });
let ts = 0;
const u = (over = {}) => ({ keyframe: false, recovery: false, configId: 1, frameSeq: 1, ts90k: (ts += 1500), captureUs: 0, data: new Uint8Array([1, 2, 3]), ...over });
const kinds = (reports) => reports.map((r) => r.join(":"));

test("codec strings from avcC, hvcC and av1C records", () => {
  assert.equal(avcCodecString(Uint8Array.from(AVCC)), "avc1.64001f");
  assert.equal(hevcCodecString(Uint8Array.from(HVCC)), "hvc1.1.6.L93.B0");
  assert.equal(av1CodecString(Uint8Array.from(AV1C)), "av01.0.08M.08");
  assert.equal(av1CodecString(new Uint8Array(0)), "av01.0.13M.08");
});

test("configure builds the decoder config from the description and colour space", async () => {
  const { media, decoders } = rig();
  media.configure(cfg({ colorSpace: { primaries: "bt709", transfer: "bt709", matrix: "bt709", full_range: false } }));
  await tick();
  const c = decoders[0].configs[0];
  assert.equal(c.codec, "avc1.64001f");
  assert.equal(c.optimizeForLatency, true);
  assert.equal(c.hardwareAcceleration, "no-preference");
  assert.deepEqual([...c.description], AVCC);
  assert.deepEqual(c.colorSpace, { primaries: "bt709", transfer: "bt709", matrix: "bt709", fullRange: false });
  const h = rig();
  h.media.configure(cfg({ configId: 2, codec: "h265", descriptionB64: b64(HVCC) }));
  await tick();
  assert.equal(h.decoders[0].configs[0].codec, "hvc1.1.6.L93.B0");
  const a = rig();
  a.media.configure(cfg({ configId: 3, codec: "av1", descriptionB64: null }));
  await tick();
  assert.equal(a.decoders[0].configs[0].codec, "av01.0.13M.08");
  assert.equal("description" in a.decoders[0].configs[0], false);
});

test("an unsupported configuration reports and drops units", async () => {
  const { media, reports, decoders } = rig({ isConfigSupported: async () => ({ supported: false }) });
  media.configure(cfg());
  await tick();
  assert.equal(reports[0][0], "decoder-unsupported");
  media.unit(u({ keyframe: true }));
  assert.equal(decoders.length, 0);
  assert.equal(media.counters().framesDropped, 1);
});

test("units before a keyframe are dropped, one need-keyframe, then the keyframe decodes", async () => {
  const { media, reports, decoders } = rig();
  media.configure(cfg());
  await tick();
  media.unit(u());
  media.unit(u());
  assert.deepEqual(kinds(reports), ["need-keyframe:decode_error"]);
  assert.equal(decoders[0].chunks.length, 0);
  media.unit(u({ keyframe: true }));
  media.unit(u());
  assert.deepEqual(decoders[0].chunks.map((c) => c.type), ["key", "delta"]);
  assert.equal(media.counters().keyframeWaits, 1);
});

test("a unit for another config is dropped; ts90k maps to microseconds across a u32 wrap", async () => {
  const { media, decoders } = rig();
  media.configure(cfg());
  await tick();
  media.unit(u({ configId: 9, keyframe: true }));
  assert.equal(decoders[0].chunks.length, 0);
  media.unit(u({ keyframe: true, ts90k: 0xffffff00 }));
  media.unit(u({ ts90k: 0x00000100 }));
  const [a, b] = decoders[0].chunks.map((c) => c.timestamp);
  assert.equal(b - a, Math.round((0x200 * 1000) / 90));
});

test("a decoder error reports decoder-reset, recreates, and waits for a keyframe once", async () => {
  const { media, reports, decoders } = rig();
  media.configure(cfg());
  await tick();
  media.unit(u({ keyframe: true }));
  decoders[0].init.error(new Error("boom"));
  assert.equal(reports[0][0], "decoder-reset");
  assert.equal(decoders.length, 2);
  assert.equal(decoders[0].state, "closed");
  media.unit(u());
  media.unit(u());
  assert.deepEqual(kinds(reports), ["decoder-reset", "need-keyframe:decode_error"]);
  media.unit(u({ keyframe: true }));
  assert.equal(decoders[1].chunks.length, 1);
});

test("a recovery frame is dropped after configure but decoded once the decoder has output", async () => {
  const { media, decoders } = rig();
  media.configure(cfg());
  await tick();
  media.unit(u({ recovery: true }));
  assert.equal(decoders[0].chunks.length, 0);
  media.unit(u({ keyframe: true }));
  media.unit(u({ recovery: true }));
  assert.equal(decoders[0].chunks.length, 2);
  // After a late skip the decoder still has a picture: a recovery frame passes, a plain delta does not.
  decoders[0].decodeQueueSize = 5;
  const dec = decoders[0];
  dec.init.output(new FakeFrame(dec.chunks[0].timestamp));
});

test("after a late skip a recovery frame ends the wait and deltas decode again", async () => {
  const { media, decoders, advance } = rig();
  media.configure(cfg());
  await tick();
  media.unit(u({ keyframe: true }));
  const dec = decoders[0];
  dec.init.output(new FakeFrame(dec.chunks[0].timestamp));
  dec.decodeQueueSize = 5;
  media.unit(u());
  advance(60);
  media.unit(u()); // the skip: waiting now
  dec.decodeQueueSize = 0;
  const before = dec.chunks.length;
  media.unit(u()); // a plain delta: dropped
  assert.equal(dec.chunks.length, before);
  media.unit(u({ recovery: true }));
  media.unit(u());
  assert.equal(dec.chunks.length, before + 2, "the recovery frame and the delta after it");
});

test("a backlog skips deltas to the next keyframe with need-keyframe late", async () => {
  const { media, reports, decoders, advance } = rig();
  media.configure(cfg());
  await tick();
  media.unit(u({ keyframe: true }));
  decoders[0].decodeQueueSize = 5;
  media.unit(u());
  advance(60);
  media.unit(u());
  media.unit(u());
  assert.deepEqual(kinds(reports), ["need-keyframe:late"]);
  assert.equal(decoders[0].chunks.length, 2);
});

test("only the newest decoded frame is drawn per animation frame; the rest are closed", async () => {
  const { media, reports, decoders, canvas } = rig();
  media.configure(cfg());
  await tick();
  media.unit(u({ keyframe: true }));
  const d = decoders[0];
  const f1 = new FakeFrame(d.chunks[0].timestamp);
  const f2 = new FakeFrame(d.chunks[0].timestamp + 1, 1920, 1080);
  d.init.output(f1);
  d.init.output(f2);
  assert.equal(f1.closed, true);
  assert.equal(f2.closed, false);
  runFrame();
  assert.equal(f2.closed, true);
  assert.equal(canvas.width, 1920);
  assert.equal(canvas.calls.filter((c) => c[0] === "draw").length, 1);
  assert.equal(media.counters().presented, 1);
  const f3 = new FakeFrame(0);
  d.init.output(f3);
  runFrame();
  assert.equal(media.counters().presented, 2);
  assert.deepEqual(kinds(reports).filter((k) => k === "first-frame"), ["first-frame"]);
  assert.equal(media.counters().framesDecoded, 1);
});

// ---- audio ----

class FakeAudioData {
  constructor() { this.numberOfChannels = 2; this.numberOfFrames = 480; this.sampleRate = 48000; this.closed = false; }
  copyTo(dest) { dest.fill(0.5); }
  close() { this.closed = true; }
}
class FakeAudioDecoder {
  constructor(init) { this.init = init; this.state = "unconfigured"; this.chunks = []; }
  configure() { this.state = "configured"; }
  decode(c) { this.chunks.push(c); }
  close() { this.state = "closed"; }
}
class FakeAudioContext {
  constructor(opts) {
    this.opts = opts; this.state = "suspended"; this.currentTime = 1; this.destination = {};
    this.resumes = 0; this.closed = false; this.starts = []; this.gain = { gain: { value: 1 }, connect() {} };
  }
  createGain() { return this.gain; }
  createBuffer(ch, n, rate) { return { ch, n, rate, copyToChannel() {} }; }
  createBufferSource() {
    const ctx = this;
    return { connect() {}, disconnect() {}, stop() { this.stopped = true; }, start(t) { ctx.starts.push(t); } };
  }
  resume() { this.resumes++; this.state = "running"; return Promise.resolve(); }
  close() { this.closed = true; return Promise.resolve(); }
}

async function audioRig() {
  const contexts = [];
  const audioDecoders = [];
  const r = rig({
    createAudioContext: (o) => { const c = new FakeAudioContext(o); contexts.push(c); return c; },
    createAudioDecoder: (init) => { const d = new FakeAudioDecoder(init); audioDecoders.push(d); return d; },
  });
  r.media.audioConfig({ channels: 2, sampleRate: 48000, ptimeMs: 10 });
  await tick();
  return { ...r, contexts, audioDecoders };
}
const pkt = (seq) => ({ packetSeq: seq, ts48k: seq * 480, captureUs: seq * 10000, data: new Uint8Array([seq]) });

test("audio: reorder window decodes in order, a hole past the window is concealed", async () => {
  const { media, audioDecoders, contexts } = await audioRig();
  assert.deepEqual(contexts[0].opts, { sampleRate: 48000, latencyHint: "interactive" });
  media.audio(pkt(10));
  media.audio(pkt(12)); // 11 missing: held
  media.audio(pkt(13));
  assert.deepEqual(audioDecoders[0].chunks.map((c) => c.data[0]), [10]);
  media.audio(pkt(11)); // fills the hole
  assert.deepEqual(audioDecoders[0].chunks.map((c) => c.data[0]), [10, 11, 12, 13]);
  media.audio(pkt(16));
  media.audio(pkt(17));
  media.audio(pkt(18)); // 14, 15 missing and three held: concealed
  assert.deepEqual(audioDecoders[0].chunks.map((c) => c.data[0]), [10, 11, 12, 13, 16, 17, 18]);
  assert.equal(media.counters().audioConcealed, 2);
  media.audio(pkt(14)); // too late
  assert.equal(audioDecoders[0].chunks.length, 7);
  assert.equal(media.counters().audioPackets, 7);
});

test("audio: scheduling, underrun re-anchor, drift drop, hold and resume", async () => {
  const { media, audioDecoders, contexts } = await audioRig();
  const ctx = contexts[0];
  const out = (d = new FakeAudioData()) => { audioDecoders[0].init.output(d); return d; };
  const d1 = out();
  assert.equal(d1.closed, true);
  assert.ok(Math.abs(ctx.starts[0] - 1.04) < 1e-9);
  out();
  assert.ok(Math.abs(ctx.starts[1] - 1.05) < 1e-9);
  ctx.currentTime = 5; // underrun
  out();
  assert.ok(Math.abs(ctx.starts[2] - 5.04) < 1e-9);
  for (let i = 0; i < 30; i++) out(); // runs ahead of the 150 ms bound
  assert.ok(ctx.starts.length < 33);
  media.holdAudio(true);
  assert.equal(ctx.gain.gain.value, 0);
  media.holdAudio(false);
  assert.equal(ctx.gain.gain.value, 1);
  ctx.state = "suspended";
  const before = ctx.resumes;
  media.resumeAudio();
  assert.equal(ctx.resumes, before + 1);
});

test("an unsupported audio config reports and ignores audio", async () => {
  const reports = [];
  const media = createWtMedia({
    canvas: fakeCanvas(),
    report: (...r) => reports.push(r),
    isConfigSupported: async (kind) => ({ supported: kind === "video" }),
    createAudioContext: () => { throw new Error("no context expected"); },
  });
  media.audioConfig({ channels: 2, sampleRate: 48000, ptimeMs: 10 });
  await tick();
  media.audio(pkt(1));
  assert.deepEqual(kinds(reports), ["audio-unsupported"]);
  assert.equal(media.counters().audioPackets, 0);
});

test("stop closes everything, clears the canvas, and is idempotent", async () => {
  const { media, decoders, canvas, contexts, audioDecoders } = await audioRig();
  media.configure(cfg());
  await tick();
  media.unit(u({ keyframe: true }));
  const frame = new FakeFrame(decoders[0].chunks[0].timestamp);
  decoders[0].init.output(frame);
  media.stop();
  media.stop();
  assert.equal(frame.closed, true);
  assert.equal(decoders[0].state, "closed");
  assert.equal(audioDecoders[0].state, "closed");
  assert.equal(contexts[0].closed, true);
  assert.equal(rafQueue.length, 0);
  assert.equal(canvas.calls.at(-1)[0], "clear");
  media.unit(u({ keyframe: true }));
  media.configure(cfg({ configId: 7 }));
  media.audio(pkt(1));
  await tick();
  assert.equal(decoders.length, 1);
});

test("audio packet_seq wraps at 16 bits", async () => {
  const { seqDiffForTest } = await import("./wt-media.js");
  assert.equal(seqDiffForTest(0, 65535), 1);
  assert.equal(seqDiffForTest(65535, 0), -1);
  assert.equal(seqDiffForTest(5, 3), 2);
});

test("a keyframe that arrives during the support check is decoded once the decoder exists", async () => {
  const { media, decoders, reports } = rig();
  media.configure(cfg());
  media.unit(u({ keyframe: true }));
  await tick();
  assert.equal(decoders[0].chunks.length, 1);
  assert.deepEqual(kinds(reports), []);
});
