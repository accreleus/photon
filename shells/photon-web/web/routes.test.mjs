// node --test shells/photon-web/web/routes.test.mjs
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import {
  classicPath, playPath, loginPath, dropWebToken, TOKEN_KEY, EXPIRES_KEY, USER_KEY,
  storedSignIn, signedIn, signInGoesOn, dropTabSignIn, signInForModule,
  chooseSignIn, followStoredSignIn, afterEndPath, revokeRequest, PLAY_ROOT,
  SIGNED_IN_AT_KEY, SIGNED_OUT_PREFIX, storedTime, endedByNote, signOutNote,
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

// #186: the game page has an address on /play, written from the route on screen
// (`Route::address` in photon's model/nav.rs) and the same as the web client's.
test("the routes photon writes to the address are the ones mapped here", () => {
  const nav = readFileSync(new URL("../../photon/src/model/nav.rs", import.meta.url), "utf8");
  assert.ok(nav.includes('Route::Library => "/library".to_owned()'));
  assert.ok(nav.includes('Route::Game(app_id) => format!("/game/{app_id}")'));
  const page = "/play/game/5e55a1b2-0000-4000-8000-000000000001";
  assert.equal(classicPath(page), page.replace("/play", "/app"));
  assert.equal(classicPath(`${page}/`), classicPath(page));
  assert.equal(loginPath(page), `/login?next=${encodeURIComponent(page)}`);
});

test("the bootstrap follows the address instead of the one it loaded at", () => {
  const bootstrap = readFileSync(new URL("./bootstrap.js", import.meta.url), "utf8");
  assert.match(bootstrap, /const here = \(\) => location\.pathname \+ location\.search;/);
  assert.match(bootstrap, /const classic = \(\) => classicPath\(location\.pathname\);/);
  assert.match(bootstrap, /addEventListener\("photon:moved", follow\)/);
  const page = readFileSync(new URL("../src/page.rs", import.meta.url), "utf8");
  assert.ok(page.includes('emit("photon:moved", "")'));
});

// The calls between the page and the model, which only a browser runs: what each does is tested
// where it lives (`model/address_tests.rs`, `tests/library_launch.rs`,
// `model/couch_tests.rs`); this holds that the page still makes them (#252 review).
test("the page hands the model its address, presses and pads", () => {
  const source = (name) => readFileSync(new URL(`../src/${name}.rs`, import.meta.url), "utf8")
    .replace(/\/\/.*$/gm, "");
  const body = (text, start) => {
    const from = text.indexOf(start);
    assert.notEqual(from, -1, start);
    const end = text.indexOf("\n    }\n", from);
    return text.slice(from, end === -1 ? undefined : end);
  };
  const live = source("live");
  const opened = body(live, "pub fn new(storage");
  assert.match(opened, /AddressBar::new\(&here\.address, here\.state\.as_deref\(\)\)/);
  assert.match(opened, /model\.start_at\(address\.place\(\)\.clone\(\)\)/);
  assert.match(opened, /page::on_moved\(/);
  assert.match(body(live, "fn render("), /self\.follow_address\(\);/);
  assert.match(body(live, "fn follow_address("), /page::write_entry\(write, &self\.address\)/);
  assert.match(body(live, "fn follow_browser("), /self\.model\.go_to_place\(&place\)/);
  assert.match(live.slice(live.indexOf("fn follow(wake")), /view\.follow_browser\(\)/);

  const start = source("lib");
  assert.match(start, /page::tell_presses\(\);/);
  const page = source("page");
  assert.match(page, /press_by_finger\(event\.pointer_type\(\) != "mouse"\)/);

  const input = source("input");
  assert.match(body(input, "fn reads_ui_pads("), /\btrue\b/);
  assert.match(body(input, "fn read_ui_pads("), /if !self\.window_key\.get\(\)/);
  assert.match(body(input, "fn home_enters_couch("), /\bfalse\b/);
  assert.match(input, /window_key: Cell::new\(false\)/);
  assert.match(input, /set_window_key\(crate::page::focused\(\)\)/);
});

test("sign-in returns to the same /play address", () => {
  assert.equal(loginPath("/play/game/abc?x=1"), "/login?next=%2Fplay%2Fgame%2Fabc%3Fx%3D1");
});

function store(entries) {
  return { getItem: (k) => (k in entries ? entries[k] : null) };
}

test("the token comes from whichever store holds it, unexpired", () => {
  const now = Date.parse("2026-12-09T00:00:00Z");
  const token = (stores) => chooseSignIn(stores, now)?.token ?? null;
  const live = { [TOKEN_KEY]: "t1", [EXPIRES_KEY]: "2026-12-10T00:00:00Z" };
  assert.equal(token([store(live), store({})]), "t1");
  assert.equal(token([store({}), store(live)]), "t1");
  assert.equal(token([store({}), store({})]), null);
  const old = { [TOKEN_KEY]: "t0", [EXPIRES_KEY]: "2026-12-08T00:00:00Z" };
  assert.equal(token([store(old), store({})]), null);
  assert.equal(token([store({ [TOKEN_KEY]: "t2" }), store({})]), null);
});

// #188: signing out of /play signs the React page out. The server half (the token is revoked) is
// `fake-quasar/tests/server.rs`; this is the storage half, as far as it goes without the React page.
test("the module only reads the shared keys, and a refusal clears a dead token from them", () => {
  // The React page's own keys.
  assert.deepEqual([TOKEN_KEY, EXPIRES_KEY, USER_KEY],
    ["quasar.auth.token", "quasar.auth.expires_at", "quasar.auth.user"]);
  // The module only reads them; what a sign-out or a refusal asks for is the bootstrap's to do
  // (`followStoredSignIn`, below).
  const seed = readFileSync(new URL("../src/seed.rs", import.meta.url), "utf8");
  assert.ok(seed.includes(`const TOKEN_KEY: &str = "${TOKEN_KEY}"`));
  assert.ok(seed.includes(`const EXPIRES_KEY: &str = "${EXPIRES_KEY}"`));
  assert.doesNotMatch(seed, /\.(set_item|remove_item|clear)\(/);
  // A /play load that is refused first (`photon:signed-out`) drops all three from the store its
  // sign-in is in, so the next load of either page is signed out, and keeps what is not the
  // sign-in.
  const now = Date.parse("2026-12-09T00:00:00Z");
  const signedIn = () => {
    const entries = new Map([[TOKEN_KEY, "t1"], [EXPIRES_KEY, "2026-12-10T00:00:00Z"],
      [USER_KEY, "{}"], [DEVICE_KEY, "d1"]]);
    return { entries, getItem: (k) => entries.get(k) ?? null, removeItem: (k) => { entries.delete(k); } };
  };
  const shared = signedIn();
  assert.equal(storedSignIn(shared, now).token, "t1");
  dropWebToken({ token: "t1", id: null, store: shared });
  assert.equal(storedSignIn(shared, now), null);
  assert.deepEqual([...shared.entries.keys()], [DEVICE_KEY]);
  // A store that refuses, and a page that started with no sign-in: nothing to do, nothing thrown.
  dropWebToken({ token: "t1", id: null, store: { getItem() { throw new Error("denied"); } } });
  dropWebToken(null);
});

/** A store as the web app fills it: a token, when it expires, and the user it is for. */
function account(token, id, expires = "2026-12-10T00:00:00Z") {
  const entries = new Map([[TOKEN_KEY, token], [EXPIRES_KEY, expires]]);
  if (id !== undefined) entries.set(USER_KEY, JSON.stringify({ id, email: `${id}@example.com` }));
  // What was written and removed since, in order.
  const log = [];
  return {
    entries,
    log,
    getItem: (k) => entries.get(k) ?? null,
    setItem: (k, v) => { log.push(["set", k, v]); entries.set(k, v); },
    removeItem: (k) => { log.push(["remove", k]); entries.delete(k); },
    clear: () => { log.push(["clear"]); entries.clear(); },
  };
}
const NOW = Date.parse("2026-12-09T00:00:00Z");

test("a stored sign-in is a usable token and the account it is for", () => {
  assert.deepEqual(storedSignIn(account("t1", "u1"), NOW), { token: "t1", id: "u1" });
  assert.deepEqual(storedSignIn(account("t1", 7), NOW), { token: "t1", id: "7" });
  // Whose it is cannot be told: no user, one without an id, or not the web app's JSON.
  assert.deepEqual(storedSignIn(account("t1"), NOW), { token: "t1", id: null });
  const odd = account("t1");
  for (const user of ["{}", '{"id":""}', "not json", "null"]) {
    odd.setItem(USER_KEY, user);
    assert.deepEqual(storedSignIn(odd, NOW), { token: "t1", id: null }, user);
  }
  // No usable token: no sign-in, whatever user is left there.
  assert.equal(storedSignIn(account("t1", "u1", "2026-12-08T00:00:00Z"), NOW), null);
  assert.equal(storedSignIn(account("", "u1"), NOW), null);
  assert.equal(storedSignIn({ getItem() { throw new Error("denied"); } }, NOW), null);
  // The page's own: the first store that holds one, and which store that is.
  const [shared, own] = [account("t1", "u1"), account("t2", "u2")];
  assert.equal(signedIn([shared, own], NOW).store, shared);
  assert.equal(signedIn([account("", "u1"), own], NOW).store, own);
  assert.equal(signedIn([account(""), account("")], NOW), null);
});

test("a page goes on with its own sign-in and with the same account's next one, and no other", () => {
  const started = { token: "t1", id: "u1" };
  const table = [
    ["the same token", { token: "t1", id: "u1" }, true],
    ["the same account signed in again", { token: "t2", id: "u1" }, true],
    ["another account", { token: "t2", id: "u2" }, false],
    ["a new token for nobody that can be told", { token: "t2", id: null }, false],
    ["none", null, false],
  ];
  for (const [name, stored, goesOn] of table) assert.equal(signInGoesOn(started, stored), goesOn, name);
  // The same token, read as another account's now: the page loaded between the token's write
  // and the user's and took the user before for its own. It ends.
  assert.equal(signInGoesOn(started, { token: "t1", id: "u2" }), false);
  assert.equal(signInGoesOn(started, { token: "t1", id: null }), true, "the user is not there yet");
  // A page that could not tell whose its own token was goes on with that token only.
  const unknown = { token: "t1", id: null };
  assert.equal(signInGoesOn(unknown, { token: "t1", id: null }), true);
  assert.equal(signInGoesOn(unknown, { token: "t2", id: null }), false);
});

const user = (id) => JSON.stringify({ id });
const LATER = "2026-12-11T00:00:00Z";
/** A sign-in's keys as /play removes them: the user last. */
const REMOVED = [TOKEN_KEY, EXPIRES_KEY, SIGNED_IN_AT_KEY, USER_KEY].map((key) => ["remove", key]);
const note = (id) => SIGNED_OUT_PREFIX + id;

/** An open page as the bootstrap keeps it: how it ended, and the module's read of its token
 *  (`seed.rs` `signed_in_store`: from the one store it was told, and only the chosen token). */
function page(shared, own = account("")) {
  const stores = [shared, own];
  const started = chooseSignIn(stores, NOW);
  const handed = signInForModule(started, stores, () => NOW);
  const seen = { ended: 0, end: null };
  const stored = followStoredSignIn(started, stores, (end) => {
    seen.ended += 1;
    seen.end = end;
  });
  // Another tab writes or removes a key of the shared store (empties it: `key` null), and
  // this page hears of it. Returns how often the page has ended by then.
  const write = (key, value) => {
    if (key === null) shared.clear();
    else if (value === null) shared.removeItem(key);
    else shared.setItem(key, value);
    stored.look({ key, newValue: value ?? null }, NOW);
    return seen.ended;
  };
  // The web app's own order: a sign-in is expiry, token, user; a sign-out removes the user last.
  const signsIn = (token, id) =>
    [[EXPIRES_KEY, LATER], [TOKEN_KEY, token], [USER_KEY, user(id)]].map(([key, value]) => write(key, value));
  const signsOut = () => [TOKEN_KEY, EXPIRES_KEY, USER_KEY].map((key) => write(key, null));
  const moduleToken = () => {
    if (!handed) return null;
    const token = (handed.store === "local" ? shared : own).getItem(TOKEN_KEY);
    return token && handed.chose(token) ? token : null;
  };
  return { stores, started, handed, stored, seen, write, signsIn, signsOut, moduleToken };
}
const goesTo = (open) => afterEndPath(open.seen.end, "/play/game/g1?q=made-up");

test("an open page reads the stored sign-in when the user's key is written, in every order", () => {
  // The web app's order. The same account signs in again: the page goes on.
  const again = page(account("t1", "u1"));
  assert.deepEqual(again.signsIn("t2", "u1"), [0, 0, 0]);
  // Another account signs in: the page ends with the user's write, goes to /play's root, and
  // its own token, the stored one no more, is to be revoked.
  const other = page(account("t1", "u1"));
  assert.deepEqual(other.signsIn("t2", "u2"), [0, 0, 1]);
  assert.deepEqual([other.seen.end.person, other.seen.end.stored.id, other.seen.end.revoke], ["u1", "u2", "t1"]);
  assert.equal(goesTo(other), PLAY_ROOT);
  // Any other order of the three writes: the same account never ends the page; another account
  // ends it once, at the user's write and at no other.
  const writes = (token, id) => [[TOKEN_KEY, token], [EXPIRES_KEY, LATER], [USER_KEY, user(id)]];
  for (const order of [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]]) {
    const same = page(account("t1", "u1"));
    for (const step of order) assert.equal(same.write(...writes("t2", "u1")[step]), 0, `${order}`);
    const next = page(account("t1", "u1"));
    const ended = order.map((step) => next.write(...writes("t2", "u2")[step]));
    assert.deepEqual(ended, order.map((_, at) => (at >= order.indexOf(2) ? 1 : 0)), `${order}`);
  }
  // A page that started with no sign-in has none to end.
  const none = page(account(""));
  assert.equal(none.started, null);
  assert.deepEqual(none.signsIn("t2", "u2"), [0, 0, 0]);
});

test("a token that is still stored is never revoked", () => {
  // The user's key says another account while the page's own token is still the stored one (the
  // page loaded between another account's token and user): the page ends, and revokes nothing.
  const open = page(account("t2", "u1"));
  assert.deepEqual([open.started.token, open.started.id], ["t2", "u1"]);
  assert.equal(open.write(USER_KEY, user("u2")), 1);
  assert.equal(open.seen.end.revoke, null);
  assert.equal(goesTo(open), PLAY_ROOT);
  // The stored sign-in has run out: the page ends when it is looked at again, and its token,
  // still in the store, is not revoked.
  const old = page(account("t1", "u1"));
  assert.equal(old.write(EXPIRES_KEY, "2026-12-08T00:00:00Z"), 0, "the expiry's key alone says nothing");
  old.stored.look({ key: null }, NOW);
  assert.equal(old.seen.ended, 1);
  assert.equal(old.seen.end.revoke, null);
  // The request itself: the token as the bearer, and sent although the page is going.
  assert.deepEqual(revokeRequest("t1"),
    ["/v1/auth/logout", { method: "POST", headers: { Authorization: "Bearer t1" }, keepalive: true }]);
  const bootstrap = readFileSync(new URL("./bootstrap.js", import.meta.url), "utf8");
  assert.ok(bootstrap.includes("if (end.revoke) {\n    try {\n      fetch(...revokeRequest(end.revoke)).catch(() => {});"));
  assert.equal(bootstrap.split("fetch(...revokeRequest(").length, 2);
});

test("a sign-out elsewhere ends the page with the user's removal", () => {
  const out = page(account("t1", "u1"));
  assert.deepEqual(out.signsOut(), [0, 0, 1]);
  assert.deepEqual([out.seen.end.stored, out.seen.end.revoke], [null, "t1"]);
  assert.equal(goesTo(out), "/login?next=%2Fplay");
  assert.equal(out.write(USER_KEY, user("u2")), 1, "once");
  // The store is emptied (`key` null).
  const cleared = page(account("t1", "u1"));
  assert.equal(cleared.write(null), 1);
  // A key that is not the sign-in's, and the expiry of the same token: nothing.
  const same = page(account("t1", "u1"));
  assert.equal(same.write(DEVICE_KEY, "d2"), 0);
  assert.equal(same.write(EXPIRES_KEY, "2026-12-12T00:00:00Z"), 0);
});

test("a sign-in half written ends nothing: the user's write brings the next event", () => {
  // The user's key is gone and the token is there: a sign-in is being written.
  for (const missing of [EXPIRES_KEY, USER_KEY]) {
    const open = page(account("t1", "u1"));
    assert.equal(open.write(missing, null), 0, `${missing} removed`);
    assert.equal(open.write(TOKEN_KEY, "t2"), 0);
    open.stored.look({ key: null }, NOW);
    assert.equal(open.seen.ended, 0, "looked at again, it waits");
    assert.equal(open.write(EXPIRES_KEY, LATER), 0);
    assert.equal(open.write(USER_KEY, user("u2")), 1, "the user's write settles it");
  }
  // The same, and the user that arrives is the page's own: it goes on.
  const again = page(account("t1", "u1"));
  again.write(USER_KEY, null);
  again.write(TOKEN_KEY, "t2");
  assert.equal(again.write(USER_KEY, user("u1")), 0);
  // The user is never written (the other tab went away half-way): the page waits, and the
  // module starts from no token but its own.
  const half = page(account("t1", "u1"));
  half.write(USER_KEY, null);
  half.write(TOKEN_KEY, "t2");
  half.stored.look({ key: null }, NOW);
  assert.equal(half.seen.ended, 0);
  assert.equal(half.moduleToken(), null);
});

test("the shared sign-in wins, and takes the tab's own copy away at every read", () => {
  // u1 signed in in this tab only; u2 then signed in with the shared store.
  const [shared, own] = [account("t2", "u2"), account("t1", "u1")];
  own.setItem(SIGNED_IN_AT_KEY, "1");
  own.log.length = 0;
  // The page loads: it starts as u2, and the tab's copy is gone, its time too.
  dropTabSignIn([shared, own], NOW);
  assert.deepEqual(own.log, REMOVED);
  assert.deepEqual([...own.entries.keys()], []);
  assert.equal(signedIn([shared, own], NOW).id, "u2");
  // u2 signs out, the page loads again: nobody is signed in.
  for (const key of [TOKEN_KEY, EXPIRES_KEY, USER_KEY]) shared.removeItem(key);
  dropTabSignIn([shared, own], NOW);
  assert.equal(signedIn([shared, own], NOW), null);
  // With no usable shared sign-in the tab's own stays, and what is not the sign-in always.
  const mine = account("t1", "u1");
  mine.setItem(DEVICE_KEY, "d1");
  dropTabSignIn([account("t0", "u2", "2026-12-08T00:00:00Z"), mine], NOW);
  assert.equal(signedIn([account(""), mine], NOW).id, "u1");
  dropTabSignIn([account("t2", "u2"), mine], NOW);
  assert.deepEqual([...mine.entries.keys()], [DEVICE_KEY]);

  // An open page on its own tab's sign-in. The shared store emptied, or a key that is not a
  // sign-in's: it goes on.
  const tab = page(account(""), account("t9", "u1"));
  assert.equal(tab.write(null), 0);
  assert.equal(tab.write(DEVICE_KEY, "d2"), 0);
  // The same account signs in with the shared store: the page goes on, and its tab's copy goes.
  assert.deepEqual(tab.signsIn("t3", "u1"), [0, 0, 0]);
  assert.equal(tab.stores[1].getItem(TOKEN_KEY), null);
  // That sign-in is signed out again: nobody is stored, and the page ends.
  assert.deepEqual(tab.signsOut(), [0, 0, 1]);
  assert.deepEqual([tab.seen.end.stored, tab.seen.end.revoke], [null, "t9"]);
  // Another account signs in with the shared store: the page ends with the user's write.
  const other = page(account(""), account("t9", "u1"));
  assert.deepEqual(other.signsIn("t2", "u2"), [0, 0, 1]);
  assert.equal(other.stores[1].getItem(TOKEN_KEY), null);
  assert.deepEqual([other.seen.end.stored.id, other.seen.end.revoke], ["u2", "t9"]);
  assert.equal(goesTo(other), PLAY_ROOT);
});

test("the sign-in is chosen once, at a load that becomes /play", () => {
  // Through the one function the bootstrap calls: u1 in the tab, u2 in the shared store, a
  // load, u2 signs out, a load: nobody is signed in.
  const [shared, own] = [account("t2", "u2"), account("t1", "u1")];
  assert.equal(chooseSignIn([shared, own], NOW).id, "u2");
  for (const key of [TOKEN_KEY, EXPIRES_KEY, USER_KEY]) shared.removeItem(key);
  assert.equal(chooseSignIn([shared, own], NOW), null);
  // The bootstrap calls it once: after the classic flag has decided, never in a fixture page,
  // and nothing else there reads a store for a sign-in.
  const bootstrap = readFileSync(new URL("./bootstrap.js", import.meta.url), "utf8");
  const chosen = "const startedWith = leaving || fixture ? null : chooseSignIn(authStores, Date.now());";
  assert.equal(bootstrap.split(chosen).length, 2);
  assert.ok(bootstrap.indexOf("if (checkClassicFlag(") < bootstrap.indexOf(chosen));
  assert.notEqual(bootstrap.indexOf("if (checkClassicFlag("), -1);
  assert.doesNotMatch(bootstrap, /\b(signedIn|dropTabSignIn|storedSignIn)\(/);
  assert.equal(bootstrap.split("chooseSignIn(").length, 2);
});

test("the module is told which store and whose sign-in, never the token", () => {
  const [shared, own] = [account("t1", "u1"), account("t9", "u2")];
  const first = signInForModule(chooseSignIn([shared, own], NOW), [shared, own], () => NOW);
  assert.deepEqual([first.store, first.id], ["local", "u1"]);
  const tab = [account(""), account("t9", "u2")];
  const handed = signInForModule(chooseSignIn(tab, NOW), tab, () => NOW);
  assert.deepEqual([handed.store, handed.id], ["session", "u2"]);
  assert.deepEqual(Object.keys(handed).sort(), ["chose", "id", "store"]);
  assert.equal(JSON.stringify(handed).includes("t9"), false);
  assert.equal(String(handed.chose).includes("t9"), false);
  assert.equal(Object.isFrozen(handed), true);
  assert.equal(signInForModule(null, tab), null);
  // It answers one question: is this token the one the bootstrap chose?
  assert.equal(handed.chose("t9"), true);
  for (const other of ["t1", "", null, undefined, "t9 "]) assert.equal(handed.chose(other), false);
  // The bootstrap hands it over before the module is loaded, and the module reads one store.
  const bootstrap = readFileSync(new URL("./bootstrap.js", import.meta.url), "utf8");
  const handedAt = bootstrap.indexOf("globalThis.photonSignIn = signInForModule(startedWith, authStores);");
  assert.notEqual(handedAt, -1);
  assert.ok(handedAt < bootstrap.indexOf("await glue.default("));
  const seed = readFileSync(new URL("../src/seed.rs", import.meta.url), "utf8");
  assert.ok(seed.includes('"photonSignIn"'));
  assert.equal(seed.includes("[window.local_storage(), window.session_storage()]"), false,
    "the module does not choose a store itself");
});

test("the module starts from the token the bootstrap chose, and from no other", () => {
  // u2 signs in elsewhere while the module downloads: expiry and token are written so far.
  const open = page(account("t1", "u1"));
  assert.equal(open.moduleToken(), "t1");
  assert.equal(open.write(EXPIRES_KEY, LATER), 0);
  assert.equal(open.write(TOKEN_KEY, "t2"), 0);
  // The module starts now: u2's token lies beside u1's id, and it does not start.
  assert.equal(open.moduleToken(), null);
  // The page ends as after a refusal. Nothing of u2's is removed, and the page does not go
  // by the user it reads at that moment: its address goes on to nobody.
  open.stores[0].log.length = 0;
  const end = open.stored.refused(NOW);
  assert.deepEqual(open.stores[0].log, []);
  assert.equal(end.revoke, null);
  assert.equal(afterEndPath(end, "/play/game/g1?q=made-up"), PLAY_ROOT);
  // At every step the page's account and its token are one sign-in's.
  // The same account signing in again is no other: the module still starts from its own
  // token only, and the page's next load takes the new one.
  const again = page(account("t1", "u1"));
  again.write(TOKEN_KEY, "t3");
  assert.equal(again.moduleToken(), null);
  // A page on its own tab's sign-in, and u2 signs in with the shared store before the module
  // reads: the shared one wins at the module's read as at every other, and it does not start.
  const tab = page(account(""), account("t9", "u1"));
  for (const [key, value] of [[EXPIRES_KEY, LATER], [TOKEN_KEY, "t2"], [USER_KEY, user("u2")]]) {
    tab.stores[0].setItem(key, value);
  }
  assert.equal(tab.moduleToken(), null);
  // Read in `seed.rs`: the token comes from the store that was handed over, and is used only
  // when the bootstrap says it is the chosen one.
  const seed = readFileSync(new URL("../src/seed.rs", import.meta.url), "utf8");
  assert.match(seed, /let chosen = chose\s*\.call1\(&JsValue::NULL, &JsValue::from_str\(&token\)\)/);
  assert.ok(seed.includes("chosen.then_some((token, expires))"));
  assert.equal(seed.split("get_item(TOKEN_KEY)").length, 2, "the token is read in one place");
  // The listener stands before the module reads, and one comparison follows its start.
  const bootstrap = readFileSync(new URL("./bootstrap.js", import.meta.url), "utf8");
  const at = (text) => {
    assert.equal(bootstrap.split(text).length, 2, text);
    return bootstrap.indexOf(text);
  };
  const started = at("await glue.default({ module_or_path: module });");
  assert.ok(at('addEventListener("storage", (event) => stored.look(event, Date.now()));') < started);
  assert.ok(started < at("    stored.look({ key: null }, Date.now());\n"));
  at('if (document.visibilityState === "visible") stored.look({ key: null }, Date.now());');
  // The record a reload rejoins from names the account the page is signed in to, which the
  // module follows itself (`sign_in.rs`), and no store's.
  const live = readFileSync(new URL("../src/live.rs", import.meta.url), "utf8");
  assert.ok(live.includes("page::note_playing(kept, self.followed.account());"));
  // And the rejoin itself is for that account only, whoever signs in on the page.
  assert.ok(live.includes(`            model.resume_after_reload(session, app, left);
            // For the account whose page played it, which the record named, and for no other.
            model.rejoin_only_as(crate::seed::web_account_id());`));
  const pageRs = readFileSync(new URL("../src/page.rs", import.meta.url), "utf8");
  const record = pageRs.slice(pageRs.indexOf("pub fn note_playing("), pageRs.indexOf("pub fn keep_through_reload("));
  assert.ok(record.includes('"w": account'));
  assert.equal(record.includes("seed::"), false);
});

test("a sign-in made inside the page is the page's own, and no stored sign-in ends it", () => {
  // u1 signs out inside the page, which started on the shared sign-in.
  const open = page(account("t1", "u1"));
  open.stored.signedOutInside(NOW);
  // The page stays with its form, and the stored sign-in no longer decides about it.
  open.stored.look({ key: null }, NOW);
  assert.equal(open.write(USER_KEY, user("kim")), 0);
  // u2 signs in on the page's form, and plays.
  open.stored.signedInInside("u2");
  // u2 then signs in on a classic page in another tab: nothing ends, at any write.
  assert.deepEqual(open.signsIn("t2", "u2"), [0, 0, 0]);
  // Nor when that tab signs in as a third account, signs out, or the store is emptied.
  assert.equal(open.write(USER_KEY, user("kim")), 0);
  assert.deepEqual(open.signsOut(), [0, 0, 0]);
  assert.equal(open.write(null), 0);
  open.stored.look({ key: null }, NOW);
  assert.equal(open.seen.ended, 0);
  // The same where the stored sign-in was still u1's when u2 signed in (the stored one
  // could not be restored): a classic page that removes u1's dead token ends nothing.
  const kept = page(account("t1", "u1"));
  kept.stored.signedInInside("u2");
  assert.deepEqual(kept.signsOut(), [0, 0, 0]);
  assert.equal(kept.write(null), 0);
  // And a refusal of u2's token is not about the stored sign-in: that one stays.
  const refused = page(account("t1", "u1"));
  refused.stored.signedInInside("u2");
  refused.stores[0].log.length = 0;
  assert.equal(afterEndPath(refused.stored.refused(NOW), "/play/library"), PLAY_ROOT);
  assert.deepEqual(refused.stores[0].log, []);
  // The bootstrap passes on what the module says.
  const bootstrap = readFileSync(new URL("./bootstrap.js", import.meta.url), "utf8");
  assert.ok(bootstrap.includes(`document.addEventListener("photon:sign-in", (event) => {
  if (event.detail) stored.signedInInside(String(event.detail));
  else stored.signedOutInside(Date.now());
});`));
});

test("the two times: a missing or unreadable one counts as nothing", () => {
  for (const [text, time] of [["1780000000000", 1780000000000], [" 12 ", 12], [null, 0], [undefined, 0],
    ["", 0], ["abc", 0], ["NaN", 0], ["Infinity", 0], [12, 0], ["1e3", 1000]]) {
    assert.equal(storedTime(text), time, String(text));
  }
  // A note ends a tab-only sign-in that is not later than it; no note, or one that cannot be
  // read, ends none.
  const ends = [
    ["2000", "1000", true], ["1000", "1000", true], ["999", "1000", false],
    ["2000", null, true, "a missing time with a note"], [null, null, false, "without a note"],
    ["0", null, false], ["abc", "1000", false], ["abc", null, false], ["2000", "abc", true],
  ];
  for (const [left, at, ended] of ends) assert.equal(endedByNote(left, at), ended, `${left} ${at}`);
  // The note a sign-out leaves: now; past the note that is there; and not before this tab's own
  // sign-in, where the clock was set back a minute between that sign-in and the sign-out.
  assert.equal(signOutNote(5000, null, null), 5000);
  assert.equal(signOutNote(5000, "7000", null), 7001);
  const signedInAt = 1780000060000;
  const left = signOutNote(signedInAt - 60_000, null, String(signedInAt));
  assert.equal(left, signedInAt);
  assert.equal(endedByNote(String(left), String(signedInAt)), true, "it ends the copy it is for");
  // Nothing that cannot be read is written on.
  for (const odd of ["abc", "", "NaN", undefined]) {
    assert.equal(signOutNote(5000, odd, odd), 5000);
    assert.equal(Number.isFinite(signOutNote(5000, odd, "6000")), true);
  }
});

/** A tab's own sign-in made at `at`, and the shared store with the notes `notes` (id: time). */
function tabOnly(at, notes = {}) {
  const [shared, own] = [account(""), account("t9", "u1")];
  if (at !== null) own.setItem(SIGNED_IN_AT_KEY, String(at));
  for (const [id, time] of Object.entries(notes)) shared.setItem(note(id), String(time));
  own.log.length = 0;
  shared.log.length = 0;
  return [shared, own];
}

test("a tab's own sign-in that its account's sign-out note has ended is dropped at every read", () => {
  // The note is later than the sign-in's time: the sign-in is dropped, and
  // nothing is asked of the server with it: the bootstrap leaves for the sign-in page, and the
  // module is not started.
  const old = tabOnly(1000, { u1: 2000 });
  assert.equal(chooseSignIn(old, NOW), null);
  assert.deepEqual(old[1].log, REMOVED);
  const gone = page(...tabOnly(1000, { u1: 2000 }));
  assert.deepEqual([gone.started, gone.handed, gone.moduleToken()], [null, null, null]);
  const bootstrap = readFileSync(new URL("./bootstrap.js", import.meta.url), "utf8");
  assert.ok(bootstrap.includes("if (!startedWith) leave(loginPath(here()));"));
  assert.ok(bootstrap.includes("\nif (!leaving) boot();"));
  // The same account signed in again after the note: that sign-in stays.
  assert.equal(chooseSignIn(tabOnly(3000, { u1: 2000 }), NOW).token, "t9");
  // A missing time with a note ends it; without a note it stays.
  assert.equal(chooseSignIn(tabOnly(null, { u1: 2000 }), NOW), null);
  assert.equal(chooseSignIn(tabOnly(null), NOW).token, "t9");
  // Another account's note changes nothing, nor one that says nothing.
  assert.equal(chooseSignIn(tabOnly(1000, { u2: 2000 }), NOW).token, "t9");
  assert.equal(chooseSignIn(tabOnly(1000, { u1: 0 }), NOW).token, "t9");
  assert.equal(chooseSignIn(tabOnly(1000, { u1: "abc" }), NOW).token, "t9");
  // The shared store is not checked: its sign-in stays whatever the note says.
  const shared = account("t1", "u1");
  shared.setItem(note("u1"), String(NOW + 1000));
  assert.equal(chooseSignIn([shared, account("")], NOW).token, "t1");
  // A store that throws for the note: the sign-in stays, and nothing is thrown.
  const deaf = { getItem() { throw new Error("denied"); } };
  assert.equal(chooseSignIn([deaf, tabOnly(1000)[1]], NOW).token, "t9");
  // One that throws for the removal: the sign-in is not used all the same.
  const stuck = tabOnly(1000, { u1: 2000 });
  stuck[1].removeItem = () => { throw new Error("denied"); };
  assert.equal(chooseSignIn(stuck, NOW), null);
  // The module's own read: the note arrives after the bootstrap chose, and the module does not
  // start; the copy is gone.
  const late = page(...tabOnly(1000));
  assert.equal(late.moduleToken(), "t9");
  late.stores[0].setItem(note("u1"), "2000");
  assert.equal(late.moduleToken(), null);
  assert.equal(late.stores[1].getItem(TOKEN_KEY), null);
  // And every later compare: the page is looked at again, and ends.
  const open = page(...tabOnly(1000));
  open.stores[0].setItem(note("u1"), "2000");
  open.stored.look({ key: null }, NOW);
  assert.deepEqual([open.seen.ended, open.seen.end.stored, open.seen.end.revoke], [1, null, "t9"]);
});

test("an open page hears its account's sign-out note, and no other's", () => {
  // A page on its own tab's sign-in, which no removal in the shared store reaches.
  const tab = page(...tabOnly(1000));
  assert.equal(tab.write(note("u2"), "2000"), 0, "another account's");
  assert.equal(tab.write(note("u1"), "abc"), 0, "one that says nothing");
  assert.equal(tab.write(note("u1"), null), 0);
  assert.equal(tab.write(note("u1"), "900"), 0, "signed in after it: its own token is still stored");
  assert.equal(tab.write(note("u1"), "2000"), 1);
  assert.deepEqual(tab.stores[1].log, REMOVED);
  assert.deepEqual([tab.seen.end.stored, tab.seen.end.revoke], [null, "t9"]);
  assert.equal(goesTo(tab), "/login?next=%2Fplay");
  assert.equal(tab.write(note("u1"), "3000"), 1, "once");
  // A page on the shared sign-in: its own token is still the stored one, and it goes on.
  const shared = page(account("t1", "u1"));
  assert.equal(shared.write(note("u1"), "2000"), 0);
  // The same account signed in again elsewhere meanwhile, and the page went on with its own
  // token: the note ends it, and it comes back at the same address, as the same account.
  assert.deepEqual(shared.signsIn("t3", "u1"), [0, 0, 0]);
  assert.equal(shared.write(note("u1"), "3000"), 1);
  assert.deepEqual([shared.seen.end.stored.token, shared.seen.end.revoke], ["t3", "t1"]);
  assert.equal(goesTo(shared), "/play/game/g1?q=made-up");
  // A sign-in made inside the page: the person is the new one. The earlier account's note says
  // nothing to it, the new one's ends it; its token is the module's, not the bootstrap's.
  const inside = page(account("t1", "u1"));
  inside.stored.signedOutInside(NOW);
  assert.equal(inside.write(note("u1"), String(NOW + 5)), 0, "a page that holds nobody");
  inside.stored.signedInInside("u2");
  assert.equal(inside.write(note("u1"), String(NOW + 6)), 0);
  assert.equal(inside.write(note("u2"), "abc"), 0);
  assert.equal(inside.write(note("u2"), String(NOW + 7)), 1);
  assert.deepEqual([inside.seen.end.person, inside.seen.end.stored, inside.seen.end.revoke], ["u2", null, null]);
});

test("a sign-out inside the page removes the person's stored sign-in, the user last, then leaves the note", () => {
  // The page runs on the shared sign-in, and the person signs out in it.
  const shared = account("t1", "u1");
  const open = page(shared);
  open.stored.signedOutInside(NOW);
  assert.deepEqual(shared.log, [...REMOVED, ["set", note("u1"), String(NOW)]]);
  assert.equal(open.seen.ended, 0, "the page stays, with its form");
  // Once: a second word of it, with nobody signed in, changes nothing.
  open.stored.signedOutInside(NOW + 10);
  assert.equal(shared.log.length, 5);
  // On its own tab's sign-in, made at a time the clock is now a minute behind: the keys go from
  // the tab's store, and the note is not earlier than that sign-in, so it ends every copy of it.
  const [others, own] = tabOnly(NOW + 60_000);
  page(others, own).stored.signedOutInside(NOW);
  assert.deepEqual(own.log, REMOVED);
  assert.deepEqual(others.log, [["set", note("u1"), String(NOW + 60_000)]]);
  // A later note is there already (the clock was set back): the new one is past it.
  const again = account("t1", "u1");
  again.setItem(note("u1"), String(NOW + 500));
  again.log.length = 0;
  page(again).stored.signedOutInside(NOW);
  assert.deepEqual(again.log, [...REMOVED, ["set", note("u1"), String(NOW + 501)]]);
  // One that cannot be read is not written on.
  const [odd, tab] = tabOnly("abc", { u1: "abc" });
  page(odd, tab).stored.signedOutInside(NOW);
  assert.deepEqual(odd.log, [["set", note("u1"), String(NOW)]]);
  // The person's sign-in in the other store goes too: the same account signed in again with the
  // shared store while this page went on with its own token.
  const both = page(account(""), account("t9", "u1"));
  both.signsIn("t3", "u1");
  both.stores[0].log.length = 0;
  both.stored.signedOutInside(NOW);
  assert.deepEqual(both.stores[0].log, [...REMOVED, ["set", note("u1"), String(NOW)]]);
  // A sign-in made inside the page is in no store. Its sign-out names its account, and another
  // account's stored sign-in is not theirs to end.
  const inside = page(account("t1", "u1"));
  inside.stored.signedOutInside(NOW);
  inside.stored.signedInInside("u2");
  inside.signsIn("t4", "kim");
  inside.stores[0].log.length = 0;
  inside.stored.signedOutInside(NOW);
  assert.deepEqual(inside.stores[0].log, [["set", note("u2"), String(NOW)]]);
  assert.equal(inside.stores[0].getItem(TOKEN_KEY), "t4");
  // A page that could not tell whose its sign-in was has no note to leave.
  const unknown = account("t1");
  page(unknown).stored.signedOutInside(NOW);
  assert.deepEqual(unknown.log, REMOVED);
  // A store that refuses the note: the sign-out stands, and nothing is thrown.
  const full = account("t1", "u1");
  const closed = page(full);
  full.setItem = () => { throw new Error("quota"); };
  closed.stored.signedOutInside(NOW);
  assert.equal(full.getItem(TOKEN_KEY), null);
});

test("a sign-out is told at the press, before the server is asked, and once", () => {
  // The model calls the shell's hook before it queues the revoke, and not while a stream is
  // live, where core refuses the sign-out.
  const model = readFileSync(new URL("../../photon/src/model/mod.rs", import.meta.url), "utf8");
  const from = model.indexOf("    pub fn sign_out(&mut self) {");
  const body = model.slice(from, model.indexOf("\n    }\n", from));
  assert.notEqual(from, -1);
  const judged = body.indexOf("let streaming = self.session_shown(&runtime.snapshot().state).is_some();");
  const told = body.indexOf("self.tell_sign_out(self.open_server_url());");
  assert.notEqual(judged, -1);
  assert.notEqual(told, -1);
  // By what the model shows, and so before it forgets what it showed.
  assert.ok(judged < told);
  assert.ok(told < body.indexOf("self.reset_loading_at_sign_out();"));
  assert.ok(told < body.indexOf("runtime.sign_out("));
  assert.ok(told < body.indexOf("storage.begin_sign_out("));
  // The page's hook sends the sign-out to the bootstrap there and then, for its own server
  // and for no other.
  const live = readFileSync(new URL("../src/live.rs", import.meta.url), "utf8");
  assert.ok(live.includes(`            model.on_sign_out(move |server| {
                if !quasar_client_core::server_url::same_origin(server, &own) {
                    return;
                }
                pressed.set(true);
                page::sign_in_changed(&crate::sign_in::Told::SignedOut);
            });`));
  assert.ok(live.includes(`        if self.sign_out_pressed.take() {
            self.followed.signing_out();
        }`));
  // And the page's form starts empty after a sign-out, the address included.
  assert.equal(live.split("        model.forget_email_at_sign_out();\n").length, 2);
  // The sign-out the bootstrap hears later, when the server has answered, changes nothing: the
  // same account may have signed in again by then, and no later note may stand over that.
  const shared = account("t1", "u1");
  const open = page(shared);
  open.stored.signedOutInside(NOW);
  assert.deepEqual(shared.log, [...REMOVED, ["set", note("u1"), String(NOW)]]);
  // The same account signs in again in another tab, in that tab's own store.
  const next = tabOnly(NOW + 1000);
  next[0].setItem(note("u1"), String(NOW));
  assert.equal(chooseSignIn(next, NOW + 2000).token, "t9");
  // The late word of the first sign-out: no write at all.
  shared.log.length = 0;
  open.stored.signedOutInside(NOW + 30_000);
  assert.deepEqual(shared.log, []);
});

test("a stored sign-in whose account could not be read is followed for the account the module names", () => {
  // The stored user has no readable id as the page loads.
  const open = page(account("t1"));
  assert.equal(open.started.id, null);
  // The module starts from that token and says who it is for: the page goes on following.
  open.stored.signedInInside("u1");
  // The same account signs in again elsewhere: it goes on. (A page that held nobody would end.)
  assert.deepEqual(open.signsIn("t2", "u1"), [0, 0, 0]);
  // Another account: it ends, as a page that knew its account from the start.
  assert.deepEqual(open.signsIn("t3", "u2"), [0, 0, 1]);
  assert.deepEqual([open.seen.end.person, open.seen.end.stored.id], ["u1", "u2"]);
  // Without the module's word such a page goes on with its own token only.
  const silent = page(account("t1"));
  assert.deepEqual(silent.signsIn("t2", "u1"), [0, 0, 1]);
  // Its account's sign-out note is heard from then on, and its own sign-out leaves one.
  const noted = page(account("t1"));
  noted.stored.signedInInside("u1");
  assert.deepEqual(noted.signsIn("t2", "u1"), [0, 0, 0]);
  assert.equal(noted.write(note("u1"), String(NOW)), 1, "its own token is the stored one no more");
  const out = account("t1");
  const leaving = page(out);
  leaving.stored.signedInInside("u1");
  out.log.length = 0;
  leaving.stored.signedOutInside(NOW);
  assert.deepEqual(out.log, [...REMOVED, ["set", note("u1"), String(NOW)]]);
  // Only while the page still follows and its token is still stored. After a sign-out inside
  // the page, the next word is a sign-in made inside the page: no stored sign-in ends it.
  const inside = page(account("t1"));
  inside.stored.signedOutInside(NOW);
  inside.stored.signedInInside("u2");
  assert.deepEqual(inside.signsIn("t2", "kim"), [0, 0, 0]);
  // And where another sign-in has taken the token's place by then, the page holds the account
  // the module names, on a sign-in of its own.
  const replaced = page(account("t1"));
  for (const [key, value] of [[EXPIRES_KEY, LATER], [TOKEN_KEY, "t2"], [USER_KEY, user("kim")]]) {
    replaced.stores[0].setItem(key, value);
  }
  replaced.stored.signedInInside("u1");
  assert.equal(replaced.write(USER_KEY, user("kim")), 0);
});

test("what happened while the tab was hidden is read when it is looked at again", () => {
  // No event reached the page: the stores changed, and the page compares when it is visible.
  const look = (open) => {
    open.stored.look({ key: null }, NOW);
    return open.seen.ended;
  };
  // A sign-out elsewhere.
  const out = page(account("t1", "u1"));
  for (const key of [TOKEN_KEY, EXPIRES_KEY, USER_KEY]) out.stores[0].removeItem(key);
  assert.equal(look(out), 1);
  assert.deepEqual([out.seen.end.stored, out.seen.end.revoke], [null, "t1"]);
  // Another account signed in.
  const other = page(account("t1", "u1"));
  for (const [key, value] of [[EXPIRES_KEY, LATER], [TOKEN_KEY, "t2"], [USER_KEY, user("u2")]]) {
    other.stores[0].setItem(key, value);
  }
  assert.equal(look(other), 1);
  assert.equal(goesTo(other), PLAY_ROOT);
  // The same account signed in again: the page goes on.
  const again = page(account("t1", "u1"));
  for (const [key, value] of [[EXPIRES_KEY, LATER], [TOKEN_KEY, "t3"], [USER_KEY, user("u1")]]) {
    again.stores[0].setItem(key, value);
  }
  assert.equal(look(again), 0);
  // The person's sign-out note, for a page on its own tab's sign-in.
  const tab = page(...tabOnly(1000));
  tab.stores[0].setItem(note("u1"), "2000");
  assert.equal(look(tab), 1);
  // Nothing changed: nothing ends, however often it is looked at.
  const same = page(account("t1", "u1"));
  assert.equal(look(same), 0);
  assert.equal(look(same), 0);
  // A sign-in made inside the page. The note its account had already left ends nothing, their
  // own sign-out before it included; a later one, whose event was lost, ends the page.
  const inside = page(account("t1", "u1"));
  inside.stores[0].setItem(note("u2"), String(NOW - 1000));
  inside.stored.signedOutInside(NOW);
  inside.stored.signedInInside("u2");
  assert.equal(look(inside), 0, "the note that sign-in found");
  inside.stores[0].setItem(note("u1"), String(NOW + 1000));
  assert.equal(look(inside), 0, "another account's note");
  inside.stores[0].setItem(note("u2"), "abc");
  assert.equal(look(inside), 0, "a note that says nothing");
  inside.stores[0].setItem(note("u2"), String(NOW + 1000));
  assert.equal(look(inside), 1);
  assert.deepEqual([inside.seen.end.person, inside.seen.end.revoke], ["u2", null]);
  // The same account signs out and in again inside the page: their own note is the one that
  // sign-in found.
  const again2 = page(account("t1", "u1"));
  again2.stored.signedOutInside(NOW);
  again2.stored.signedInInside("u1");
  assert.equal(look(again2), 0);
  // The shared store emptied: no note, and nothing ends.
  again2.stores[0].clear();
  assert.equal(look(again2), 0);
});

test("a refused token is no sign-out: its sign-in goes, and no note is left", () => {
  const shared = account("t1", "u1");
  const open = page(shared);
  const end = open.stored.refused(NOW);
  assert.deepEqual(shared.log, REMOVED);
  assert.equal(end.revoke, null);
  assert.equal(afterEndPath(end, "/play/game/g1"), "/login?next=%2Fplay");
  // A different sign-in in the store by now is left alone, whoever it is for, and the address
  // is not kept for it.
  // The refusal comes before the page has heard of that sign-in.
  for (const id of ["u1", "u2"]) {
    const newer = account("t1", "u1");
    const old = page(newer);
    for (const [key, value] of [[EXPIRES_KEY, LATER], [TOKEN_KEY, "t3"], [USER_KEY, user(id)]]) {
      newer.setItem(key, value);
    }
    newer.log.length = 0;
    assert.equal(old.seen.ended, 0, id);
    assert.equal(afterEndPath(old.stored.refused(NOW), "/play/game/g1"), PLAY_ROOT, id);
    assert.deepEqual(newer.log, [], id);
    assert.deepEqual(storedSignIn(newer, NOW), { token: "t3", id }, id);
  }
  // The very token the page chose, and no other (the rule on its own).
  const own = account("t1", "u1");
  dropWebToken({ token: "t1", id: "u1", store: own });
  assert.deepEqual(own.log, REMOVED);
  const others = account("t2", "u2");
  dropWebToken({ token: "t1", id: "u1", store: others });
  assert.deepEqual(others.log, []);
  // The note is written in one place, and the refusal's path does not pass it.
  const routes = readFileSync(new URL("./routes.js", import.meta.url), "utf8");
  assert.equal(routes.split(".setItem(").length, 2, "the one write /play makes to the web app's keys");
  const from = routes.indexOf("    refused(now) {");
  assert.equal(routes.slice(from, routes.indexOf("    pageLeft() {")).includes("setItem"), false);
});

test("a page that has ended does not pass its address on", () => {
  const here = "/play/game/g1?q=made-up";
  const u2 = { token: "t2", id: "u2" };
  // Nobody stored: the sign-in page, back to /play's root. Another account: /play's root. The
  // same account: the same address. Where the account cannot be told: the root.
  assert.equal(afterEndPath({ person: "u1", stored: null }, here), "/login?next=%2Fplay");
  assert.equal(afterEndPath({ person: "u1", stored: u2 }, here), "/play");
  assert.equal(afterEndPath({ person: "u2", stored: u2 }, here), here);
  assert.equal(afterEndPath({ person: null, stored: u2 }, here), "/play");
  assert.equal(afterEndPath({ person: null, stored: { token: "t2", id: null } }, here), "/play");
  assert.equal(afterEndPath({ person: "u1", stored: { token: "t2", id: null } }, here), "/play");
  // The bootstrap: every page that ends goes by that, the refusal included; the address is
  // kept only by a load that finds nobody signed in, where no page is ending.
  const bootstrap = readFileSync(new URL("./bootstrap.js", import.meta.url), "utf8");
  assert.equal(bootstrap.split("loginPath(").length, 2);
  assert.ok(bootstrap.includes("if (!startedWith) leave(loginPath(here()));"));
  assert.equal(bootstrap.split("leave(afterEndPath(").length, 3);
  assert.ok(bootstrap.includes("  leave(afterEndPath(end, here()));"));
  assert.ok(bootstrap.includes("if (!leaving) leave(afterEndPath(stored.refused(Date.now()), here()));"));
  assert.equal(bootstrap.split("location.replace(").length, 4, "the classic view twice, and `leave`");
});

test("/play writes no sign-in, and removes one in one order", () => {
  const read = (name) => readFileSync(new URL(name, import.meta.url), "utf8");
  // The scripts: no write of a sign-in's keys, and one loop that removes them, the user last.
  const routes = read("./routes.js");
  assert.ok(routes.includes("const REMOVED = [TOKEN_KEY, EXPIRES_KEY, SIGNED_IN_AT_KEY, USER_KEY];"));
  assert.equal(routes.split("for (const key of REMOVED) store.removeItem(key);").length, 2);
  const keys = /(TOKEN_KEY|EXPIRES_KEY|USER_KEY|SIGNED_IN_AT_KEY|"quasar\.auth\.(token|expires_at|user|signed_in_at)")/;
  for (const script of ["./routes.js", "./bootstrap.js", "./startup.js"]) {
    const text = read(script);
    assert.doesNotMatch(text, new RegExp(`setItem\\(\\s*${keys.source}`), script);
    assert.doesNotMatch(text, new RegExp(`removeItem\\(\\s*${keys.source}`), script);
  }
  // The module: `seed.rs` reads only (above), and what the page writes or removes is its own
  // tab's record of the session on screen.
  for (const file of ["../src/seed.rs", "../src/live.rs", "../src/page.rs", "../src/sign_in.rs", "../src/rejoin.rs"]) {
    for (const [, key] of read(file).matchAll(/\.(?:set_item|remove_item)\(\s*([A-Za-z_"."]+)/g)) {
      assert.ok(["PLAYING", "REJOIN"].includes(key), `${file}: ${key}`);
    }
    assert.doesNotMatch(read(file), /quasar\.auth\.(user|signed_in_at|signed_out)/, file);
  }
});
