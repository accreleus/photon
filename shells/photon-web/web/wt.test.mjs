// node --test shells/photon-web/web/wt.test.mjs — the WebTransport path's connection rules that
// need no browser: connect, hello, the module's callbacks, session_not_ready retry, fallback.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync, writeFileSync, mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, dirname } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const dir = mkdtempSync(join(tmpdir(), "wt-test-"));
writeFileSync(join(dir, "wt.js"), readFileSync(join(here, "wt.js"), "utf8")
  .replaceAll("@WT_MEDIA@", pathToFileURL(join(here, "wt-media.js")).href));

const elements = new Map();
globalThis.document = {
  documentElement: { dataset: {} },
  hidden: false,
  getElementById: (id) => elements.get(id) ?? null,
  createElement: () => ({ style: {}, getContext: () => ({ drawImage() {}, clearRect() {} }), width: 0, height: 0 }),
  body: { insertBefore(el) { elements.set(el.id, el); }, firstChild: null },
};
globalThis.addEventListener = () => {};
globalThis.removeEventListener = () => {};
globalThis.atob = (s) => Buffer.from(s, "base64").toString("binary");

const connections = [];
class FakeWebTransport {
  constructor(url, options) {
    this.url = url;
    this.options = options;
    this.written = [];
    this.closedWith = null;
    let resolveReady, rejectReady, resolveClosed;
    this.ready = new Promise((res, rej) => { resolveReady = res; rejectReady = rej; });
    this.closed = new Promise((res) => { resolveClosed = res; });
    this.up = () => resolveReady();
    this.fail = (e) => rejectReady(e);
    this.end = (info) => resolveClosed(info);
    const never = { read: () => new Promise(() => {}) };
    this.datagrams = { readable: { getReader: () => never }, writable: { getWriter: () => ({ write: async () => {}, ready: Promise.resolve() }) } };
    connections.push(this);
  }
  async createBidirectionalStream() {
    const self = this;
    return {
      writable: { getWriter: () => ({ write: async (b) => self.written.push(b), ready: Promise.resolve() }) },
      readable: { getReader: () => ({ read: () => new Promise(() => {}) }) },
    };
  }
  close(info) { this.closedWith = info ?? {}; }
}
globalThis.WebTransport = FakeWebTransport;

const { WtSession } = await import(pathToFileURL(join(dir, "wt.js")).href);
const settle = async () => { for (let i = 0; i < 20; i += 1) await new Promise((r) => setImmediate(r)); };

function glue() {
  const calls = [];
  return {
    calls,
    photon_wt_open: (gen, token, sessionId) => { calls.push(["open", token, sessionId]); return new Uint8Array([1, 2]); },
    photon_wt_tick: () => {},
    photon_wt_bye: (gen) => calls.push(["bye", gen]),
    photon_wt_control: () => {},
    photon_wt_datagram: () => {},
    photon_wt_transport_closed: (gen, why) => calls.push(["transport_closed", why]),
    photon_wt_stats: () => "null",
    photon_wt_input: (gen, text) => calls.push(["input", text]),
    photon_wt_keyframe: () => {},
    photon_wt_decoder_reset: () => {},
  };
}

const coords = { url: "https://agent.invalid/wt", token: "tok", sessionId: "s1", certHashes: [{ algorithm: "sha-256", value: "AAEC" }] };

function session(t, g) {
  t.mock.timers.enable({ apis: ["setTimeout", "setInterval"] });
  const events = [];
  const fallBacks = [];
  const s = new WtSession({ gen: 7, wt: coords, glue: g, emit: (...e) => events.push(e), fallBack: (n) => fallBacks.push(n) });
  t.after(() => s.stop());
  return { s, events, fallBacks };
}

test("connects with the certificate hashes and sends the machine's hello", async (t) => {
  const g = glue();
  session(t, g);
  const wt = connections.at(-1);
  assert.deepEqual([...wt.options.serverCertificateHashes[0].value], [0, 1, 2]);
  wt.up();
  await settle();
  assert.deepEqual(g.calls[0], ["open", "tok", "s1"]);
  assert.deepEqual([...wt.written[0]], [1, 2]);
});

test("the module's hello_ack announces the transport in the loader's terms", async (t) => {
  const g = glue();
  const { events } = session(t, g);
  connections.at(-1).up();
  await settle();
  globalThis.photonWt.configured(7, JSON.stringify({ config_id: 0, video: { codec: "h264", description_b64: "AWQAKv/hAAA=", width: 64, height: 64, fps: 60 }, audio: { channels: 2, sample_rate: 48000, ptime_ms: 10 } }));
  const kinds = events.map((e) => e[0]);
  for (const k of ["opened", "connected", "track", "channel"]) assert.ok(kinds.includes(k), k);
});

test("session_not_ready retries the same token on a new connection", async (t) => {
  const g = glue();
  const { fallBacks } = session(t, g);
  const first = connections.at(-1);
  first.up();
  await settle();
  globalThis.photonWt.closed(7, JSON.stringify({ fallback: "internal", retry: true }));
  t.mock.timers.tick(250);
  await settle();
  assert.notEqual(connections.at(-1), first);
  assert.ok(first.closedWith, "the refused connection is closed");
  assert.equal(fallBacks.length, 0);
});

test("a refusal falls back once, reported before WebRTC is attached", async (t) => {
  const g = glue();
  const { events, fallBacks } = session(t, g);
  connections.at(-1).up();
  await settle();
  globalThis.photonWt.closed(7, JSON.stringify({ fallback: "auth_failed", retry: false, cause: "x" }));
  globalThis.photonWt.closed(7, JSON.stringify({ fallback: "auth_failed", retry: false, cause: "x" }));
  await settle();
  assert.deepEqual(events.filter((e) => e[0] === "wt-fallback").map((e) => e.slice(1, 2)), [["auth_failed"]]);
  assert.deepEqual(fallBacks, [false]);
});

test("a connection that never comes up falls back as connect_timeout", async (t) => {
  const g = glue();
  const { events } = session(t, g);
  t.mock.timers.tick(10000);
  await settle();
  t.mock.timers.tick(100);
  await settle();
  assert.ok(events.some((e) => e[0] === "wt-fallback" && e[1] === "connect_timeout"), JSON.stringify(events));
});

test("a takeover stops without falling back and reports its close code", async (t) => {
  const g = glue();
  const { events, fallBacks } = session(t, g);
  connections.at(-1).up();
  await settle();
  globalThis.photonWt.closed(7, JSON.stringify({ fallback: null, retry: false, code: 4410 }));
  assert.deepEqual(fallBacks, []);
  assert.ok(events.some((e) => e[0] === "close" && e[1] === 4410));
});

test("sample emits decoded, presented and presentedRatio alongside frames and intervalMs", async (t) => {
  let wtStats = { bytes: 0, nacks: 0, datagrams: 0, rttMs: 12 };
  const g = {
    ...glue(),
    photon_wt_stats: () => JSON.stringify(wtStats),
  };
  const { s, events } = session(t, g);
  connections.at(-1).up();
  await settle();
  globalThis.photonWt.configured(
    7,
    JSON.stringify({
      config_id: 0,
      video: { codec: "h264", description_b64: "AWQAKv/hAAA=", width: 64, height: 64, fps: 60 },
      audio: null,
    }),
  );

  let counters = { framesDecoded: 0, presented: 0, decodeMsTotal: 0 };
  s.media.counters = () => counters;

  let nowMs = 1_000;
  const origNow = performance.now.bind(performance);
  performance.now = () => nowMs;
  t.after(() => { performance.now = origNow; });

  // Baseline sample.
  s.sample();
  events.length = 0;

  // 2 s later: 100 decoded, 50 presented -> presentedRatio 0.5.
  nowMs = 3_000;
  counters = { framesDecoded: 100, presented: 50, decodeMsTotal: 400 };
  wtStats = { bytes: 250_000, nacks: 2, datagrams: 200, rttMs: 12 };
  s.sample();

  const statsEvents = events.filter((e) => e[0] === "stats");
  assert.equal(statsEvents.length, 1);
  const stats = statsEvents[0][1];
  assert.equal(stats.seconds, 2);
  assert.equal(stats.frames, 100);
  assert.equal(stats.decoded, 100);
  assert.equal(stats.presented, 50);
  assert.equal(stats.presentedRatio, 0.5);
  assert.equal(stats.intervalMs, 40);
  assert.equal(stats.decodeMs, 4);
  assert.equal(stats.lost, 2);

  // Zero decoded frames -> presentedRatio is null, not NaN/Infinity.
  events.length = 0;
  nowMs = 4_000;
  s.sample();
  const quietEvents = events.filter((e) => e[0] === "stats");
  assert.equal(quietEvents.length, 1);
  assert.equal(quietEvents[0][1].decoded, 0);
  assert.equal(quietEvents[0][1].presented, 0);
  assert.equal(quietEvents[0][1].presentedRatio, null);
});
