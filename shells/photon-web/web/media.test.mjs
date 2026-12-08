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
class FakePeer {
  async setRemoteDescription() {}
  async createAnswer() { return { type: "answer", sdp: "v=0 answer" }; }
  async setLocalDescription() {}
  close() {}
}
globalThis.WebSocket = FakeSocket;
globalThis.RTCPeerConnection = FakePeer;
globalThis.location = { search: "", host: "test" };
globalThis.document = { getElementById: () => ({ style: {}, srcObject: null }) };

const engine = await import("./media.js");
engine.install({ photon_media_event() {} });
const media = globalThis.photonMedia;
const settle = () => new Promise((resolve) => setImmediate(resolve));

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
  t.mock.timers.tick(10000);
  assert.equal(ws.restarts("audio"), 1, "no request was waiting: nothing more is sent");
  media.restartIce(3, "audio");
  media.restartIce(3, "audio");
  media.restartIce(3, "audio");
  assert.equal(ws.restarts("audio"), 2);
  t.mock.timers.tick(10000);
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
  for (let i = 0; i < 10; i += 1) await settle();
  assert.equal(ws.sent.filter((m) => m.type === "answer").length, 1);
  media.stop(4);
});
