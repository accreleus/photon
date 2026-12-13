// node --test shells/photon-web/web/media.test.mjs — the media engine's signaling rules that need
// no browser: one `restart_ice` per peer connection at a time (accreleus/quasar#1774).
import { test } from "node:test";
import assert from "node:assert/strict";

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
  setConnectionState(state) {
    this.connectionState = state;
    this.onconnectionstatechange?.();
  }
  setIceState(state) {
    this.iceConnectionState = state;
    this.oniceconnectionstatechange?.();
  }
  emitVideoTrack() {
    this.ontrack?.({
      track: { kind: "video" },
      streams: [{ id: "stream" }],
      receiver: {},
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
const fireVideoFrame = () => {
  const current = frameCallbacks;
  frameCallbacks = [];
  for (const entry of current) entry.cb();
};
globalThis.WebSocket = FakeSocket;
globalThis.RTCPeerConnection = FakePeer;
globalThis.location = { search: "", host: "test" };
globalThis.document = {
  getElementById: (id) => (id === "play-video" ? fakeVideo : null),
  createElement: () => ({ style: {}, srcObject: null, play: () => Promise.resolve() }),
  body: { appendChild() {} },
};

const engine = await import("./media.js");
engine.install({
  photon_media_event(json) {
    events.push(JSON.parse(json));
  },
});
const media = globalThis.photonMedia;
const eventsFor = (g) => events.filter((e) => e[0] === g).map((e) => e.slice(1));
const clearEvents = () => { events.length = 0; };
const settle = async () => { for (let i = 0; i < 20; i += 1) await tick(); };
/** Each `pc` answers one offer on `ws` and its peer connects (DTLS up), so a
 *  `transport_failed` for it is its own. */
const answered = async (ws, ...pcs) => {
  for (const pc of pcs) ws.receive({ type: "offer", pc, sdp: `v=0 first-${pc}` });
  await settle();
  for (const peer of peers) if (!peer.closed && peer.connectionState !== "connected") peer.setConnectionState("connected");
};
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

test("an answered offer still waits 15 s before repeating restart_ice on the same socket", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout", "setInterval"] });
  media.attach(JSON.stringify({ gen: 2, url: "wss://host/s" }));
  const ws = sockets.at(-1);
  ws.open();
  media.restartIce(2, "video");
  ws.receive({ type: "offer", pc: "video", sdp: "v=0 offer" });
  await settle();
  assert.ok(ws.sent.some((m) => m.type === "answer" && m.pc === "video"));
  // Every answer declares the host → client types this page handles (amendment 111).
  for (const answer of ws.sent.filter((m) => m.type === "answer")) {
    assert.deepEqual(answer.accepts, ["transport_failed"]);
  }
  media.restartIce(2, "video");
  assert.equal(ws.restarts("video"), 1, "at least 15 s between restart_ice on the same socket");
  t.mock.timers.tick(14999);
  assert.equal(ws.restarts("video"), 1);
  t.mock.timers.tick(1);
  assert.equal(ws.restarts("video"), 2);
  media.stop(2);
});

test("a request with no offer in time is sent again once after 15 s, if one is still wanted", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout", "setInterval"] });
  media.attach(JSON.stringify({ gen: 3, url: "wss://host/s" }));
  const ws = sockets.at(-1);
  ws.open();
  media.restartIce(3, "audio");
  t.mock.timers.tick(15000);
  assert.equal(ws.restarts("audio"), 1, "no request was waiting: nothing more is sent");
  media.restartIce(3, "audio");
  media.restartIce(3, "audio");
  media.restartIce(3, "audio");
  assert.equal(ws.restarts("audio"), 2);
  t.mock.timers.tick(14999);
  assert.equal(ws.restarts("audio"), 2);
  t.mock.timers.tick(1);
  assert.equal(ws.restarts("audio"), 3, "the waiting requests go as one after 15 s");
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
  assert.equal(next.restarts("video"), 1, "same socket waits 15 s even after answer");
  t.mock.timers.tick(15000);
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

test("an offer from before the request does not end its wait; a host error clears in-flight but keeps 15 s spacing", async (t) => {
  const { g, ws } = session(t);
  ws.receive({ type: "offer", pc: "video", sdp: "v=0 unasked" });
  media.restartIce(g, "video");
  await settle();
  media.restartIce(g, "video");
  assert.equal(ws.restarts("video"), 1);
  ws.receive({ type: "error", pc: "video", code: "x", message: "refused" });
  media.restartIce(g, "video");
  assert.equal(ws.restarts("video"), 1);
  t.mock.timers.tick(14999);
  assert.equal(ws.restarts("video"), 1);
  t.mock.timers.tick(1);
  assert.equal(ws.restarts("video"), 2);
});

test("a stopped session sends nothing and leaves no timer", (t) => {
  const { g, ws } = session(t);
  media.restartIce(g, "video");
  media.stop(g);
  media.restartIce(g, "video");
  t.mock.timers.tick(15000);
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

test("only connected standard-mapping pads are reported, with button values and axes", async () => {
  const { gamepadReport } = await import("./media.js");
  const pad = (over) => ({
    index: 0, id: "Xbox Wireless Controller", connected: true, mapping: "standard",
    buttons: Array.from({ length: 17 }, (_, i) => ({ value: i === 0 ? 1 : 0, pressed: i === 0 })),
    axes: [0.25, -1, 0, 0.75],
    ...over,
  });
  const report = gamepadReport([pad({}), null, pad({ index: 1, mapping: "" }), pad({ index: 2, connected: false })]);
  assert.equal(report.length, 1);
  assert.equal(report[0].index, 0);
  assert.equal(report[0].buttons[0], 1);
  assert.equal(report[0].buttons.length, 17);
  assert.deepEqual(report[0].axes, [0.25, -1, 0, 0.75]);
  // A button reported pressed with no value counts as 1.
  assert.equal(gamepadReport([pad({ buttons: [{ pressed: true }] })])[0].buttons[0], 1);
  assert.deepEqual(gamepadReport(undefined), []);
});

test("a pad with no standard layout is named once in the console, not on every poll", async () => {
  const { gamepadReport } = await import("./media.js");
  const warned = [];
  const warn = console.warn;
  console.warn = (...args) => warned.push(args.join(" "));
  try {
    const odd = { index: 0, id: "Generic USB Joystick", connected: true, mapping: "", buttons: [], axes: [] };
    gamepadReport([odd]);
    gamepadReport([odd]);
  } finally {
    console.warn = warn;
  }
  assert.equal(warned.filter((line) => line.includes("Generic USB Joystick")).length, 1);
});

test("full screen is asked of the page's root, and left when the page is already in it", async () => {
  const { toggleFullscreen } = await import("./media.js");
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

test("video transport_failed (pc absent or video, any reason) cancels restarts, logs once, and emits transport-failed", async (t) => {
  const { g, ws } = session(t);
  await answered(ws, "video");
  const warned = [];
  const warn = console.warn;
  console.warn = (...args) => warned.push(args.join(" "));
  t.after(() => { console.warn = warn; });

  media.restartIce(g, "video");
  media.restartIce(g, "video");
  assert.equal(ws.restarts("video"), 1);
  clearEvents();

  // pc omitted defaults to video; unknown reason is accepted.
  ws.receive({ type: "transport_failed", reason: "custom_reason" });
  assert.deepEqual(eventsFor(g), [["transport-failed", "video"]]);
  assert.equal(warned.filter((line) => line.includes("transport_failed")).length, 1);

  // Waiting/repeated restart_ice is cancelled and no further restart_ice is sent.
  media.restartIce(g, "video");
  t.mock.timers.tick(30000);
  assert.equal(ws.restarts("video"), 1);

  // Duplicate transport_failed does not re-emit or log again.
  ws.receive({ type: "transport_failed", pc: "video", reason: "ice_failed" });
  assert.deepEqual(eventsFor(g), [["transport-failed", "video"]]);
  assert.equal(warned.filter((line) => line.includes("transport_failed")).length, 1);
});

test("audio transport_failed cancels audio restarts and waits 3 s of no input before rebuilding", async (t) => {
  const { g, ws } = session(t);
  await answered(ws, "audio");
  const warned = [];
  const warn = console.warn;
  console.warn = (...args) => warned.push(args.join(" "));
  t.after(() => { console.warn = warn; });

  media.restartIce(g, "audio");
  media.restartIce(g, "audio");
  assert.equal(ws.restarts("audio"), 1);
  clearEvents();

  ws.receive({ type: "transport_failed", pc: "audio", reason: "ice_failed" });
  assert.deepEqual(eventsFor(g), [], "does not rebuild immediately");
  assert.equal(warned.filter((line) => line.includes("transport_failed")).length, 1);

  // Further audio restarts are suppressed immediately.
  media.restartIce(g, "audio");
  t.mock.timers.tick(2999);
  assert.deepEqual(eventsFor(g), [], "still waiting just before 3 s idle");
  t.mock.timers.tick(1);
  assert.deepEqual(eventsFor(g), [["transport-failed", "audio"]]);

  t.mock.timers.tick(20000);
  assert.equal(ws.restarts("audio"), 1, "cancelled audio restart never fires");
});

test("audio transport_failed delays while input arrives and caps wait at 10 s", async (t) => {
  const { g, ws } = session(t);
  await answered(ws, "audio");
  clearEvents();

  // Case 1: input at 2 s pushes the 3 s idle rebuild out to 5 s.
  ws.receive({ type: "transport_failed", pc: "audio" });
  t.mock.timers.tick(2000);
  media.input(g, '{"t":"key"}');
  t.mock.timers.tick(2999);
  assert.deepEqual(eventsFor(g), [], "idle timer reset by input");
  t.mock.timers.tick(1);
  assert.deepEqual(eventsFor(g), [["transport-failed", "audio"]]);

  // Rebuild clears state; test continuous input hitting the 10 s cap.
  media.reattach(JSON.stringify({ gen: g, url: "wss://host/s2", offers: { video: true, audio: true }, rebuild: true }));
  const next = sockets.at(-1);
  next.open();
  await answered(next, "audio");
  clearEvents();

  next.receive({ type: "transport_failed", pc: "audio" });
  for (let i = 0; i < 4; i += 1) {
    t.mock.timers.tick(2000);
    media.input(g, '{"t":"mouse"}');
  }
  t.mock.timers.tick(1999);
  assert.deepEqual(eventsFor(g), [], "not yet at 10 s cap");
  t.mock.timers.tick(1);
  assert.deepEqual(eventsFor(g), [["transport-failed", "audio"]], "rebuilds at 10 s max wait");
});

test("offers are dropped for a pc being replaced or while a rebuild is under way, then answered after rebuild", async (t) => {
  const { g, ws } = session(t);
  await answered(ws, "video");
  const before = ws.sent.filter((m) => m.type === "answer").length;

  // In-flight offer when video transport_failed arrives must not be answered.
  ws.receive({ type: "offer", pc: "video", sdp: "v=0 inflight", offer_seq: 1 });
  ws.receive({ type: "transport_failed", pc: "video", reason: "ice_failed" });
  // Follow-up offers on the old socket (for video or audio) are also dropped.
  ws.receive({ type: "offer", pc: "video", sdp: "v=0 after-tf", offer_seq: 2 });
  ws.receive({ type: "offer", pc: "audio", sdp: "v=0 audio-after-tf", offer_seq: 1 });
  await settle();
  assert.equal(ws.sent.filter((m) => m.type === "answer").length, before);

  // After rebuild opens the replacement socket, offers are answered again.
  media.reattach(JSON.stringify({ gen: g, url: "wss://host/s-rebuilt", offers: { video: true, audio: true }, rebuild: true }));
  const next = sockets.at(-1);
  next.open();
  next.receive({ type: "offer", pc: "video", sdp: "v=0 fresh", offer_seq: 3 });
  await settle();
  const answers = next.sent.filter((m) => m.type === "answer");
  assert.deepEqual(answers, [{ type: "answer", pc: "video", sdp: "answer to v=0 fresh", offer_seq: 3, accepts: ["transport_failed"] }]);
});

test("audio transport_failed drops audio offers immediately while letting video finish until rebuild starts", async (t) => {
  const { g, ws } = session(t);
  await answered(ws, "audio");
  ws.sent.length = 0;
  ws.receive({ type: "transport_failed", pc: "audio" });
  ws.receive({ type: "offer", pc: "audio", sdp: "v=0 dead-audio", offer_seq: 2 });
  ws.receive({ type: "offer", pc: "video", sdp: "v=0 live-video", offer_seq: 4 });
  await settle();
  assert.deepEqual(
    ws.sent.filter((m) => m.type === "answer"),
    [{ type: "answer", pc: "video", sdp: "answer to v=0 live-video", offer_seq: 4, accepts: ["transport_failed"] }],
  );

  // Once the 3 s idle wait expires and rebuild starts, video offers are dropped too.
  t.mock.timers.tick(3000);
  ws.receive({ type: "offer", pc: "video", sdp: "v=0 late-video", offer_seq: 5 });
  await settle();
  assert.equal(ws.sent.filter((m) => m.type === "answer").length, 1);
});

test("offer_seq is echoed only when it is a positive integer, and every answer declares accepts", async (t) => {
  const { ws } = session(t);
  ws.receive({ type: "offer", pc: "video", sdp: "v=0 seq", offer_seq: 7 });
  await settle();
  ws.receive({ type: "offer", pc: "video", sdp: "v=0 none" });
  await settle();
  ws.receive({ type: "offer", pc: "video", sdp: "v=0 zero", offer_seq: 0 });
  await settle();
  ws.receive({ type: "offer", pc: "video", sdp: "v=0 neg", offer_seq: -2 });
  await settle();
  ws.receive({ type: "offer", pc: "video", sdp: "v=0 float", offer_seq: 1.5 });
  await settle();
  ws.receive({ type: "offer", pc: "video", sdp: "v=0 str", offer_seq: "7" });
  await settle();

  const answers = ws.sent.filter((m) => m.type === "answer");
  assert.equal(answers.length, 6);
  assert.deepEqual(answers[0], {
    type: "answer", pc: "video", sdp: "answer to v=0 seq", offer_seq: 7, accepts: ["transport_failed"],
  });
  for (let i = 1; i < answers.length; i += 1) {
    assert.equal("offer_seq" in answers[i], false, `answer ${i} must omit offer_seq`);
    assert.deepEqual(answers[i].accepts, ["transport_failed"], `answer ${i} declares accepts`);
  }
  assert.deepEqual(Object.keys(answers[0]).sort(), ["accepts", "offer_seq", "pc", "sdp", "type"]);
});

test("at most one unanswered restart_ice per pc per socket even when answering crosses 15 s", async (t) => {
  const { g, ws } = session(t);
  let releaseOffer;
  const Orig = globalThis.RTCPeerConnection;
  globalThis.RTCPeerConnection = class extends Orig {
    async setRemoteDescription(offer) {
      this.remote = offer.sdp;
      await new Promise((resolve) => { releaseOffer = resolve; });
    }
  };
  t.after(() => { globalThis.RTCPeerConnection = Orig; });

  media.restartIce(g, "video");
  assert.equal(ws.restarts("video"), 1);
  ws.receive({ type: "offer", pc: "video", sdp: "v=0 slow" });
  await tick();
  media.restartIce(g, "video");
  t.mock.timers.tick(15000);
  assert.equal(ws.restarts("video"), 1, "still answering the first offer: no second restart_ice yet");

  releaseOffer();
  await settle();
  assert.equal(ws.restarts("video"), 2, "once answered after 15 s, the queued restart_ice goes");
});

test("video transport_failed during audio idle wait rebuilds immediately without a duplicate audio emit", async (t) => {
  const { g, ws } = session(t);
  await answered(ws, "video", "audio");
  clearEvents();
  ws.receive({ type: "transport_failed", pc: "audio" });
  t.mock.timers.tick(1000);
  ws.receive({ type: "transport_failed", pc: "video" });
  assert.deepEqual(eventsFor(g), [["transport-failed", "video"]]);
  t.mock.timers.tick(15000);
  assert.deepEqual(eventsFor(g), [["transport-failed", "video"]], "audio wait timer was cancelled");
});

test("after a rebuild, transport_failed before DTLS on the new peer is ignored; after DTLS it rebuilds", async (t) => {
  const { g, ws } = session(t);
  await answered(ws, "video");
  ws.receive({ type: "transport_failed", pc: "video" });
  media.reattach(JSON.stringify({ gen: g, url: "wss://host/s-rebuilt", offers: { video: true, audio: true }, rebuild: true }));
  const next = sockets.at(-1);
  next.open();
  clearEvents();
  // The loop case: the rebuilt peer's restart_ice gets a report about the replaced transport
  // with its offer. It is ignored and the offer answered.
  next.receive({ type: "transport_failed", pc: "video" });
  next.receive({ type: "offer", pc: "video", sdp: "v=0 rebuilt", offer_seq: 9 });
  await settle();
  assert.deepEqual(
    next.sent.filter((m) => m.type === "answer"),
    [{ type: "answer", pc: "video", sdp: "answer to v=0 rebuilt", offer_seq: 9, accepts: ["transport_failed"] }],
  );
  // After the answer but before DTLS: still ignored, the attach completes.
  next.receive({ type: "transport_failed", pc: "video" });
  assert.deepEqual(eventsFor(g).filter((e) => e[0] === "transport-failed"), []);
  const rebuilt = peers.at(-1);
  rebuilt.setIceState("connected");
  rebuilt.setConnectionState("connected");
  assert.ok(eventsFor(g).some((e) => e[0] === "connected" && e[1] === "video"), "the rebuilt peer connects");
  assert.deepEqual(eventsFor(g).filter((e) => e[0] === "transport-failed"), [], "no second rebuild");
  // Once DTLS is up on this peer, a report is its own and rebuilds.
  next.receive({ type: "transport_failed", pc: "video" });
  assert.deepEqual(eventsFor(g).filter((e) => e[0] === "transport-failed"), [["transport-failed", "video"]]);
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
  };
  t.after(() => { globalThis.RTCPeerConnection = Orig; });
  ws.receive({ type: "offer", pc: "video", sdp: "v=0 slow" });
  ws.receive({ type: "offer", pc: "video", sdp: "v=0 stale", offer_seq: 2 });
  await tick();
  media.reattach(JSON.stringify({ gen: g, url: "wss://host/s-rebuilt", offers: { video: true, audio: true }, rebuild: true }));
  const next = sockets.at(-1);
  next.open();
  next.receive({ type: "offer", pc: "video", sdp: "v=0 fresh", offer_seq: 3 });
  for (const release of releases) release();
  await settle();
  const all = [...ws.sent, ...next.sent].filter((m) => m.type === "answer");
  assert.deepEqual(all.map((m) => m.sdp), ["answer to v=0 fresh"]);
});
