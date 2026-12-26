// node --test shells/photon-web/web/media.test.mjs — the media engine's signaling rules that need
// no browser: one `restart_ice` per peer connection at a time (accreleus/quasar#1774).
import { after, test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync, writeFileSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, dirname } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const dir = mkdtempSync(join(tmpdir(), "media-test-"));
const mediaPath = join(dir, "media.js");
writeFileSync(
  mediaPath,
  readFileSync(join(here, "media.js"), "utf8")
    .replaceAll("@PLAYOUT@", pathToFileURL(join(here, "playout.js")).href)
    .replaceAll("@PRESENT_DEDUP@", pathToFileURL(join(here, "present-dedup.js")).href),
);
const mediaUrl = pathToFileURL(mediaPath).href;
after(() => rmSync(dir, { recursive: true, force: true }));

const sockets = [];
const peers = [];
const events = [];
class FakeSocket {
  static OPEN = 1;
  constructor(url) {
    this.url = url;
    this.readyState = 0;
    this.sent = [];
    sockets.push(this);
  }
  send(text) { this.sent.push(JSON.parse(text)); }
  close() { this.readyState = 3; }
  open() { this.readyState = 1; this.onopen?.(); }
  receive(message) { this.onmessage?.({ data: JSON.stringify(message) }); }
  restarts(pc) { return this.sent.filter((m) => m.type === "restart_ice" && m.pc === pc).length; }
}
const tick = () => new Promise((resolve) => setImmediate(resolve));
class FakePeer {
  constructor(config = {}) {
    this.config = config;
    this.configurations = [config];
    this.closed = false;
    this.iceConnectionState = "new";
    this.connectionState = "new";
    peers.push(this);
  }
  setConfiguration(config) {
    this.config = config;
    this.configurations.push(config);
  }
  async setRemoteDescription(offer) { await tick(); this.remote = offer.sdp; }
  async createAnswer() { await tick(); return { type: "answer", sdp: `answer to ${this.remote}` }; }
  async setLocalDescription() { await tick(); }
  async getStats() {
    await tick();
    return new Map((this.stats ?? []).map((report, index) => [String(index), report]));
  }
  setIceState(state) {
    this.iceConnectionState = state;
    this.oniceconnectionstatechange?.();
  }
  emitVideoTrack(receiver = {}) {
    this.ontrack?.({
      track: { kind: "video" },
      streams: [{ id: "stream" }],
      receiver,
    });
  }
  close() { this.closed = true; }
}
let frameCallbacks = [];
let nextFrameCallbackId = 1;
const fakeVideo = {
  style: {},
  srcObject: null,
  muted: false,
  play() { return Promise.resolve(); },
  requestVideoFrameCallback(cb) {
    const id = nextFrameCallbackId++;
    frameCallbacks.push({ id, cb });
    return id;
  },
  cancelVideoFrameCallback(id) {
    frameCallbacks = frameCallbacks.filter((entry) => entry.id !== id);
  },
};
const fireVideoFrame = (now, metadata) => {
  const current = frameCallbacks;
  frameCallbacks = [];
  for (const entry of current) entry.cb(now, metadata);
};
globalThis.WebSocket = FakeSocket;
globalThis.RTCPeerConnection = FakePeer;
globalThis.location = { search: "", host: "test" };
const docListeners = new Map();
globalThis.document = {
  visibilityState: "visible",
  getElementById: (id) => (id === "play-video" ? fakeVideo : null),
  createElement: () => ({ style: {}, srcObject: null, play: () => Promise.resolve() }),
  body: { appendChild() {} },
  addEventListener(type, fn) {
    if (!docListeners.has(type)) docListeners.set(type, new Set());
    docListeners.get(type).add(fn);
  },
  removeEventListener(type, fn) {
    docListeners.get(type)?.delete(fn);
  },
  dispatchEvent(type) {
    for (const fn of [...(docListeners.get(type) ?? [])]) fn();
  },
};

const engine = await import(mediaUrl);
engine.install({
  photon_media_event(json) {
    events.push(JSON.parse(json));
  },
});
const media = globalThis.photonMedia;
const eventsFor = (g) => events.filter((e) => e[0] === g).map((e) => e.slice(1));
const clearEvents = () => { events.length = 0; };
const settle = async () => { for (let i = 0; i < 20; i += 1) await tick(); };
let gen = 100;
/** A session on an open socket; stopped when the test ends. */
function session(t, offers, iceServers) {
  t.mock.timers.enable({ apis: ["setTimeout", "setInterval"] });
  clearEvents();
  const g = (gen += 1);
  media.attach(JSON.stringify({ gen: g, url: "wss://host/s", offers, iceServers }));
  t.after(() => media.stop(g));
  const ws = sockets.at(-1);
  ws.open();
  return { g, ws };
}

test("a burst of restart requests sends one per peer connection", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout", "setInterval"] });
  media.attach(JSON.stringify({ gen: 1, url: "wss://host/s", offers: { video: true, audio: true } }));
  const ws = sockets.at(-1);
  ws.open();
  media.restartIce(1, "video");
  media.restartIce(1, "video");
  media.restartIce(1, "audio");
  assert.equal(ws.restarts("video"), 1);
  assert.equal(ws.restarts("audio"), 1);
  media.stop(1);
});

test("an answered offer lets the next request through", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout", "setInterval"] });
  media.attach(JSON.stringify({ gen: 2, url: "wss://host/s" }));
  const ws = sockets.at(-1);
  ws.open();
  media.restartIce(2, "video");
  ws.receive({ type: "offer", pc: "video", sdp: "v=0 offer" });
  await settle();
  assert.ok(ws.sent.some((m) => m.type === "answer" && m.pc === "video"));
  media.restartIce(2, "video");
  assert.equal(ws.restarts("video"), 2);
  media.stop(2);
});

test("a request with no offer in time is sent again once, if one is still wanted", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout", "setInterval"] });
  media.attach(JSON.stringify({ gen: 3, url: "wss://host/s" }));
  const ws = sockets.at(-1);
  ws.open();
  media.restartIce(3, "audio");
  t.mock.timers.tick(8000);
  assert.equal(ws.restarts("audio"), 1, "no request was waiting: nothing more is sent");
  media.restartIce(3, "audio");
  media.restartIce(3, "audio");
  media.restartIce(3, "audio");
  assert.equal(ws.restarts("audio"), 2);
  t.mock.timers.tick(8000);
  assert.equal(ws.restarts("audio"), 3, "the waiting requests go as one");
  media.stop(3);
});

test("only the newest of crossing offers is answered", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout", "setInterval"] });
  media.attach(JSON.stringify({ gen: 4, url: "wss://host/s" }));
  const ws = sockets.at(-1);
  ws.open();
  ws.receive({ type: "offer", pc: "video", sdp: "v=0 first" });
  ws.receive({ type: "offer", pc: "video", sdp: "v=0 second" });
  await settle();
  const answers = ws.sent.filter((m) => m.type === "answer");
  assert.deepEqual(answers.map((m) => m.sdp), ["answer to v=0 second"]);
  media.stop(4);
});

test("a replacement socket asks afresh, and a late answer from the old one does not end its wait", async (t) => {
  const { g, ws } = session(t);
  media.restartIce(g, "video");
  ws.receive({ type: "offer", pc: "video", sdp: "v=0 old" });
  media.reattach(JSON.stringify({ gen: g, url: "wss://host/s2", offers: { video: true } }));
  const next = sockets.at(-1);
  next.open();
  assert.equal(next.restarts("video"), 1);
  await settle();
  media.restartIce(g, "video");
  assert.equal(next.restarts("video"), 1, "the new socket's request still waits");
  next.receive({ type: "offer", pc: "video", sdp: "v=0 new" });
  await settle();
  media.restartIce(g, "video");
  assert.equal(next.restarts("video"), 2);
});

test("a request while the socket is not open goes when it opens", (t) => {
  const { g, ws } = session(t);
  media.reattach(JSON.stringify({ gen: g, url: "wss://host/s2", offers: {} }));
  const next = sockets.at(-1);
  media.restartIce(g, "audio");
  assert.equal(next.restarts("audio"), 0);
  next.open();
  assert.equal(next.restarts("audio"), 1);
  assert.equal(ws.restarts("audio"), 0);
});

test("an offer from before the request does not end its wait; a host error does", async (t) => {
  const { g, ws } = session(t);
  ws.receive({ type: "offer", pc: "video", sdp: "v=0 unasked" });
  media.restartIce(g, "video");
  await settle();
  media.restartIce(g, "video");
  assert.equal(ws.restarts("video"), 1);
  ws.receive({ type: "error", pc: "video", code: "x", message: "refused" });
  media.restartIce(g, "video");
  assert.equal(ws.restarts("video"), 2);
});

test("a stopped session sends nothing and leaves no timer", (t) => {
  const { g, ws } = session(t);
  media.restartIce(g, "video");
  media.stop(g);
  media.restartIce(g, "video");
  t.mock.timers.tick(8000);
  assert.equal(ws.restarts("video"), 1);
});

test("reattach with video offer emits opened (not reattached) and re-emits first frame", async (t) => {
  const { g, ws } = session(t);
  ws.receive({ type: "offer", pc: "video", sdp: "v=0 initial" });
  await settle();
  const peer = peers.at(-1);
  peer.emitVideoTrack();
  fireVideoFrame();
  assert.ok(eventsFor(g).some((e) => e[0] === "frame"), "initial first frame emitted");

  clearEvents();
  const freshIce = [{ urls: ["turn:fresh.example:3478"], username: "u2", credential: "p2" }];
  media.reattach(JSON.stringify({
    gen: g,
    url: "wss://host/s2",
    offers: { video: true, audio: true },
    iceServers: freshIce,
    rebuild: false,
  }));
  const next = sockets.at(-1);
  next.open();
  const afterOpen = eventsFor(g);
  assert.ok(afterOpen.some((e) => e[0] === "opened"), "re-offered reattach emits opened");
  assert.ok(!afterOpen.some((e) => e[0] === "reattached"), "re-offered video must not emit reattached");
  assert.equal(next.restarts("video"), 1);
  assert.deepEqual(peer.config.iceServers, freshIce, "fresh iceServers applied to live peer");

  fireVideoFrame();
  assert.ok(eventsFor(g).some((e) => e[0] === "frame"), "first-frame latch reset on re-offer");
});

test("in-place reattach keeping video emits opened and reattached without closing peers", async (t) => {
  const { g, ws } = session(t);
  ws.receive({ type: "offer", pc: "video", sdp: "v=0 initial" });
  await settle();
  const peer = peers.at(-1);
  peer.emitVideoTrack();
  fireVideoFrame();

  clearEvents();
  media.reattach(JSON.stringify({
    gen: g,
    url: "wss://host/s2",
    offers: { video: false, audio: false },
    rebuild: false,
  }));
  const next = sockets.at(-1);
  next.open();
  const kinds = eventsFor(g).map((e) => e[0]);
  assert.deepEqual(kinds, ["opened", "reattached"]);
  assert.equal(peer.closed, false);
  assert.equal(next.restarts("video"), 0);
});

test("rebuild reattach closes old peers, builds new ones with fresh iceServers, and re-emits frame", async (t) => {
  const initialIce = [{ urls: ["stun:old.example:3478"] }];
  const { g, ws } = session(t, null, initialIce);
  ws.receive({ type: "offer", pc: "video", sdp: "v=0 initial" });
  await settle();
  const oldPeer = peers.at(-1);
  assert.deepEqual(oldPeer.config.iceServers, initialIce);
  oldPeer.emitVideoTrack();
  fireVideoFrame();

  clearEvents();
  const freshIce = [{ urls: ["turn:new.example:3478"], username: "u", credential: "c" }];
  media.reattach(JSON.stringify({
    gen: g,
    url: "wss://host/s-rebuild",
    offers: { video: true, audio: true },
    iceServers: freshIce,
    rebuild: true,
  }));
  assert.equal(oldPeer.closed, true, "rebuild closes old peer connection");
  // Late state change on the closed old peer must be ignored.
  oldPeer.setIceState("failed");
  assert.equal(eventsFor(g).length, 0);

  const next = sockets.at(-1);
  next.open();
  const openKinds = eventsFor(g).map((e) => e[0]);
  assert.ok(openKinds.includes("opened"));
  assert.ok(!openKinds.includes("reattached"));
  assert.equal(next.restarts("video"), 1);
  assert.equal(next.restarts("audio"), 1);

  next.receive({ type: "offer", pc: "video", sdp: "v=0 rebuilt" });
  await settle();
  const newPeer = peers.at(-1);
  assert.notEqual(newPeer, oldPeer, "rebuild creates a fresh peer connection");
  assert.deepEqual(newPeer.config.iceServers, freshIce, "rebuilt peer uses fresh iceServers");
  newPeer.emitVideoTrack();
  fireVideoFrame();
  assert.ok(eventsFor(g).some((e) => e[0] === "frame"), "rebuilt peer re-emits first frame");
});

test("ICE disconnected then failed reports interrupted then ice-failed (not swallowed)", async (t) => {
  const { g, ws } = session(t);
  ws.receive({ type: "offer", pc: "video", sdp: "v=0 initial" });
  await settle();
  const peer = peers.at(-1);
  peer.setIceState("connected");
  clearEvents();

  peer.setIceState("disconnected");
  peer.setIceState("disconnected");
  peer.setIceState("failed");
  peer.setIceState("failed");
  assert.deepEqual(eventsFor(g), [
    ["interrupted", "video"],
    ["ice-failed", "video"],
  ]);

  clearEvents();
  peer.setIceState("connected");
  assert.deepEqual(eventsFor(g), [["recovered", "video"]]);
});

test("devsignal query parameter is ignored and never rewrites the signaling URL", (t) => {
  const prevSearch = globalThis.location.search;
  globalThis.location.search = "?devsignal";
  t.after(() => { globalThis.location.search = prevSearch; });
  const { ws } = session(t);
  assert.equal(ws.url, "wss://host/s");
});

test("audio DTLS failure emits non-fatal audio-failed while video DTLS failure goes to the ICE ladder", async (t) => {
  const { g, ws } = session(t);
  ws.receive({ type: "offer", pc: "video", sdp: "v=0 video" });
  ws.receive({ type: "offer", pc: "audio", sdp: "v=0 audio" });
  await settle();
  const audioPeer = peers.at(-1);
  const videoPeer = peers.at(-2);
  clearEvents();

  audioPeer.connectionState = "failed";
  audioPeer.iceConnectionState = "connected";
  audioPeer.onconnectionstatechange?.();
  assert.ok(eventsFor(g).some((e) => e[0] === "audio-failed"), "audio DTLS failure is audio-failed");
  assert.ok(!eventsFor(g).some((e) => e[0] === "failed"), "audio DTLS failure must not emit fatal failed");

  clearEvents();
  videoPeer.connectionState = "failed";
  videoPeer.iceConnectionState = "connected";
  videoPeer.onconnectionstatechange?.();
  // A failed video peer goes to core's recovery, never to a fatal failure that ends the session.
  assert.deepEqual(eventsFor(g), [["conn-failed", "video"]]);
});

test("a connection that fails while ICE is only disconnected goes to core's recovery, not a fatal failure", async (t) => {
  // Chrome can move connectionState to `failed` (ICE consent lost) while iceConnectionState still
  // says `disconnected`; the page must take the ICE ladder (ice-failed), never end the session.
  const { g, ws } = session(t);
  ws.receive({ type: "offer", pc: "video", sdp: "v=0 initial" });
  await settle();
  const peer = peers.at(-1);
  peer.setIceState("connected");
  peer.setIceState("disconnected");
  clearEvents();

  peer.connectionState = "failed";
  peer.iceConnectionState = "disconnected";
  peer.onconnectionstatechange?.();
  // Amendment 110: an early `failed` keeps restart_ice; core's silence watch decides the rebuild.
  assert.deepEqual(eventsFor(g), [["conn-failed", "video"]]);

  // ICE then reporting `failed` itself is the browser's own word on it: rebuild at once.
  clearEvents();
  peer.setIceState("failed");
  assert.deepEqual(eventsFor(g), [["ice-failed", "video"]]);
});

test("a failed video peer is re-armed once it connects again, so a second outage is told too", async (t) => {
  const { g, ws } = session(t);
  ws.receive({ type: "offer", pc: "video", sdp: "v=0 initial" });
  await settle();
  const peer = peers.at(-1);
  peer.setIceState("connected");
  clearEvents();

  peer.connectionState = "failed";
  peer.iceConnectionState = "disconnected";
  peer.onconnectionstatechange?.();
  peer.connectionState = "connected";
  peer.onconnectionstatechange?.();
  peer.connectionState = "failed";
  peer.onconnectionstatechange?.();
  assert.deepEqual(eventsFor(g), [["conn-failed", "video"], ["conn-failed", "video"]]);
});

test("a video offer that cannot be negotiated mid-session goes to the ladder; at launch it fails", async (t) => {
  const { g, ws } = session(t);
  ws.receive({ type: "offer", pc: "video", sdp: "v=0 initial" });
  await settle();
  const peer = peers.at(-1);
  peer.setIceState("connected");
  clearEvents();

  peer.setRemoteDescription = async () => { throw new Error("InvalidStateError"); };
  ws.receive({ type: "offer", pc: "video", sdp: "v=0 restart" });
  await settle();
  assert.deepEqual(eventsFor(g).filter((e) => e[0] === "ice-failed" || e[0] === "failed"), [["ice-failed", "video"]]);
});

test("a video offer that cannot be negotiated before the stream ever connected is a launch failure", async (t) => {
  const { g, ws } = session(t);
  const Orig = globalThis.RTCPeerConnection;
  globalThis.RTCPeerConnection = class extends Orig {
    async setRemoteDescription() { throw new Error("bad sdp"); }
  };
  t.after(() => { globalThis.RTCPeerConnection = Orig; });
  ws.receive({ type: "offer", pc: "video", sdp: "v=0 broken" });
  await settle();
  assert.ok(eventsFor(g).some((e) => e[0] === "failed" && e[1] === "pipeline"));
  assert.ok(!eventsFor(g).some((e) => e[0] === "ice-failed"));
});

test("each stats sample reports the video peer's media count: RTP, sender reports and input replies", async (t) => {
  const { g, ws } = session(t);
  ws.receive({ type: "offer", pc: "video", sdp: "v=0 initial" });
  await settle();
  const peer = peers.at(-1);
  peer.stats = [
    { type: "inbound-rtp", kind: "video", packetsReceived: 1200, framesDecoded: 600, timestamp: 1 },
    { type: "remote-outbound-rtp", kind: "video", reportsSent: 7 },
  ];
  clearEvents();
  t.mock.timers.tick(500);
  await settle();
  // No picture yet: a launch waiting for its first frame is not watched for stalls.
  assert.deepEqual(eventsFor(g).filter((e) => e[0] === "media").at(-1), ["media", 1207, false]);

  peer.emitVideoTrack();
  fireVideoFrame();
  clearEvents();
  t.mock.timers.tick(500);
  await settle();
  const media = eventsFor(g).filter((e) => e[0] === "media");
  assert.deepEqual(media.at(-1), ["media", 1207, true]);

  // The same count when nothing arrives: core's watch sees no advance.
  clearEvents();
  t.mock.timers.tick(500);
  await settle();
  assert.deepEqual(eventsFor(g).filter((e) => e[0] === "media").at(-1), ["media", 1207, true]);

  // A hidden page is not watched for stalls.
  const prev = globalThis.document.visibilityState;
  globalThis.document.visibilityState = "hidden";
  t.after(() => { globalThis.document.visibilityState = prev; });
  clearEvents();
  t.mock.timers.tick(500);
  await settle();
  assert.deepEqual(eventsFor(g).filter((e) => e[0] === "media").at(-1), ["media", 1207, false]);
});

test("connected pads are reported, standard or not, with button values and axes", async () => {
  const { gamepadReport } = engine;
  const pad = (over) => ({
    index: 0, id: "Xbox Wireless Controller", connected: true, mapping: "standard",
    buttons: Array.from({ length: 17 }, (_, i) => ({ value: i === 0 ? 1 : 0, pressed: i === 0 })),
    axes: [0.25, -1, 0, 0.75],
    ...over,
  });
  const warn = console.warn;
  console.warn = () => {};
  let report;
  try {
    report = gamepadReport([pad({}), null, pad({ index: 1, id: "Odd Pad", mapping: "" }), pad({ index: 2, connected: false })]);
  } finally {
    console.warn = warn;
  }
  // #97: a pad with no standard layout is forwarded as it is, read in standard order by core.
  assert.equal(report.length, 2);
  assert.equal(report[1].index, 1);
  assert.equal(report[1].id, "Odd Pad");
  assert.equal(report[1].buttons.length, 17);
  assert.equal(report[0].index, 0);
  assert.equal(report[0].buttons[0], 1);
  assert.equal(report[0].buttons.length, 17);
  assert.deepEqual(report[0].axes, [0.25, -1, 0, 0.75]);
  // A button reported pressed with no value counts as 1.
  assert.equal(gamepadReport([pad({ buttons: [{ pressed: true }] })])[0].buttons[0], 1);
  assert.deepEqual(gamepadReport(undefined), []);
  // A pad left alone in the browser's second slot keeps its slot here; core numbers it 0 (#207).
  assert.deepEqual(gamepadReport([null, pad({ index: 1 }), null, null]).map((p) => p.index), [1]);
});

test("a pad with no standard layout is named once per pad id, not on every poll", async () => {
  const { gamepadReport } = engine;
  const warned = [];
  const warn = console.warn;
  console.warn = (...args) => warned.push(args.join(" "));
  try {
    const odd = { index: 0, id: "Generic USB Joystick", connected: true, mapping: "", buttons: [], axes: [] };
    assert.equal(gamepadReport([odd]).length, 1);
    gamepadReport([odd]);
    gamepadReport([{ ...odd, id: "Other Joystick" }]);
    gamepadReport([{ ...odd, mapping: "standard", id: "Standard Pad" }]);
  } finally {
    console.warn = warn;
  }
  assert.equal(warned.filter((line) => line.includes("Generic USB Joystick")).length, 1);
  assert.equal(warned.filter((line) => line.includes("Other Joystick")).length, 1);
  assert.equal(warned.filter((line) => line.includes("may be wrong")).length, 2);
});

test("full screen is asked of the page's root, and left when the page is already in it", async () => {
  const { toggleFullscreen } = engine;
  const asked = [];
  const root = { requestFullscreen: (options) => { asked.push(options); return Promise.resolve(); } };
  let exited = 0;
  const doc = { documentElement: root, fullscreenElement: null, exitFullscreen: () => { exited += 1; return Promise.resolve(); } };
  assert.equal(toggleFullscreen(doc), "enter");
  assert.deepEqual(asked, [{ navigationUI: "hide" }]);
  doc.fullscreenElement = root;
  assert.equal(toggleFullscreen(doc), "exit");
  assert.equal(exited, 1);
  // A refusal (no user activation) is caught and logged, never an unhandled rejection.
  const warned = [];
  const warn = console.warn;
  console.warn = (...args) => warned.push(args.join(" "));
  try {
    const refusing = { documentElement: { requestFullscreen: () => Promise.reject(new TypeError("Permissions check failed")) }, fullscreenElement: null };
    assert.equal(toggleFullscreen(refusing), "enter");
    await new Promise((resolve) => setImmediate(resolve));
    assert.ok(warned.some((line) => line.includes("Permissions check failed")), warned.join("|"));
  } finally {
    console.warn = warn;
  }
  assert.equal(toggleFullscreen(undefined), "none");
});

// #96: the Keyboard Lock on Escape, held while input is captured and the page is in full screen.
function fakeKeyboard({ refuse = false, pending = false } = {}) {
  const kb = { locks: 0, unlocks: 0, keys: [], settle: null };
  kb.lock = (keys) => {
    kb.locks += 1;
    kb.keys.push(keys);
    if (refuse) return Promise.reject(new Error("not allowed"));
    if (!pending) return Promise.resolve();
    return new Promise((resolve, reject) => { kb.settle = { resolve, reject }; });
  };
  kb.unlock = () => { kb.unlocks += 1; };
  return kb;
}

test("the keyboard lock follows captured and full screen together", async () => {
  const { keyboardLocker } = engine;
  const kb = fakeKeyboard();
  const lock = keyboardLocker(() => kb);
  const captured = (c, f) => lock.sync(c && f);
  assert.equal(captured(false, false), "free");
  assert.equal(captured(true, false), "free");
  assert.equal(captured(false, true), "free");
  assert.equal(kb.locks, 0);
  assert.equal(captured(true, true), "locking");
  assert.deepEqual(kb.keys, [["Escape"]]);
  await tick();
  assert.equal(captured(true, true), "held");
  assert.equal(kb.locks, 1, "a repeated sync asks nothing again");
  assert.equal(captured(true, false), "released", "leaving full screen releases it");
  assert.equal(kb.unlocks, 1);
  assert.equal(captured(true, true), "locking");
  assert.equal(captured(false, true), "released", "losing the pointer releases it");
  assert.equal(kb.locks, 2);
  assert.equal(kb.unlocks, 2);
});

test("a lock that settles after the wish moved on is released again", async () => {
  const { keyboardLocker } = engine;
  const kb = fakeKeyboard({ pending: true });
  const lock = keyboardLocker(() => kb);
  lock.sync(true);
  lock.sync(false);
  assert.equal(kb.unlocks, 1);
  kb.settle.resolve();
  await tick();
  assert.equal(kb.unlocks, 2, "the late lock is undone");
  // An unlock that aborts the pending lock is ours, not a refusal.
  const warned = [];
  const kb2 = fakeKeyboard({ pending: true });
  const lock2 = keyboardLocker(() => kb2, (...args) => warned.push(args.join(" ")));
  lock2.sync(true);
  lock2.sync(false);
  kb2.settle.reject(new Error("AbortError"));
  await tick();
  assert.deepEqual(warned, []);
  // Wanted again before the old one settles: the new lock stands.
  const kb3 = fakeKeyboard({ pending: true });
  const lock3 = keyboardLocker(() => kb3);
  lock3.sync(true);
  const first = kb3.settle;
  lock3.sync(false);
  lock3.sync(true);
  first.resolve();
  await tick();
  assert.equal(kb3.unlocks, 1, "only the explicit release");
});

test("a refused keyboard lock is warned about once; no API is no error", async () => {
  const { keyboardLocker } = engine;
  const warned = [];
  const kb = fakeKeyboard({ refuse: true });
  const lock = keyboardLocker(() => kb, (...args) => warned.push(args.join(" ")));
  lock.sync(true);
  await tick();
  lock.sync(false);
  lock.sync(true);
  await tick();
  assert.equal(kb.locks, 2, "a later full screen asks again");
  assert.equal(warned.length, 1);
  assert.match(warned[0], /keyboard lock/);
  const throwing = { lock: () => { throw new Error("boom"); }, unlock: () => {} };
  assert.equal(keyboardLocker(() => throwing, () => {}).sync(true), "unsupported");
  for (const missing of [undefined, null, {}, { lock() {} }]) {
    assert.equal(keyboardLocker(() => missing).sync(true), "unsupported");
  }
});

test("a replaced lock request rejected after its successor started is not a refusal", async () => {
  const { keyboardLocker } = engine;
  const warned = [];
  const settles = [];
  const kb = { unlocks: 0, unlock() { this.unlocks += 1; },
    lock() { return new Promise((resolve, reject) => settles.push({ resolve, reject })); } };
  const lock = keyboardLocker(() => kb, (...args) => warned.push(args.join(" ")));
  lock.sync(true);   // request A
  lock.sync(false);  // capture released
  lock.sync(true);   // request B
  settles[0].reject(new Error("AbortError"));
  await tick();
  settles[1].resolve();
  await tick();
  assert.deepEqual(warned, [], "A's rejection is no refusal");
  assert.equal(kb.unlocks, 1, "only the explicit release; B's lock stands");
  assert.equal(lock.sync(true), "held");
});

test("the installed page handlers hold the lock in full screen with capture, either order, and release on either", async (t) => {
  t.mock.timers.enable({ apis: ["setInterval"] });
  const winListeners = {};
  const docListeners = {};
  const calls = [];
  const kb = { lock: (keys) => { calls.push(["lock", keys]); return Promise.resolve(); },
    unlock: () => { calls.push(["unlock"]); } };
  const saved = {
    addEventListener: globalThis.addEventListener,
    navigator: Object.getOwnPropertyDescriptor(globalThis, "navigator"),
    docAdd: globalThis.document.addEventListener,
    querySelector: globalThis.document.querySelector,
  };
  globalThis.addEventListener = (type, fn) => { winListeners[type] = fn; };
  Object.defineProperty(globalThis, "navigator", { value: { keyboard: kb }, configurable: true, writable: true });
  globalThis.document.addEventListener = (type, fn) => { docListeners[type] = fn; };
  globalThis.document.querySelector = () => null;
  t.after(() => {
    globalThis.addEventListener = saved.addEventListener;
    if (saved.navigator) Object.defineProperty(globalThis, "navigator", saved.navigator);
    globalThis.document.addEventListener = saved.docAdd;
    globalThis.document.querySelector = saved.querySelector;
    delete globalThis.document.fullscreenElement;
    delete globalThis.document.pointerLockElement;
    media.unlockPointer();
  });
  engine.start({ photon_input: () => true, photon_media_pump() {} });
  const enterFullscreen = () => { globalThis.document.fullscreenElement = {}; docListeners.fullscreenchange(); };
  const leaveFullscreen = () => { globalThis.document.fullscreenElement = null; docListeners.fullscreenchange(); };
  const locks = () => calls.filter((c) => c[0] === "lock").length;
  const unlocks = () => calls.filter((c) => c[0] === "unlock").length;

  // Capture first, then full screen.
  media.lockPointer();
  assert.equal(locks(), 0, "no lock outside full screen");
  enterFullscreen();
  assert.deepEqual(calls.at(-1), ["lock", ["Escape"]]);
  await tick();
  leaveFullscreen();
  assert.equal(unlocks(), 1, "leaving full screen releases it");

  // Full screen first, then capture; then the pointer lock is lost (Escape or the browser).
  media.unlockPointer();
  assert.equal(unlocks(), 1, "nothing held, nothing released");
  enterFullscreen();
  assert.equal(locks(), 1, "full screen alone does not lock");
  media.lockPointer();
  assert.equal(locks(), 2);
  await tick();
  globalThis.document.pointerLockElement = null;
  docListeners.pointerlockchange();
  assert.equal(unlocks(), 2, "losing capture releases it");

  // Capture asked off by core while in full screen.
  media.lockPointer();
  assert.equal(locks(), 3);
  await tick();
  media.unlockPointer();
  assert.equal(unlocks(), 3);
});

test("losing a wanted pointer lock releases held keys then reports unlocked; when not locked it is a no-op", (t) => {
  t.mock.timers.enable({ apis: ["setInterval"] });
  const winListeners = {};
  const docListeners = {};
  const inputs = [];
  const saved = {
    addEventListener: globalThis.addEventListener,
    docAdd: globalThis.document.addEventListener,
    querySelector: globalThis.document.querySelector,
  };
  globalThis.addEventListener = (type, fn) => { winListeners[type] = fn; };
  globalThis.document.addEventListener = (type, fn) => { docListeners[type] = fn; };
  globalThis.document.querySelector = () => null;
  t.after(() => {
    globalThis.addEventListener = saved.addEventListener;
    globalThis.document.addEventListener = saved.docAdd;
    globalThis.document.querySelector = saved.querySelector;
    delete globalThis.document.pointerLockElement;
    media.unlockPointer();
  });
  engine.start({
    photon_input: (kind, a, b, c) => {
      inputs.push([kind, a, b, c]);
      return true;
    },
    photon_media_pump() {},
  });

  // Not locked: pointerlockchange sends nothing.
  globalThis.document.pointerLockElement = null;
  docListeners.pointerlockchange();
  assert.deepEqual(inputs, []);

  // Locked with a key held: losing the lock releases the held key then reports unlocked.
  media.lockPointer();
  winListeners.keydown({
    type: "keydown",
    code: "KeyW",
    repeat: false,
    preventDefault() {},
    stopImmediatePropagation() {},
  });
  inputs.length = 0;
  globalThis.document.pointerLockElement = null;
  docListeners.pointerlockchange();
  assert.deepEqual(inputs, [
    ["key", 17, 0, 0],
    ["unlocked", 0, 0, 0],
  ]);

  // A second pointerlockchange once already unlocked is a no-op.
  inputs.length = 0;
  docListeners.pointerlockchange();
  assert.deepEqual(inputs, []);
});

// #197: `document.exitFullscreen()` stands in for the browser's own exits (the window's button, a
// full-screen shortcut): the page only hears `fullscreenchange`, with the pointer lock still held.
test("an external full-screen exit while captured releases capture through the policy", async (t) => {
  t.mock.timers.enable({ apis: ["setInterval"] });
  const winListeners = {};
  const docListeners = {};
  const inputs = [];
  let pointerExits = 0;
  const doc = globalThis.document;
  const canvas = { requestPointerLock() { doc.pointerLockElement = canvas; docListeners.pointerlockchange(); return Promise.resolve(); } };
  const saved = {
    addEventListener: globalThis.addEventListener,
    docAdd: doc.addEventListener,
    querySelector: doc.querySelector,
    documentElement: Object.getOwnPropertyDescriptor(doc, "documentElement"),
  };
  globalThis.addEventListener = (type, fn) => { winListeners[type] = fn; };
  doc.addEventListener = (type, fn) => { docListeners[type] = fn; };
  doc.querySelector = () => canvas;
  doc.exitPointerLock = () => { pointerExits += 1; doc.pointerLockElement = null; docListeners.pointerlockchange(); };
  doc.exitFullscreen = () => { doc.fullscreenElement = null; docListeners.fullscreenchange(); return Promise.resolve(); };
  doc.documentElement = { requestFullscreen: () => { doc.fullscreenElement = {}; docListeners.fullscreenchange(); return Promise.resolve(); } };
  t.after(() => {
    media.unlockPointer();
    globalThis.addEventListener = saved.addEventListener;
    doc.addEventListener = saved.docAdd;
    doc.querySelector = saved.querySelector;
    if (saved.documentElement) Object.defineProperty(doc, "documentElement", saved.documentElement);
    else delete doc.documentElement;
    for (const key of ["fullscreenElement", "pointerLockElement", "exitPointerLock", "exitFullscreen"]) delete doc[key];
  });
  engine.start({
    // As src/input.rs: `unlocked` goes to core's policy, whose release unlocks the pointer
    // (`PointerLock::unlock`; `game_input.rs` tests that half).
    photon_input: (kind, a, b, c) => {
      inputs.push([kind, a, b, c]);
      if (kind === "unlocked") media.unlockPointer();
      return true;
    },
    photon_media_pump() {},
  });
  const press = (code) => winListeners.keydown({ type: "keydown", code, repeat: false, preventDefault() {}, stopImmediatePropagation() {} });

  // Not captured: leaving full screen reports nothing.
  media.toggleFullscreen();
  doc.exitFullscreen();
  assert.deepEqual(inputs, []);

  // Captured with a key held: held keys go up, core hears it once, and its release ends the lock.
  media.toggleFullscreen();
  media.lockPointer();
  press("KeyW");
  inputs.length = 0;
  doc.exitFullscreen();
  assert.deepEqual(inputs, [["key", 17, 0, 0], ["unlocked", 0, 0, 0]]);
  assert.equal(pointerExits, 1, "the policy's release, once");
  assert.equal(media.pointerLocked(), false);

  // Entering full screen while captured, and an exit the page asked for, keep the capture.
  media.lockPointer();
  inputs.length = 0;
  assert.equal(media.toggleFullscreen(), "enter");
  assert.equal(media.toggleFullscreen(), "exit");
  assert.deepEqual(inputs, []);
  assert.equal(media.pointerLocked(), true);

  // An asked exit the browser refused does not excuse the next external one.
  assert.equal(media.toggleFullscreen(), "enter");
  const exitFullscreen = doc.exitFullscreen;
  const warn = console.warn;
  console.warn = () => {};
  try {
    doc.exitFullscreen = () => Promise.reject(new TypeError("refused"));
    assert.equal(media.toggleFullscreen(), "exit");
    await tick();
  } finally {
    console.warn = warn;
    doc.exitFullscreen = exitFullscreen;
  }
  doc.exitFullscreen();
  assert.deepEqual(inputs, [["unlocked", 0, 0, 0]]);
  assert.equal(pointerExits, 2);
});

// #187: a notice over the picture could not be clicked away while the capture had no pointer lock.
test("a captured press reaches the canvas too while the pointer is not locked, with its release", (t) => {
  t.mock.timers.enable({ apis: ["setInterval"] });
  const winListeners = {};
  const doc = globalThis.document;
  const inputs = [];
  let asked = 0;
  let taken = true;
  const canvas = { requestPointerLock() { asked += 1; return Promise.resolve(); } };
  const saved = { addEventListener: globalThis.addEventListener, docAdd: doc.addEventListener, querySelector: doc.querySelector };
  globalThis.addEventListener = (type, fn) => { winListeners[type] = fn; };
  doc.addEventListener = () => {};
  doc.querySelector = () => canvas;
  t.after(() => {
    delete doc.pointerLockElement;
    media.unlockPointer();
    globalThis.addEventListener = saved.addEventListener;
    doc.addEventListener = saved.docAdd;
    doc.querySelector = saved.querySelector;
  });
  engine.start({ photon_input: (kind, a, b) => { inputs.push([kind, a, b]); return taken; }, photon_media_pump() {} });
  /** Whether the canvas sees the event. */
  const fire = (type) => {
    let stopped = false;
    winListeners[type]({ type, pointerType: "mouse", button: 0, preventDefault() {}, stopImmediatePropagation() { stopped = true; } });
    return !stopped;
  };

  // Captured, the lock refused: the game and the canvas both get the press, and the lock is asked
  // again; its release reaches the canvas though the lock has landed meanwhile.
  media.lockPointer();
  asked = 0;
  assert.equal(fire("pointerdown"), true);
  assert.equal(asked, 1);
  doc.pointerLockElement = canvas;
  assert.equal(fire("pointerup"), true);
  assert.deepEqual(inputs, [["button", 0x110, 1], ["button", 0x110, 0]]);

  // Locked: the game's alone, press and release.
  assert.equal(fire("pointerdown"), false);
  assert.equal(fire("pointerup"), false);
  assert.equal(asked, 1);

  // Released: the canvas's, and the press that captures ends there too.
  delete doc.pointerLockElement;
  media.unlockPointer();
  taken = false;
  assert.equal(fire("pointerdown"), true);
  taken = true;
  assert.equal(fire("pointerup"), true);
});

// #494: core's router leaves a request where the game has the input: the menu's shortcut and a
// controller's Start hold give the input back, and the host's next frame opens the menu.
test("every frame takes the game input's request for the menu before the screen is built", () => {
  const live = readFileSync(join(here, "../src/live.rs"), "utf8").replace(/^\s*\/\/.*$/gm, "");
  const render = live.slice(live.indexOf("impl Render for LiveView {"));
  const taken = render.indexOf("        self.model.take_hud_request();\n");
  assert.notEqual(taken, -1, "the frame takes the request");
  assert.ok(taken < render.indexOf("self.model.screen()"), "and the screen it builds has the menu");
});

// #497: the UI drops a held shortcut's repeats by the mark of the last key heard.
test("a key with no code is told to the UI with its own mark, and stays the page's", (t) => {
  t.mock.timers.enable({ apis: ["setInterval"] });
  const winListeners = {};
  const inputs = [];
  const doc = globalThis.document;
  const saved = { addEventListener: globalThis.addEventListener, docAdd: doc.addEventListener };
  globalThis.addEventListener = (type, fn) => { winListeners[type] = fn; };
  doc.addEventListener = () => {};
  t.after(() => {
    globalThis.addEventListener = saved.addEventListener;
    doc.addEventListener = saved.docAdd;
  });
  engine.start({ photon_input: (...args) => { inputs.push(args); return true; }, photon_media_pump() {} });
  /** Whether the UI sees the event. */
  const fire = (type, code, repeat = false) => {
    let kept = false;
    winListeners[type]({ type, code, repeat, preventDefault() { kept = true; }, stopImmediatePropagation() { kept = true; } });
    return !kept;
  };
  // Held, and its release never comes; then a shortcut from a keyboard that names no code.
  fire("keydown", "KeyQ");
  fire("keydown", "KeyQ", true);
  assert.equal(fire("keydown", ""), true);
  assert.equal(fire("keydown", "", true), true);
  assert.equal(fire("keyup", ""), true);
  assert.deepEqual(inputs, [
    ["key", 16, 1, 0], ["key", 16, 1, 1],
    ["other-key", 0, 1, 0], ["other-key", 0, 1, 1], ["other-key", 0, 0, 0],
  ]);
  // The module knows the word.
  const input = readFileSync(join(here, "../src/input.rs"), "utf8");
  assert.ok(input.includes('"other-key" => {\n            input.repeats.key(b != 0.0, c != 0.0);'));
});

test("an offer queued behind slow work before a rebuild never reaches the rebuilt peer", async (t) => {
  const { g, ws } = session(t);
  const Orig = globalThis.RTCPeerConnection;
  const releases = [];
  globalThis.RTCPeerConnection = class extends Orig {
    async setRemoteDescription(offer) {
      this.remote = offer.sdp;
      if (offer.sdp.includes("slow")) await new Promise((resolve) => releases.push(resolve));
    }
    async addIceCandidate(candidate) { (this.candidates ??= []).push(candidate); }
  };
  t.after(() => { globalThis.RTCPeerConnection = Orig; });
  ws.receive({ type: "offer", pc: "video", sdp: "v=0 slow" });
  await tick();
  assert.equal(releases.length, 1, "the slow setRemoteDescription is in flight");
  ws.receive({ type: "offer", pc: "video", sdp: "v=0 stale" });
  ws.receive({ type: "ice", pc: "video", candidate: { candidate: "stale" } });
  await tick();
  media.reattach(JSON.stringify({ gen: g, url: "wss://host/s-rebuilt", offers: { video: true, audio: true }, rebuild: true }));
  const next = sockets.at(-1);
  next.open();
  next.receive({ type: "offer", pc: "video", sdp: "v=0 fresh" });
  for (const release of releases) release();
  await settle();
  const all = [...ws.sent, ...next.sent].filter((m) => m.type === "answer");
  assert.deepEqual(all.map((m) => m.sdp), ["answer to v=0 fresh"]);
  const rebuilt = peers.at(-1);
  assert.equal(rebuilt.remote, "v=0 fresh", "the rebuilt peer saw only the fresh offer");
  assert.deepEqual(rebuilt.candidates ?? [], [], "no candidate from the replaced set reached it");
});

test("a candidate between two offers for the same peer applies to the first offer's description", async (t) => {
  const { ws } = session(t);
  const Orig = globalThis.RTCPeerConnection;
  globalThis.RTCPeerConnection = class extends Orig {
    async addIceCandidate(candidate) {
      if (!this.remote) throw new Error("InvalidStateError: no remote description");
      (this.candidates ??= []).push(candidate);
    }
  };
  t.after(() => { globalThis.RTCPeerConnection = Orig; });
  ws.receive({ type: "offer", pc: "video", sdp: "v=0 first" });
  ws.receive({ type: "ice", pc: "video", candidate: { candidate: "between" } });
  ws.receive({ type: "offer", pc: "video", sdp: "v=0 second" });
  await settle();
  const peer = peers.at(-1);
  assert.deepEqual((peer.candidates ?? []).map((c) => c.candidate), ["between"]);
  assert.deepEqual(ws.sent.filter((m) => m.type === "answer").map((m) => m.sdp), ["answer to v=0 second"]);
});

test("a stats sample still awaiting the retired peer's getStats never reaches the rebuilt one", async (t) => {
  const { g, ws } = session(t);
  ws.receive({ type: "offer", pc: "video", sdp: "v=0 initial" });
  await settle();
  const old = peers.at(-1);
  let release;
  old.getStats = () => new Promise((resolve) => {
    release = () => resolve(new Map([["0", {
      type: "inbound-rtp", kind: "video", packetsReceived: 90000, framesDecoded: 9000,
      bytesReceived: 900000000, timestamp: 1,
    }]]));
  });
  t.mock.timers.tick(500);
  await tick();
  assert.ok(release, "the old peer's getStats is in flight");
  media.reattach(JSON.stringify({ gen: g, url: "wss://host/s-rebuilt", offers: { video: true, audio: true }, rebuild: true }));
  const next = sockets.at(-1);
  next.open();
  next.receive({ type: "offer", pc: "video", sdp: "v=0 fresh" });
  await settle();
  const rebuilt = peers.at(-1);
  assert.notEqual(rebuilt, old);
  clearEvents();
  release();
  await settle();
  assert.deepEqual(eventsFor(g).filter((e) => e[0] === "media"), [], "the retired peer's count was reported");
  rebuilt.stats = [{ type: "inbound-rtp", kind: "video", packetsReceived: 10, framesDecoded: 5, bytesReceived: 1000, timestamp: 2 }];
  t.mock.timers.tick(500);
  await settle();
  rebuilt.stats = [{ type: "inbound-rtp", kind: "video", packetsReceived: 20, framesDecoded: 10, bytesReceived: 2000, timestamp: 1002 }];
  t.mock.timers.tick(500);
  await settle();
  const stats = eventsFor(g).filter((e) => e[0] === "stats").map((e) => e[1]);
  assert.equal(stats.length, 1, "the replacement's first sample is its baseline");
  assert.equal(stats[0].kbps, 8);
});

test("an answer still being made when signaling reconnects in place asks the new socket for that peer's offer", async (t) => {
  const { g, ws } = session(t);
  const Orig = globalThis.RTCPeerConnection;
  let release;
  globalThis.RTCPeerConnection = class extends Orig {
    async createAnswer() {
      await new Promise((resolve) => { release = resolve; });
      return { type: "answer", sdp: `answer to ${this.remote}` };
    }
  };
  t.after(() => { globalThis.RTCPeerConnection = Orig; });
  ws.receive({ type: "offer", pc: "video", sdp: "v=0 old socket's" });
  await settle();
  assert.ok(release, "createAnswer is pending");
  // In place, keeping video: same peer set, no new offer, so no epoch bump.
  media.reattach(JSON.stringify({ gen: g, url: "wss://host/s2" }));
  const next = sockets.at(-1);
  assert.notEqual(next, ws);
  next.open();
  release();
  await settle();
  assert.deepEqual(next.sent.filter((m) => m.type === "answer"), [], "the new socket never sent that offer");
  assert.deepEqual(ws.sent.filter((m) => m.type === "answer"), []);
  // The host behind the new socket still waits on an answer it will never get: the peer asks
  // for a fresh offer there instead of being stranded (#125 review).
  assert.deepEqual(next.sent.filter((m) => m.type === "restart_ice"), [{ type: "restart_ice", pc: "video" }]);
  next.receive({ type: "offer", pc: "video", sdp: "v=0 new socket's" });
  await settle();
  release();
  await settle();
  assert.deepEqual(
    next.sent.filter((m) => m.type === "answer"),
    [{ type: "answer", pc: "video", sdp: "answer to v=0 new socket's" }],
  );
});

test("an answer dropped while the new socket is still connecting asks for the offer once it opens", async (t) => {
  const { g, ws } = session(t);
  const Orig = globalThis.RTCPeerConnection;
  let release;
  globalThis.RTCPeerConnection = class extends Orig {
    async createAnswer() {
      await new Promise((resolve) => { release = resolve; });
      return { type: "answer", sdp: `answer to ${this.remote}` };
    }
  };
  t.after(() => { globalThis.RTCPeerConnection = Orig; });
  ws.receive({ type: "offer", pc: "audio", sdp: "v=0 old socket's" });
  await settle();
  media.reattach(JSON.stringify({ gen: g, url: "wss://host/s2" }));
  const next = sockets.at(-1);
  release();
  await settle();
  assert.deepEqual(next.sent, [], "nothing goes out before the socket opens");
  next.open();
  assert.deepEqual(next.sent.filter((m) => m.type === "restart_ice"), [{ type: "restart_ice", pc: "audio" }]);
});

/** An answer finished after the socket closed but before core replaced it: the socket identity
 *  still matches, so only the failed send can tell that the host never got it. */
async function answerAfterClose(t, alsoAsked) {
  const { g, ws } = session(t);
  const Orig = globalThis.RTCPeerConnection;
  let release;
  globalThis.RTCPeerConnection = class extends Orig {
    async createAnswer() {
      await new Promise((resolve) => { release = resolve; });
      return { type: "answer", sdp: `answer to ${this.remote}` };
    }
  };
  t.after(() => { globalThis.RTCPeerConnection = Orig; });
  ws.receive({ type: "offer", pc: "audio", sdp: "v=0 old socket's" });
  await settle();
  ws.close();
  release();
  await settle();
  assert.deepEqual(ws.sent.filter((m) => m.type === "answer"), [], "a closed socket carries nothing");
  // A signaling-only re-attach that asks for neither peer: the dropped answer still needs an offer.
  media.reattach(JSON.stringify({ gen: g, url: "wss://host/s2" }));
  const next = sockets.at(-1);
  if (alsoAsked) media.restartIce(g, "audio");
  next.open();
  assert.deepEqual(
    next.sent.filter((m) => m.type === "restart_ice"),
    [{ type: "restart_ice", pc: "audio" }],
    "one request for the stranded peer",
  );
}

test("an answer made after the socket closed, before its replacement exists, asks the replacement for the offer", (t) =>
  answerAfterClose(t, false));

// A coalescing check, not the regression proof (it passes without the fix; the case above is).
test("that request is coalesced with one already pending for the next socket", (t) =>
  answerAfterClose(t, true));

test("stats carry rVFC presented count alongside decoded count, playback quality and inbound-rtp counters", async (t) => {
  const { g, ws } = session(t);
  ws.receive({ type: "offer", pc: "video", sdp: "v=0 initial" });
  await settle();
  const peer = peers.at(-1);
  peer.emitVideoTrack();

  let quality = { totalVideoFrames: 0, droppedVideoFrames: 0 };
  fakeVideo.getVideoPlaybackQuality = () => quality;
  t.after(() => { delete fakeVideo.getVideoPlaybackQuality; });

  // Baseline sample at t = 1000 ms.
  peer.stats = [
    {
      type: "inbound-rtp",
      kind: "video",
      timestamp: 1000,
      framesReceived: 0,
      framesDecoded: 0,
      framesDropped: 0,
      bytesReceived: 0,
      totalDecodeTime: 0,
      packetsLost: 0,
      packetsReceived: 10,
    },
  ];
  t.mock.timers.tick(500);
  await settle();
  clearEvents();

  // Over 2 s: 50 rVFC callbacks presented against 100 decoded frames (ratio 0.5).
  for (let i = 0; i < 50; i += 1) fireVideoFrame();
  quality = { totalVideoFrames: 100, droppedVideoFrames: 50 };
  peer.stats = [
    {
      type: "inbound-rtp",
      kind: "video",
      timestamp: 3000,
      framesReceived: 105,
      framesDecoded: 100,
      framesDropped: 5,
      bytesReceived: 2_000_000,
      totalDecodeTime: 0.4,
      packetsLost: 0,
      packetsReceived: 1200,
    },
  ];
  t.mock.timers.tick(500);
  await settle();

  const statsEvents = eventsFor(g).filter((e) => e[0] === "stats");
  assert.equal(statsEvents.length, 1);
  const stats = statsEvents[0][1];
  assert.equal(stats.seconds, 2);
  assert.equal(stats.presented, 50);
  assert.equal(stats.decoded, 100);
  assert.equal(stats.frames, 100);
  assert.equal(stats.presentedRatio, 0.5);
  assert.equal(stats.framesReceived, 105);
  assert.equal(stats.framesDropped, 5);
  assert.equal(stats.playbackTotalFrames, 100);
  assert.equal(stats.playbackDroppedFrames, 50);
});

test("stats deltas clamp to 0 across a counter reset (never negative or raw value)", async (t) => {
  const { g, ws } = session(t);
  ws.receive({ type: "offer", pc: "video", sdp: "v=0 initial" });
  await settle();
  const peer = peers.at(-1);
  peer.emitVideoTrack();

  let quality = { totalVideoFrames: 100, droppedVideoFrames: 20 };
  fakeVideo.getVideoPlaybackQuality = () => quality;
  t.after(() => { delete fakeVideo.getVideoPlaybackQuality; });

  // Baseline with high cumulative counters.
  peer.stats = [
    {
      type: "inbound-rtp",
      kind: "video",
      timestamp: 1000,
      framesReceived: 120,
      framesDecoded: 100,
      framesDropped: 10,
      bytesReceived: 2_000_000,
      totalDecodeTime: 0.4,
      packetsLost: 5,
      packetsReceived: 1200,
    },
  ];
  t.mock.timers.tick(500);
  await settle();
  clearEvents();

  // Counter reset (e.g. new video element / new session stats): all cumulative counters drop below
  // the previous reading. Deltas must clamp to 0 for this sample (neither negative nor raw).
  quality = { totalVideoFrames: 8, droppedVideoFrames: 2 };
  peer.stats = [
    {
      type: "inbound-rtp",
      kind: "video",
      timestamp: 2000,
      framesReceived: 12,
      framesDecoded: 10,
      framesDropped: 1,
      bytesReceived: 2_200_000,
      totalDecodeTime: 0.45,
      packetsLost: 1,
      packetsReceived: 1300,
    },
  ];
  t.mock.timers.tick(500);
  await settle();

  const resetEvents = eventsFor(g).filter((e) => e[0] === "stats");
  assert.equal(resetEvents.length, 1);
  const afterReset = resetEvents[0][1];
  assert.equal(afterReset.decoded, 0);
  assert.equal(afterReset.frames, 0);
  assert.equal(afterReset.framesReceived, 0);
  assert.equal(afterReset.framesDropped, 0);
  assert.equal(afterReset.playbackTotalFrames, 0);
  assert.equal(afterReset.playbackDroppedFrames, 0);
  assert.equal(afterReset.lost, 0);
  assert.equal(afterReset.presentedRatio, null);

  // Subsequent sample resumes normal positive deltas from the post-reset baseline.
  clearEvents();
  quality = { totalVideoFrames: 38, droppedVideoFrames: 5 };
  peer.stats = [
    {
      type: "inbound-rtp",
      kind: "video",
      timestamp: 3000,
      framesReceived: 45,
      framesDecoded: 40,
      framesDropped: 3,
      bytesReceived: 2_500_000,
      totalDecodeTime: 0.57,
      packetsLost: 2,
      packetsReceived: 1500,
    },
  ];
  t.mock.timers.tick(500);
  await settle();

  const resumedEvents = eventsFor(g).filter((e) => e[0] === "stats");
  assert.equal(resumedEvents.length, 1);
  const resumed = resumedEvents[0][1];
  assert.equal(resumed.decoded, 30);
  assert.equal(resumed.framesReceived, 33);
  assert.equal(resumed.framesDropped, 2);
  assert.equal(resumed.playbackTotalFrames, 30);
  assert.equal(resumed.playbackDroppedFrames, 3);
  assert.equal(resumed.lost, 1);
});

test("video track applies default 100 ms playout and reports playoutTargetMs in stats", async (t) => {
  t.mock.method(console, "info", () => {});
  const { g, ws } = session(t);
  ws.receive({ type: "offer", pc: "video", sdp: "v=0 initial" });
  await settle();
  const peer = peers.at(-1);
  const receiver = { playoutDelayHint: null, jitterBufferTarget: null };
  peer.emitVideoTrack(receiver);
  assert.equal(receiver.playoutDelayHint, 0.1);
  assert.equal(receiver.jitterBufferTarget, 100);

  peer.stats = [{ type: "inbound-rtp", kind: "video", timestamp: 1000, framesDecoded: 1, bytesReceived: 1000, packetsReceived: 1 }];
  t.mock.timers.tick(500);
  await settle();
  clearEvents();
  peer.stats = [{ type: "inbound-rtp", kind: "video", timestamp: 1500, framesDecoded: 31, bytesReceived: 2000, packetsReceived: 31 }];
  t.mock.timers.tick(500);
  await settle();

  const stats = eventsFor(g).filter((e) => e[0] === "stats").map((e) => e[1]);
  assert.equal(stats.length, 1);
  assert.equal(stats[0].playoutTargetMs, 100);
});

test("tier playout0Ms sets the starting target and adapts on freezes and smooth rVFC cadence", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout", "setInterval", "Date"] });
  t.mock.method(performance, "now", () => Date.now());
  t.mock.method(console, "info", () => {});
  clearEvents();
  const g = (gen += 1);
  // Use 60 ms (distinct from the 100 ms default) so ignoring playout0Ms fails.
  media.attach(JSON.stringify({ gen: g, url: "wss://host/s", playout0Ms: 60 }));
  t.after(() => media.stop(g));
  const ws = sockets.at(-1);
  ws.open();
  ws.receive({ type: "offer", pc: "video", sdp: "v=0 initial" });
  await settle();
  const peer = peers.at(-1);
  const receiver = { playoutDelayHint: null, jitterBufferTarget: null };
  peer.emitVideoTrack(receiver);
  assert.equal(receiver.playoutDelayHint, 0.06);
  assert.equal(receiver.jitterBufferTarget, 60);

  let ts = 1000;
  let decoded = 0;
  let freezes = 0;
  let frameCount = 0;
  let frameTime = 0;
  const stepSecond = async (intervalMs, freezeDelta = 0) => {
    // 20 frames at `intervalMs` spacing -> sigma = 0 ms when uniform.
    for (let i = 0; i < 20; i += 1) {
      frameCount += 1;
      frameTime += intervalMs;
      fireVideoFrame(frameTime, { presentedFrames: frameCount, expectedDisplayTime: frameTime });
    }
    for (let half = 0; half < 2; half += 1) {
      ts += 500;
      decoded += 30;
      if (half === 1) freezes += freezeDelta;
      peer.stats = [{
        type: "inbound-rtp",
        kind: "video",
        timestamp: ts,
        framesDecoded: decoded,
        bytesReceived: decoded * 1000,
        packetsReceived: decoded,
        freezeCount: freezes,
      }];
      t.mock.timers.tick(500);
      await settle();
    }
  };

  // Establish baseline sample at t = 500 ms.
  peer.stats = [{
    type: "inbound-rtp",
    kind: "video",
    timestamp: ts,
    framesDecoded: 0,
    bytesReceived: 0,
    packetsReceived: 0,
    freezeCount: 0,
  }];
  t.mock.timers.tick(500);
  await settle();

  // First 5 s healthy window: 60 -> 50 (slow step, hits floor).
  for (let s = 0; s < 5; s += 1) await stepSecond(16.67, 0);
  assert.equal(receiver.jitterBufferTarget, 50);
  assert.equal(receiver.playoutDelayHint, 0.05);

  // Degrade with a freeze in the next 5 s window: 50 -> 75 (x1.5).
  await stepSecond(16.67, 1);
  for (let s = 0; s < 4; s += 1) await stepSecond(16.67, 0);
  assert.equal(receiver.jitterBufferTarget, 75);
  assert.equal(receiver.playoutDelayHint, 0.075);

  const lastStats = eventsFor(g).filter((e) => e[0] === "stats").at(-1)?.[1];
  assert.equal(lastStats.playoutTargetMs, 75);
});

test("?playout= override pins the receiver and disables the adaptive controller", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout", "setInterval", "Date"] });
  t.mock.method(performance, "now", () => Date.now());
  t.mock.method(console, "info", () => {});
  const prevSearch = globalThis.location.search;
  globalThis.location.search = "?playout=30";
  t.after(() => { globalThis.location.search = prevSearch; });

  clearEvents();
  const g = (gen += 1);
  media.attach(JSON.stringify({ gen: g, url: "wss://host/s", playout0Ms: 100 }));
  t.after(() => media.stop(g));
  const ws = sockets.at(-1);
  ws.open();
  ws.receive({ type: "offer", pc: "video", sdp: "v=0 initial" });
  await settle();
  const peer = peers.at(-1);
  const receiver = { playoutDelayHint: null, jitterBufferTarget: null };
  peer.emitVideoTrack(receiver);
  assert.equal(receiver.playoutDelayHint, 0.03);
  assert.equal(receiver.jitterBufferTarget, 30);

  // Feed baseline, then a 1 s stats window carrying 2 freezes so an active controller would
  // ingest freezeCount = 2 before the next 5 s evaluation tick.
  peer.stats = [{ type: "inbound-rtp", kind: "video", timestamp: 1000, framesDecoded: 1, bytesReceived: 1000, packetsReceived: 1, freezeCount: 0 }];
  t.mock.timers.tick(500);
  await settle();
  peer.stats = [{ type: "inbound-rtp", kind: "video", timestamp: 2000, framesDecoded: 60, bytesReceived: 2000, packetsReceived: 60, freezeCount: 2 }];
  t.mock.timers.tick(500);
  await settle();
  // Advance past the 5 s evaluation boundary: if the controller were wrongly active it would
  // step up 30 -> 45 here.
  t.mock.timers.tick(5000);
  await settle();

  assert.equal(receiver.playoutDelayHint, 0.03);
  assert.equal(receiver.jitterBufferTarget, 30);
  const lastStats = eventsFor(g).filter((e) => e[0] === "stats").at(-1)?.[1];
  assert.equal(lastStats.playoutTargetMs, 30);
});

/** Helper: attach a playout-enabled WebRTC session and emit its video track. */
async function attachPlayoutSession(t, { playout0Ms = 100, receiver } = {}) {
  t.mock.timers.enable({ apis: ["setTimeout", "setInterval", "Date"] });
  t.mock.method(performance, "now", () => Date.now());
  t.mock.method(console, "info", () => {});
  clearEvents();
  const g = (gen += 1);
  media.attach(JSON.stringify({ gen: g, url: "wss://host/s", playout0Ms }));
  t.after(() => media.stop(g));
  const ws = sockets.at(-1);
  ws.open();
  ws.receive({ type: "offer", pc: "video", sdp: "v=0 initial" });
  await settle();
  const peer = peers.at(-1);
  const recv = receiver ?? { playoutDelayHint: null, jitterBufferTarget: null };
  peer.emitVideoTrack(recv);
  return { g, ws, peer, receiver: recv };
}

/** Helper: make a receiver proxy that records every write to playout knobs. */
function trackingReceiver() {
  const writes = [];
  let hint = null;
  let target = null;
  const receiver = {
    get playoutDelayHint() { return hint; },
    set playoutDelayHint(v) { hint = v; writes.push(["playoutDelayHint", v]); },
    get jitterBufferTarget() { return target; },
    set jitterBufferTarget(v) { target = v; writes.push(["jitterBufferTarget", v]); },
  };
  return { receiver, writes };
}

test("rVFC sigma uses expectedDisplayTime over presentationTime and ignores presentedFrames delta 0", async (t) => {
  const { peer, receiver } = await attachPlayoutSession(t, { playout0Ms: 100 });
  let ts = 1000;
  let decoded = 0;
  const pushStats = async (dtMs) => {
    ts += dtMs;
    decoded += 30;
    peer.stats = [{
      type: "inbound-rtp", kind: "video", timestamp: ts,
      framesDecoded: decoded, bytesReceived: decoded * 1000, packetsReceived: decoded, freezeCount: 0,
    }];
    t.mock.timers.tick(500);
    await settle();
  };
  // Baseline sample.
  await pushStats(0);

  // Feed 5 one-second windows where expectedDisplayTime is perfectly steady (16.67 ms, sigma = 0)
  // while presentationTime oscillates wildly (sigma >> 18 ms) AND duplicate vsync ticks carry
  // presentedFrames delta = 0. React's dedup reads expectedDisplayTime and ignores delta-0 ticks,
  // so sigma = 0 -> controller descends 100 -> 90 (whereas reading presentationTime steps UP to 150).
  let presented = 0;
  let displayMs = 0;
  let presMs = 0;
  for (let sec = 0; sec < 5; sec += 1) {
    for (let i = 0; i < 10; i += 1) {
      presented += 1;
      displayMs += 16.67;
      presMs += i % 2 === 0 ? 5 : 80;
      fireVideoFrame(presMs, {
        presentedFrames: presented,
        expectedDisplayTime: displayMs,
        presentationTime: presMs,
      });
      // Duplicate vsync tick for the same presented frame (delta 0): must not emit a short interval.
      fireVideoFrame(presMs + 3, {
        presentedFrames: presented,
        expectedDisplayTime: displayMs + 8.33,
        presentationTime: presMs + 3,
      });
    }
    await pushStats(500);
    await pushStats(500);
  }
  assert.equal(receiver.jitterBufferTarget, 90);
});

test("rVFC coalesced callbacks split N-1 on-time frames plus one stall interval (React #1791)", async (t) => {
  const { peer, receiver } = await attachPlayoutSession(t, { playout0Ms: 100 });
  let ts = 1000;
  let decoded = 0;
  const pushStats = async (dtMs) => {
    ts += dtMs;
    decoded += 30;
    peer.stats = [{
      type: "inbound-rtp", kind: "video", timestamp: ts,
      framesDecoded: decoded, bytesReceived: decoded * 1000, packetsReceived: decoded, freezeCount: 0,
    }];
    t.mock.timers.tick(500);
    await settle();
  };
  await pushStats(0);

  // Window 1 (5 s): establish on-time median (16.67 ms) with benign coalesced callbacks
  // (2 frames over 33.34 ms each -> 2x 16.67 ms, sigma = 0 -> descends 100 -> 90).
  let presented = 0;
  let displayMs = 0;
  // Seed frame.
  fireVideoFrame(0, { presentedFrames: 0, expectedDisplayTime: 0 });
  for (let sec = 0; sec < 5; sec += 1) {
    for (let i = 0; i < 6; i += 1) {
      presented += 2;
      displayMs += 33.34;
      fireVideoFrame(displayMs, { presentedFrames: presented, expectedDisplayTime: displayMs });
    }
    await pushStats(500);
    await pushStats(500);
  }
  assert.equal(receiver.jitterBufferTarget, 90);

  // Window 2 (5 s): each second delivers ONE coalesced callback covering 7 frames over 200 ms.
  // With prior median = 16.67 ms, feedPresentedFrames produces six 16.67 ms intervals + one
  // 99.98 ms stall interval (7 intervals >= PRESENT_MIN_SAMPLES, sigma ~= 29.15 ms >= 18 ms),
  // stepping playout UP 90 -> 135. Without presentedFrames splitting, 1 callback/s has < 5
  // intervals and feeds no sigma at all.
  for (let sec = 0; sec < 5; sec += 1) {
    presented += 7;
    displayMs += 200;
    fireVideoFrame(displayMs, { presentedFrames: presented, expectedDisplayTime: displayMs });
    await pushStats(500);
    await pushStats(500);
  }
  assert.equal(receiver.jitterBufferTarget, 135);
});

test("rVFC without presentedFrames falls back to callback cadence with mediaTime dedup", async (t) => {
  const { peer, receiver } = await attachPlayoutSession(t, { playout0Ms: 100 });
  let ts = 1000;
  let decoded = 0;
  const pushStats = async (dtMs) => {
    ts += dtMs;
    decoded += 30;
    peer.stats = [{
      type: "inbound-rtp", kind: "video", timestamp: ts,
      framesDecoded: decoded, bytesReceived: decoded * 1000, packetsReceived: decoded, freezeCount: 0,
    }];
    t.mock.timers.tick(500);
    await settle();
  };
  await pushStats(0);

  // Simulate metadata without presentedFrames: callback timing via performance.now() with
  // duplicate mediaTime ticks on a higher refresh display. Deduplicating repeated mediaTime
  // keeps uniform ~50 ms gaps (sigma = 0 -> descends 100 -> 90), whereas counting duplicate
  // ticks would mix short + long intervals and keep sigma high.
  let nowMs = Date.now();
  t.mock.method(performance, "now", () => nowMs);
  let mediaTime = 0;
  for (let sec = 0; sec < 5; sec += 1) {
    for (let i = 0; i < 8; i += 1) {
      mediaTime += 0.05;
      nowMs += 50;
      // Distinct frame at +50 ms (and pass a wildly jittery `now` arg that must be ignored
      // because callback cadence reads performance.now(), as React telemetry.ts:982 does).
      fireVideoFrame(i % 2 === 0 ? 1 : 200, { mediaTime });
      // Duplicate vsync tick 1 ms later with same mediaTime: must be skipped without truncating
      // the next distinct frame's 50 ms interval.
      nowMs += 1;
      fireVideoFrame(999, { mediaTime });
      nowMs -= 1;
    }
    await pushStats(500);
    await pushStats(500);
  }
  assert.equal(receiver.jitterBufferTarget, 90);
});

test("visibilitychange hidden reset between two samples adds no long interval", async (t) => {
  t.after(() => { globalThis.document.visibilityState = "visible"; });
  const { peer, receiver } = await attachPlayoutSession(t, { playout0Ms: 100 });
  let ts = 1000;
  let decoded = 0;
  const pushStats = async (dtMs) => {
    ts += dtMs;
    decoded += 30;
    peer.stats = [{
      type: "inbound-rtp", kind: "video", timestamp: ts,
      framesDecoded: decoded, bytesReceived: decoded * 1000, packetsReceived: decoded, freezeCount: 0,
    }];
    t.mock.timers.tick(500);
    await settle();
  };
  await pushStats(0);

  let presented = 0;
  let displayMs = 1000;
  // Seed and deliver steady 16.67 ms frames.
  for (let i = 0; i < 10; i += 1) {
    presented += 1;
    displayMs += 16.67;
    fireVideoFrame(displayMs, { presentedFrames: presented, expectedDisplayTime: displayMs });
  }

  // Hide AND show between two 500 ms sample() calls (so sample() never sees visibilityState === "hidden").
  // React resets present frame state immediately on visibilitychange (telemetry.ts:405-411).
  globalThis.document.visibilityState = "hidden";
  globalThis.document.dispatchEvent("visibilitychange");
  // Simulate 5 seconds elapsed while hidden before returning to visible.
  displayMs += 5000;
  globalThis.document.visibilityState = "visible";
  globalThis.document.dispatchEvent("visibilitychange");

  // Resume steady 16.67 ms frames after returning; drain this single 1 s window and evaluate.
  // Without a visibilitychange reset, the 5000 ms hidden gap enters presentIntervals and spikes
  // this window's sigma (~1200 ms >= 18 ms), stepping playout UP 100 -> 150; with the reset,
  // all intervals are 16.67 ms (sigma = 0) and playout descends 100 -> 90.
  for (let i = 0; i < 6; i += 1) {
    presented += 1;
    displayMs += 16.67;
    fireVideoFrame(displayMs, { presentedFrames: presented, expectedDisplayTime: displayMs });
  }
  await pushStats(500);
  await pushStats(500);
  t.mock.timers.tick(5000);
  await settle();
  assert.equal(receiver.jitterBufferTarget, 90);
});

test("closePeers (rebuild) stops the playout controller so no further writes reach the old receiver", async (t) => {
  const { receiver: oldReceiver, writes: oldWrites } = trackingReceiver();
  const { g, peer } = await attachPlayoutSession(t, { playout0Ms: 100, receiver: oldReceiver });
  assert.ok(oldWrites.length > 0, "initial applyPlayout ran");
  oldWrites.length = 0;

  // Queue a freeze sample into the active controller before its 5 s evaluate() tick fires.
  peer.stats = [{ type: "inbound-rtp", kind: "video", timestamp: 1000, framesDecoded: 1, bytesReceived: 1000, packetsReceived: 1, freezeCount: 0 }];
  t.mock.timers.tick(500);
  await settle();
  peer.stats = [{ type: "inbound-rtp", kind: "video", timestamp: 2000, framesDecoded: 60, bytesReceived: 2000, packetsReceived: 60, freezeCount: 1 }];
  t.mock.timers.tick(500);
  await settle();

  // Rebuild triggers closePeers() which must stop() the old PlayoutController.
  media.reattach(JSON.stringify({ gen: g, url: "wss://host/s-rebuilt", offers: { video: true, audio: true }, rebuild: true }));

  // Advance past the old controller's 5 s evaluation timer: if closePeers() did not stop() it,
  // evaluate() would see the queued freeze and write 150 ms to oldReceiver.
  t.mock.timers.tick(5000);
  await settle();
  assert.deepEqual(oldWrites, []);
});

test("ontrack swap stops the previous playout controller so no further writes reach the old receiver", async (t) => {
  const { receiver: oldReceiver, writes: oldWrites } = trackingReceiver();
  const { peer } = await attachPlayoutSession(t, { playout0Ms: 100, receiver: oldReceiver });
  assert.ok(oldWrites.length > 0, "initial applyPlayout ran");
  oldWrites.length = 0;

  // Queue a freeze sample into the first controller before its 5 s evaluate() tick fires.
  peer.stats = [{ type: "inbound-rtp", kind: "video", timestamp: 1000, framesDecoded: 1, bytesReceived: 1000, packetsReceived: 1, freezeCount: 0 }];
  t.mock.timers.tick(500);
  await settle();
  peer.stats = [{ type: "inbound-rtp", kind: "video", timestamp: 2000, framesDecoded: 60, bytesReceived: 2000, packetsReceived: 60, freezeCount: 1 }];
  t.mock.timers.tick(500);
  await settle();

  // Second video track arrives on the same peer: must stop() the old controller first.
  const { receiver: newReceiver } = trackingReceiver();
  peer.emitVideoTrack(newReceiver);

  // Advance past the old controller's 5 s evaluation timer: oldReceiver must see zero writes.
  t.mock.timers.tick(5000);
  await settle();
  assert.deepEqual(oldWrites, []);
});

test("fewer than PRESENT_MIN_SAMPLES intervals in a window feed no sigma to the playout controller", async (t) => {
  const { peer, receiver } = await attachPlayoutSession(t, { playout0Ms: 100 });
  let ts = 1000;
  let decoded = 0;
  const pushStats = async (dtMs) => {
    ts += dtMs;
    decoded += 30;
    peer.stats = [{
      type: "inbound-rtp", kind: "video", timestamp: ts,
      framesDecoded: decoded, bytesReceived: decoded * 1000, packetsReceived: decoded, freezeCount: 0,
    }];
    t.mock.timers.tick(500);
    await settle();
  };
  await pushStats(0);

  // Seed frame, then exactly 4 intervals with huge jitter ([10, 80, 10, 80], sigma = 35 ms >= 18 ms).
  // Fewer than PRESENT_MIN_SAMPLES (5) -> sdMs must be null -> target stays at 100 ms.
  let presented = 1;
  let displayMs = 1000;
  fireVideoFrame(displayMs, { presentedFrames: presented, expectedDisplayTime: displayMs });
  for (const dt of [10, 80, 10, 80]) {
    presented += 1;
    displayMs += dt;
    fireVideoFrame(displayMs, { presentedFrames: presented, expectedDisplayTime: displayMs });
  }
  await pushStats(1000);
  // Advance past 5 s evaluation window (keep timestamp flat so no new stats drain runs).
  t.mock.timers.tick(5000);
  await settle();
  assert.equal(receiver.jitterBufferTarget, 100);

  // Now feed exactly 5 intervals with the same high jitter ([10, 80, 10, 80, 10], sigma ~= 34.3 ms >= 18 ms):
  // meets PRESENT_MIN_SAMPLES (5) -> sigma is fed -> target steps UP 100 -> 150.
  for (const dt of [10, 80, 10, 80, 10]) {
    presented += 1;
    displayMs += dt;
    fireVideoFrame(displayMs, { presentedFrames: presented, expectedDisplayTime: displayMs });
  }
  await pushStats(1000);
  t.mock.timers.tick(5000);
  await settle();
  assert.equal(receiver.jitterBufferTarget, 150);
});

test("windows shorter than 950 ms are not drained into the playout controller", async (t) => {
  const { peer, receiver } = await attachPlayoutSession(t, { playout0Ms: 100 });
  // Baseline sample at timestamp 1000.
  peer.stats = [{
    type: "inbound-rtp", kind: "video", timestamp: 1000,
    framesDecoded: 1, bytesReceived: 1000, packetsReceived: 1, freezeCount: 0,
  }];
  t.mock.timers.tick(500);
  await settle();

  // Feed 8 high-jitter intervals (sigma = 35 ms >= 18 ms) and a stats sample only 900 ms later (< 950 ms).
  let presented = 1;
  let displayMs = 1000;
  fireVideoFrame(displayMs, { presentedFrames: presented, expectedDisplayTime: displayMs });
  for (const dt of [10, 80, 10, 80, 10, 80, 10, 80]) {
    presented += 1;
    displayMs += dt;
    fireVideoFrame(displayMs, { presentedFrames: presented, expectedDisplayTime: displayMs });
  }
  peer.stats = [{
    type: "inbound-rtp", kind: "video", timestamp: 1900,
    framesDecoded: 30, bytesReceived: 2000, packetsReceived: 30, freezeCount: 0,
  }];
  t.mock.timers.tick(500);
  await settle();

  // Advance past the 5 s evaluation window without crossing 950 ms: window was NOT drained,
  // so controller sees an empty window and holds 100 ms.
  t.mock.timers.tick(5000);
  await settle();
  assert.equal(receiver.jitterBufferTarget, 100);

  // Advance stats timestamp by 100 ms (cumulative span 1000 ms >= 950 ms): now the accumulated
  // intervals drain, feeding sigma = 35 ms -> controller steps UP 100 -> 150.
  peer.stats = [{
    type: "inbound-rtp", kind: "video", timestamp: 2000,
    framesDecoded: 36, bytesReceived: 2500, packetsReceived: 36, freezeCount: 0,
  }];
  t.mock.timers.tick(500);
  await settle();
  t.mock.timers.tick(5000);
  await settle();
  assert.equal(receiver.jitterBufferTarget, 150);
});

/** Helper: drive one peer's inbound-rtp counters, one 500 ms stats poll per call. */
function statsDriver(t, peer, ts = 1000) {
  let decoded = 0;
  let freezes = 0;
  return async (dtMs, freezeDelta = 0) => {
    ts += dtMs;
    decoded += 30;
    freezes += freezeDelta;
    peer.stats = [{
      type: "inbound-rtp", kind: "video", timestamp: ts,
      framesDecoded: decoded, bytesReceived: decoded * 1000, packetsReceived: decoded, freezeCount: freezes,
    }];
    t.mock.timers.tick(500);
    await settle();
  };
}

/** Helper: rebuild the session's peers (closePeers) and bring up a fresh video track. */
async function rebuildPlayoutSession(g) {
  media.reattach(JSON.stringify({ gen: g, url: "wss://host/s-rebuilt", offers: { video: true, audio: true }, rebuild: true }));
  const ws = sockets.at(-1);
  ws.open();
  ws.receive({ type: "offer", pc: "video", sdp: "v=0 rebuilt" });
  await settle();
  const peer = peers.at(-1);
  const receiver = { playoutDelayHint: null, jitterBufferTarget: null };
  peer.emitVideoTrack(receiver);
  return { peer, receiver };
}

/** Helper: fire presented-frame callbacks `dts` apart; returns the advanced clock. */
function firePresented(clock, dts) {
  for (const dt of dts) {
    clock.presented += 1;
    clock.displayMs += dt;
    fireVideoFrame(clock.displayMs, { presentedFrames: clock.presented, expectedDisplayTime: clock.displayMs });
  }
}

test("a freeze on the first of two polls in one drain window still reaches the controller", async (t) => {
  const { peer, receiver } = await attachPlayoutSession(t, { playout0Ms: 100 });
  const poll = statsDriver(t, peer);
  await poll(0);
  // The freeze lands on the first 500 ms poll; the second poll (no freeze) drains the window.
  // Overwriting instead of accumulating would drop it and the target would hold at 100.
  await poll(500, 1);
  await poll(500, 0);
  t.mock.timers.tick(5000);
  await settle();
  assert.equal(receiver.jitterBufferTarget, 150);
});

test("callback-cadence dedup restarts per drain: a frame key repeated across the boundary seeds the next window", async (t) => {
  const { peer, receiver } = await attachPlayoutSession(t, { playout0Ms: 100 });
  const poll = statsDriver(t, peer);
  await poll(0);
  let nowMs = Date.now();
  t.mock.method(performance, "now", () => nowMs);
  let mediaTime = 0;
  // Window 1: 8 distinct frames 50 ms apart (no presentedFrames -> callback cadence), sigma 0.
  for (let i = 0; i < 8; i += 1) {
    mediaTime += 0.05;
    nowMs += 50;
    fireVideoFrame(0, { mediaTime });
  }
  await poll(500);
  await poll(500);
  // Window 2 opens with the last frame's key again, 300 ms later, then 6 frames 50 ms apart.
  // React (telemetry.ts drainPresentWindow) resets the dedup state per drain, so the repeat
  // seeds the window and every interval is 50 ms (sigma 0 -> 100 -> 90). Kept across the
  // drain, the repeat is skipped and the next frame spans 350 ms (sigma ~112 -> 150).
  nowMs += 300;
  fireVideoFrame(0, { mediaTime });
  for (let i = 0; i < 6; i += 1) {
    mediaTime += 0.05;
    nowMs += 50;
    fireVideoFrame(0, { mediaTime });
  }
  await poll(500);
  await poll(500);
  t.mock.timers.tick(5000);
  await settle();
  assert.equal(receiver.jitterBufferTarget, 90);
});

test("stop() removes the session's visibilitychange listener", (t) => {
  const listeners = () => docListeners.get("visibilitychange")?.size ?? 0;
  const before = listeners();
  const { g } = session(t);
  assert.equal(listeners(), before + 1, "a session listens for visibilitychange");
  media.stop(g);
  assert.equal(listeners(), before, "a stopped session no longer listens");
});

test("closePeers drops a freeze counted before the rebuild", async (t) => {
  const { g, peer } = await attachPlayoutSession(t, { playout0Ms: 100 });
  const poll = statsDriver(t, peer);
  await poll(0);
  await poll(500, 1); // half a window: counted, not yet drained
  const { peer: next, receiver } = await rebuildPlayoutSession(g);
  const pollNext = statsDriver(t, next);
  await pollNext(0);
  await pollNext(500);
  await pollNext(500);
  t.mock.timers.tick(5000);
  await settle();
  // No frames and no freeze on the new peer: the new controller holds.
  assert.equal(receiver.jitterBufferTarget, 100);
});

test("closePeers restarts the drain span, so the old peer's half window does not drain the new one early", async (t) => {
  const { g, peer } = await attachPlayoutSession(t, { playout0Ms: 100 });
  const poll = statsDriver(t, peer);
  await poll(0);
  await poll(500); // 500 ms of span on the old peer
  const { peer: next, receiver } = await rebuildPlayoutSession(g);
  const pollNext = statsDriver(t, next);
  await pollNext(0);
  firePresented({ presented: 0, displayMs: 1000 }, [0, 10, 80, 10, 80, 10, 80, 10, 80]);
  await pollNext(500); // 500 ms on the new peer: below 950, no drain
  // Hold the counters still past the evaluation so no further span accrues.
  t.mock.timers.tick(5000);
  await settle();
  assert.equal(receiver.jitterBufferTarget, 100);
});

test("closePeers discards present intervals gathered on the old peer", async (t) => {
  const { g } = await attachPlayoutSession(t, { playout0Ms: 100 });
  // Jittery intervals on the old peer, never drained.
  firePresented({ presented: 0, displayMs: 1000 }, [0, 10, 80, 10, 80, 10, 80, 10, 80]);
  const { peer: next, receiver } = await rebuildPlayoutSession(g);
  const pollNext = statsDriver(t, next);
  await pollNext(0);
  firePresented({ presented: 100, displayMs: 50_000 }, [0, 16.67, 16.67, 16.67, 16.67, 16.67, 16.67, 16.67]);
  await pollNext(500);
  await pollNext(500);
  t.mock.timers.tick(5000);
  await settle();
  // Only the new peer's steady cadence (sigma 0) is judged: 100 -> 90.
  assert.equal(receiver.jitterBufferTarget, 90);
});

test("closePeers forgets the old window's median, so a coalesced callback after a rebuild splits evenly", async (t) => {
  const { g, peer } = await attachPlayoutSession(t, { playout0Ms: 100 });
  const poll = statsDriver(t, peer);
  await poll(0);
  // Old peer drains a 10 ms-cadence window: its median is 10 ms.
  firePresented({ presented: 0, displayMs: 1000 }, [0, 10, 10, 10, 10, 10, 10, 10, 10]);
  await poll(500);
  await poll(500);
  const { peer: next, receiver } = await rebuildPlayoutSession(g);
  const pollNext = statsDriver(t, next);
  await pollNext(0);
  // Seed, then one callback covering 6 frames over 600 ms. With no median it splits into six
  // 100 ms intervals (sigma 0 -> 90); the stale 10 ms median would make it [10 x5, 550] (-> 150).
  const clock = { presented: 0, displayMs: 1000 };
  firePresented(clock, [0]);
  clock.presented += 5;
  firePresented(clock, [600]);
  await pollNext(500);
  await pollNext(500);
  t.mock.timers.tick(5000);
  await settle();
  assert.equal(receiver.jitterBufferTarget, 90);
});

test("a restarted frame loop reseeds the display clock instead of spanning the rebuild", async (t) => {
  const { g } = await attachPlayoutSession(t, { playout0Ms: 100 });
  const clock = { presented: 0, displayMs: 1000 };
  firePresented(clock, [0, 16.67, 16.67, 16.67]);
  const { peer: next, receiver } = await rebuildPlayoutSession(g);
  const pollNext = statsDriver(t, next);
  await pollNext(0);
  // The new loop's first frame continues the counter 3 s later: it must seed, not read as a
  // 3000 ms interval (sigma >> 18 -> 150).
  firePresented(clock, [3000, 16.67, 16.67, 16.67, 16.67, 16.67, 16.67]);
  await pollNext(500);
  await pollNext(500);
  t.mock.timers.tick(5000);
  await settle();
  assert.equal(receiver.jitterBufferTarget, 90);
});

test("a frame callback whose bookkeeping throws still schedules the next one", async (t) => {
  const { g, peer } = await attachPlayoutSession(t, { playout0Ms: 100 });
  const poll = statsDriver(t, peer);
  await poll(0);
  clearEvents();
  const throwing = { get presentedFrames() { throw new Error("metadata"); } };
  assert.throws(() => fireVideoFrame(1000, throwing), /metadata/);
  firePresented({ presented: 0, displayMs: 1000 }, [16.67, 16.67, 16.67]);
  await poll(500);
  const stats = eventsFor(g).filter((e) => e[0] === "stats").map((e) => e[1]);
  assert.equal(stats.at(-1).presented, 4, "the throwing frame and the three after it are counted");
});
