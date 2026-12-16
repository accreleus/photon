// node --test shells/photon-web/web/routes.test.mjs
import { test } from "node:test";
import assert from "node:assert/strict";
import {
  classicPath, playPath, loginPath, webToken, TOKEN_KEY, EXPIRES_KEY,
  webDeviceKey, clearProbeStamps, receiverCodecs, browserDecode, DEVICE_KEY,
} from "./routes.js";

test("each /play screen maps to its classic route", () => {
  assert.equal(classicPath("/play"), "/app");
  assert.equal(classicPath("/play/"), "/app");
  assert.equal(classicPath("/play/library"), "/app/library");
  assert.equal(classicPath("/play/game/2b1f-9a"), "/app/game/2b1f-9a");
  assert.equal(classicPath("/play/session/s-123"), "/app/session/s-123");
});

test("anything else goes to the classic home", () => {
  assert.equal(classicPath("/play/account"), "/app");
  assert.equal(classicPath("/play/game/a/b"), "/app");
  assert.equal(classicPath("/play/game/%2F..%2Fadmin"), "/app");
  assert.equal(classicPath("/playground"), "/app");
  assert.equal(classicPath("/admin"), "/app");
});

test("playPath inverts the mapped rows", () => {
  for (const p of ["/play", "/play/library", "/play/game/abc", "/play/session/xyz"]) {
    assert.equal(playPath(classicPath(p)), p);
  }
  assert.equal(playPath("/app/account"), "/play");
});

test("sign-in returns to the same /play address", () => {
  assert.equal(loginPath("/play/game/abc?x=1"), "/login?next=%2Fplay%2Fgame%2Fabc%3Fx%3D1");
});

function store(entries) {
  return { getItem: (k) => (k in entries ? entries[k] : null) };
}

test("the token comes from whichever store holds it, unexpired", () => {
  const now = Date.parse("2026-12-09T00:00:00Z");
  const live = { [TOKEN_KEY]: "t1", [EXPIRES_KEY]: "2026-12-10T00:00:00Z" };
  assert.equal(webToken([store(live), store({})], now), "t1");
  assert.equal(webToken([store({}), store(live)], now), "t1");
  assert.equal(webToken([store({}), store({})], now), null);
  const old = { [TOKEN_KEY]: "t0", [EXPIRES_KEY]: "2026-12-08T00:00:00Z" };
  assert.equal(webToken([store(old), store({})], now), null);
  assert.equal(webToken([store({ [TOKEN_KEY]: "t2" })], now), null);
});

test("a store that throws is skipped", () => {
  const broken = { getItem: () => { throw new Error("denied"); } };
  const live = { [TOKEN_KEY]: "t1", [EXPIRES_KEY]: "2999-01-01T00:00:00Z" };
  assert.equal(webToken([broken, store(live)], 0), "t1");
});

test("an expired or unparseable token in the first store does not shadow a valid token in the second", () => {
  const now = Date.parse("2026-12-09T00:00:00Z");
  const expired = { [TOKEN_KEY]: "old", [EXPIRES_KEY]: "2026-12-08T00:00:00Z" };
  const missingExpiry = { [TOKEN_KEY]: "no-exp" };
  const live = { [TOKEN_KEY]: "fresh", [EXPIRES_KEY]: "2026-12-10T00:00:00Z" };
  assert.equal(webToken([store(expired), store(live)], now), "fresh");
  assert.equal(webToken([store(missingExpiry), store(live)], now), "fresh");
});

/** A Storage stand-in: getItem, setItem, removeItem, key, length. */
function memoryStore(entries = {}) {
  const map = new Map(Object.entries(entries));
  return {
    getItem: (k) => (map.has(k) ? map.get(k) : null),
    setItem: (k, v) => map.set(k, String(v)),
    removeItem: (k) => map.delete(k),
    key: (i) => [...map.keys()][i] ?? null,
    get length() { return map.size; },
    keys: () => [...map.keys()],
  };
}

test("the web app's device key is read as it stores it, and refused when implausible", () => {
  assert.equal(DEVICE_KEY, "quasar_device_key");
  assert.equal(webDeviceKey(memoryStore({ quasar_device_key: "5b0f-key" })), "5b0f-key");
  assert.equal(webDeviceKey(memoryStore({})), null);
  assert.equal(webDeviceKey(memoryStore({ quasar_device_key: "  " })), null);
  assert.equal(webDeviceKey(memoryStore({ quasar_device_key: "x".repeat(129) })), null);
  assert.equal(webDeviceKey({ getItem() { throw new Error("denied"); } }), null);
});

test("clearing the probe stamps makes the web app post its full probe again on its next load", () => {
  const s = memoryStore({
    quasar_device_posted_v5: "{}",
    quasar_device_posted_v6: "{}",
    quasar_device_key: "k",
    "quasar.auth.token": "t",
  });
  assert.equal(clearProbeStamps(s), 2);
  assert.deepEqual(s.keys().sort(), ["quasar.auth.token", "quasar_device_key"]);
  assert.equal(clearProbeStamps(s), 0);
});

test("the codecs WebRTC receives here come from RTCRtpReceiver.getCapabilities", () => {
  const receiver = (mimes) => ({
    getCapabilities: (kind) => (kind === "video" ? { codecs: mimes.map((mimeType) => ({ mimeType })) } : null),
  });
  assert.deepEqual(receiverCodecs(receiver(["video/H264", "video/AV1", "video/rtx"])), { hevc: false, av1: true });
  assert.deepEqual(receiverCodecs(receiver(["video/H264", "video/H265"])), { hevc: true, av1: false });
  assert.deepEqual(receiverCodecs(undefined), { hevc: false, av1: false });
  assert.deepEqual(receiverCodecs({ getCapabilities() { throw new Error("no"); } }), { hevc: false, av1: false });
});

test("a listed codec counts only when MediaCapabilities calls it smooth and power-efficient", async () => {
  const receiver = { getCapabilities: () => ({ codecs: [{ mimeType: "video/H264" }, { mimeType: "video/AV1" }, { mimeType: "video/H265" }] }) };
  const asked = [];
  const mc = (answers) => ({
    decodingInfo: async (config) => {
      asked.push(config);
      return answers[`${config.video.contentType}@${config.video.height}`] ?? { supported: false };
    },
  });
  const hw = { supported: true, smooth: true, powerEfficient: true };
  const sw = { supported: true, smooth: true, powerEfficient: false };
  assert.deepEqual(
    await browserDecode(receiver, mc({ "video/av1@1080": hw, "video/h265@1080": sw, "video/h264@2160": hw })),
    { hevc: false, av1: true, maxHeight: 2160 },
  );
  assert.ok(asked.every((c) => c.type === "webrtc"));
  assert.deepEqual(await browserDecode(receiver, mc({})), { hevc: false, av1: false, maxHeight: 1080 });
  // Not listed by the receiver: not asked, not claimed.
  assert.deepEqual(
    await browserDecode({ getCapabilities: () => ({ codecs: [{ mimeType: "video/H264" }] }) }, mc({ "video/av1@1080": hw })),
    { hevc: false, av1: false, maxHeight: 1080 },
  );
  assert.deepEqual(await browserDecode(undefined, undefined), { hevc: false, av1: false, maxHeight: 1080 });
});
