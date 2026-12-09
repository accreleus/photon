// node --test shells/photon-web/web/routes.test.mjs
import { test } from "node:test";
import assert from "node:assert/strict";
import { classicPath, playPath, loginPath, webToken, TOKEN_KEY, EXPIRES_KEY } from "./routes.js";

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
