// node --test shells/photon-web/web/media.test.mjs — the media engine's signaling rules that need
// no browser: one `restart_ice` per peer connection at a time (accreleus/quasar#1774).
import { test } from "node:test";
import assert from "node:assert/strict";

const sockets = [];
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
  async setRemoteDescription(offer) { await tick(); this.remote = offer.sdp; }
  async createAnswer() { await tick(); return { type: "answer", sdp: `answer to ${this.remote}` }; }
  async setLocalDescription() { await tick(); }
  close() {}
}
globalThis.WebSocket = FakeSocket;
globalThis.RTCPeerConnection = FakePeer;
globalThis.location = { search: "", host: "test" };
globalThis.document = { getElementById: () => ({ style: {}, srcObject: null }) };

const engine = await import("./media.js");
engine.install({ photon_media_event() {} });
const media = globalThis.photonMedia;
const settle = async () => { for (let i = 0; i < 20; i += 1) await tick(); };
let gen = 100;
/** A session on an open socket; stopped when the test ends. */
function session(t, offers) {
  t.mock.timers.enable({ apis: ["setTimeout", "setInterval"] });
  const g = (gen += 1);
  media.attach(JSON.stringify({ gen: g, url: "wss://host/s", offers }));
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
