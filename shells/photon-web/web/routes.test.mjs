// node --test shells/photon-web/web/routes.test.mjs
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import {
  classicPath, playPath, loginPath, webToken, dropWebToken, TOKEN_KEY, EXPIRES_KEY, USER_KEY,
  storedSignIn, signedIn, signInGoesOn, signInEndedBy, dropTabSignIn, signInForModule,
  chooseSignIn, followStoredSignIn,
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
  const live = { [TOKEN_KEY]: "t1", [EXPIRES_KEY]: "2026-12-10T00:00:00Z" };
  assert.equal(webToken([store(live), store({})], now), "t1");
  assert.equal(webToken([store({}), store(live)], now), "t1");
  assert.equal(webToken([store({}), store({})], now), null);
  const old = { [TOKEN_KEY]: "t0", [EXPIRES_KEY]: "2026-12-08T00:00:00Z" };
  assert.equal(webToken([store(old), store({})], now), null);
  assert.equal(webToken([store({ [TOKEN_KEY]: "t2" })], now), null);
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
  assert.equal(webToken([shared], now), "t1");
  dropWebToken({ token: "t1", id: null, store: shared });
  assert.equal(webToken([shared], now), null);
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

/** An open page that started from the shared store, and what each write to that store does. */
function openPage(shared, own = account("")) {
  const stores = [shared, own];
  const started = signedIn(stores, NOW);
  const write = (key, value) => {
    if (key === null) shared.clear();
    else if (value === null) shared.removeItem(key);
    else shared.setItem(key, value);
    return signInEndedBy({ key }, started, stores, NOW);
  };
  return { started, write };
}
const user = (id) => JSON.stringify({ id });

test("the writes of a sign-in settle with the user's, in the order the web app makes them", () => {
  // The same account signs in again in another tab: token, expiry, user. Nothing ends.
  const again = openPage(account("t1", "u1"));
  assert.equal(again.write(TOKEN_KEY, "t2"), false);
  assert.equal(again.write(EXPIRES_KEY, "2026-12-11T00:00:00Z"), false);
  assert.equal(again.write(USER_KEY, user("u1")), false);
  // Another account signs in: at the token's write the user is still the one before, so it
  // is the user's write that ends the page's sign-in.
  const other = openPage(account("t1", "u1"));
  assert.equal(other.write(TOKEN_KEY, "t2"), false);
  assert.equal(other.write(EXPIRES_KEY, "2026-12-11T00:00:00Z"), false);
  assert.equal(other.write(USER_KEY, user("u2")), true);
  // A sign-out removes the token first: that counts at once.
  const out = openPage(account("t1", "u1"));
  assert.equal(out.write(TOKEN_KEY, null), true);
  // The store is cleared (`key` null).
  const cleared = openPage(account("t1", "u1"));
  assert.equal(cleared.write(null), true);
  // Only the expiry is written, the token is the same: nothing ends.
  const same = openPage(account("t1", "u1"));
  assert.equal(same.write(EXPIRES_KEY, "2026-12-12T00:00:00Z"), false);
  // A key that is not the sign-in's.
  assert.equal(same.write(DEVICE_KEY, "d2"), false);
});

test("a sign-in half written ends nothing: only a missing token is a sign-out", () => {
  // The token is written and the expiry or the user is not there yet (removed first, or
  // never there): the page waits for the user's write.
  for (const missing of [EXPIRES_KEY, USER_KEY]) {
    const page = openPage(account("t1", "u1"));
    assert.equal(page.write(missing, null), false, `${missing} removed`);
    assert.equal(page.write(TOKEN_KEY, "t2"), false, `a new token, ${missing} missing`);
    assert.equal(page.write(EXPIRES_KEY, "2026-12-11T00:00:00Z"), false);
    assert.equal(page.write(USER_KEY, user("u2")), true, "the user's write settles it");
  }
  // The same, and the user that arrives is the page's own: it goes on.
  const again = openPage(account("t1", "u1"));
  again.write(USER_KEY, null);
  assert.equal(again.write(TOKEN_KEY, "t2"), false);
  assert.equal(again.write(USER_KEY, user("u1")), false);
  // An expiry that is there and past is no half-written sign-in: the stored one is dead.
  const dead = openPage(account("t1", "u1"));
  assert.equal(dead.write(EXPIRES_KEY, "2026-12-08T00:00:00Z"), true);
});

test("at a load the shared sign-in takes the tab's own copy away", () => {
  // u1 signed in in this tab only; u2 then signed in with the shared store.
  const [shared, own] = [account("t2", "u2"), account("t1", "u1")];
  // The page loads: it starts as u2, and the tab's copy is gone.
  dropTabSignIn([shared, own], NOW);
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
});

test("the sign-in is chosen once, at a load that becomes /play", () => {
  // The same three steps through the one function the bootstrap calls: u1 in the tab, u2 in
  // the shared store, a load, u2 signs out, a load: nobody is signed in.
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
  assert.doesNotMatch(bootstrap, /\b(signedIn|dropTabSignIn|storedSignIn|webToken)\(/);
  assert.equal(bootstrap.split("chooseSignIn(").length, 2);
});

test("a page signed in through its own tab's store goes on whatever the shared one holds", () => {
  const shared = account("");
  const page = openPage(shared, account("t9", "u1"));
  assert.equal(page.started.token, "t9");
  assert.equal(page.write(TOKEN_KEY, "t2"), false);
  assert.equal(page.write(EXPIRES_KEY, "2026-12-11T00:00:00Z"), false);
  assert.equal(page.write(USER_KEY, user("u2")), false);
  assert.equal(page.write(null), false);
  // And a page that started with no sign-in has none to end.
  assert.equal(signInEndedBy({ key: TOKEN_KEY }, null, [shared, account("")], NOW), false);
});

test("a page loaded between the token's write and the user's ends with the user's write", () => {
  // u2 is signing in elsewhere: the token is u2's already, the user still u1's.
  const shared = account("t2", "u1");
  const page = openPage(shared);
  assert.deepEqual([page.started.token, page.started.id], ["t2", "u1"]);
  assert.equal(page.write(EXPIRES_KEY, "2026-12-11T00:00:00Z"), false);
  assert.equal(page.write(USER_KEY, user("u2")), true);
});

test("the module is told which store and whose sign-in, never the token", () => {
  const [shared, own] = [account("t1", "u1"), account("t9", "u2")];
  const stores = [shared, own];
  const first = signInForModule(signedIn(stores, NOW), stores);
  assert.deepEqual([first.store, first.id], ["local", "u1"]);
  const tab = [account(""), own];
  const handed = signInForModule(signedIn(tab, NOW), tab);
  assert.deepEqual([handed.store, handed.id], ["session", "u2"]);
  assert.deepEqual(Object.keys(handed).sort(), ["chose", "id", "store"]);
  assert.equal(JSON.stringify(handed).includes("t9"), false);
  assert.equal(String(handed.chose).includes("t9"), false);
  assert.equal(Object.isFrozen(handed), true);
  assert.equal(signInForModule(null, stores), null);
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

test("a refused sign-in is removed only while its store holds the very token the page chose", () => {
  // The page started with u1's t1 in its own tab's store; the server refuses it.
  const own = account("t1", "u1");
  const shared = account("t2", "u2");
  const started = signedIn([account(""), own], NOW);
  dropWebToken(started);
  assert.equal(storedSignIn(own, NOW), null);
  assert.deepEqual(own.log, [["remove", TOKEN_KEY], ["remove", EXPIRES_KEY], ["remove", USER_KEY]]);
  assert.deepEqual(storedSignIn(shared, NOW), { token: "t2", id: "u2" }, "another store is not touched");
  // The page started with u1's t1 in the shared store, which is u2's by now: u2's stays.
  const page = signedIn([account("t1", "u1"), account("")], NOW);
  const now_u2 = account("t2", "u2");
  dropWebToken({ ...page, store: now_u2 });
  assert.deepEqual(storedSignIn(now_u2, NOW), { token: "t2", id: "u2" });
  // The same account signed in again there: the module started from t1 and from no other
  // token, so t3 was not the one refused. It stays.
  const again = account("t3", "u1");
  dropWebToken({ ...page, store: again });
  assert.deepEqual(storedSignIn(again, NOW), { token: "t3", id: "u1" });
  assert.deepEqual(again.log, []);
});

/** An open page as the bootstrap keeps it: how often it ended, and the module's read of its token
 *  (`seed.rs` `signed_in_store`: from the one store it was told, and only the chosen token). */
function page(shared, own = account("")) {
  const stores = [shared, own];
  const started = chooseSignIn(stores, NOW);
  const handed = signInForModule(started, stores);
  const seen = { ended: 0 };
  const stored = followStoredSignIn(started, stores, () => { seen.ended += 1; });
  const write = (key, value) => {
    if (key === null) shared.clear();
    else if (value === null) shared.removeItem(key);
    else shared.setItem(key, value);
    stored.look({ key, newValue: value ?? null }, NOW);
    return seen.ended;
  };
  const moduleToken = () => {
    if (!handed) return null;
    const token = (handed.store === "local" ? shared : own).getItem(TOKEN_KEY);
    return token && handed.chose(token) ? token : null;
  };
  return { stores, started, handed, stored, seen, write, moduleToken };
}
const LATER = "2026-12-11T00:00:00Z";

test("the module starts from the token the bootstrap chose, and from no other", () => {
  // u2 signs in elsewhere while the module downloads: only the token is written so far.
  const open = page(account("t1", "u1"));
  assert.equal(open.moduleToken(), "t1");
  assert.equal(open.write(TOKEN_KEY, "t2"), 0, "a sign-in half written ends nothing yet");
  // The module starts now: u2's token lies beside u1's id, and it does not start.
  assert.equal(open.moduleToken(), null);
  // It says so as after a refusal: nothing of u2's is removed.
  open.stored.refused();
  assert.equal(open.stores[0].getItem(TOKEN_KEY), "t2");
  // The user's write follows: the page ends. At every step the page's account and its
  // token are one sign-in's.
  assert.equal(open.write(USER_KEY, user("u2")), 1);
  // The same account signing in again is no other: the module still starts from its own
  // token only, and the page's next load takes the new one.
  const again = page(account("t1", "u1"));
  again.write(TOKEN_KEY, "t3");
  assert.equal(again.moduleToken(), null);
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
  at("if (refused) stored.refused();");
});

test("a tab's own sign-in is the page's, whatever is signed in to the shared store meanwhile", () => {
  // u1 is signed in in this tab only and loads the page; during the download u2 signs in
  // with the shared store.
  const [shared, own] = [account(""), account("t1", "u1")];
  const open = page(shared, own);
  assert.deepEqual([open.handed.store, open.handed.id], ["session", "u1"]);
  for (const [key, value] of [[EXPIRES_KEY, LATER], [TOKEN_KEY, "t2"], [USER_KEY, user("u2")]]) {
    assert.equal(open.write(key, value), 0);
  }
  // The module starts with the tab's token, and the page stays u1's.
  assert.equal(open.moduleToken(), "t1");
  // The record a reload rejoins from names the account the page is signed in to, which the
  // module follows itself (`sign_in.rs`), and no store's.
  const live = readFileSync(new URL("../src/live.rs", import.meta.url), "utf8");
  assert.ok(live.includes("page::note_playing(kept, self.followed.account());"));
  const pageRs = readFileSync(new URL("../src/page.rs", import.meta.url), "utf8");
  const record = pageRs.slice(pageRs.indexOf("pub fn note_playing("), pageRs.indexOf("pub fn keep_through_reload("));
  assert.ok(record.includes('"w": account'));
  assert.equal(record.includes("seed::"), false);
});

test("a sign-in made inside the page is the page's own, and no store ends it", () => {
  // u1 signs out inside the page, which started on the shared sign-in.
  const open = page(account("t1", "u1"));
  open.stored.signedOutInside();
  // The page stays with its form, and the stored sign-in no longer decides about it.
  open.stored.look({ key: null }, NOW);
  assert.equal(open.write(USER_KEY, user("kim")), 0);
  assert.equal(open.seen.ended, 0);
  // u2 signs in on the page's form, and plays.
  open.stored.signedInInside();
  // u2 then signs in on a classic page in another tab: nothing ends, at any write.
  for (const [key, value] of [[EXPIRES_KEY, LATER], [TOKEN_KEY, "t2"], [USER_KEY, user("u2")]]) {
    assert.equal(open.write(key, value), 0, key);
  }
  // Nor when that tab signs in as a third account, signs out, or the store is cleared.
  assert.equal(open.write(USER_KEY, user("kim")), 0);
  assert.equal(open.write(TOKEN_KEY, null), 0);
  assert.equal(open.write(null), 0);
  open.stored.look({ key: null }, NOW);
  assert.equal(open.seen.ended, 0);
  // The same where the stored sign-in was still u1's when u2 signed in (the stored one
  // could not be restored): a classic page that removes u1's dead token ends nothing.
  const kept = page(account("t1", "u1"));
  kept.stored.signedInInside();
  assert.equal(kept.write(TOKEN_KEY, null), 0);
  assert.equal(kept.write(null), 0);
  // And a refusal of u2's token is not about the stored sign-in: that one stays.
  const refused = page(account("t1", "u1"));
  refused.stored.signedInInside();
  refused.stored.refused();
  assert.deepEqual(refused.stores[0].log, []);
  // The bootstrap passes on what the module says.
  const bootstrap = readFileSync(new URL("./bootstrap.js", import.meta.url), "utf8");
  assert.ok(bootstrap.includes(`document.addEventListener("photon:sign-in", (event) => {
  if (event.detail) stored.signedInInside();
  else stored.signedOutInside();
});`));
});

test("what another tab writes to the shared store, in every order", () => {
  const writes = (token, id) => [[TOKEN_KEY, token], [EXPIRES_KEY, LATER], [USER_KEY, user(id)]];
  const orders = [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]];
  for (const order of orders) {
    // The same account signs in again: nothing ends, at any step.
    const again = page(account("t1", "u1"));
    for (const step of order) assert.equal(again.write(...writes("t2", "u1")[step]), 0, `${order}`);
    // Another account signs in: the page ends once, with the last write at the latest, and
    // never goes on as the other account.
    const other = page(account("t1", "u1"));
    const ended = order.map((step) => other.write(...writes("t2", "u2")[step]));
    assert.equal(ended[2], 1, `${order}`);
    assert.deepEqual(ended, [...ended].sort(), `${order}`);
  }
  // A sign-out elsewhere while the page plays: the token goes first, and that counts at once.
  const out = page(account("t1", "u1"));
  assert.equal(out.write(TOKEN_KEY, null), 1);
  assert.equal(out.write(EXPIRES_KEY, null), 1, "once");
  assert.equal(out.write(USER_KEY, null), 1);
  // The page runs on its own tab's sign-in, and u2 signs in with the shared store: nothing.
  const tab = page(account(""), account("t9", "u1"));
  for (const order of orders) {
    for (const step of order) assert.equal(tab.write(...writes("t2", "u2")[step]), 0);
  }
  assert.equal(tab.write(null), 0);
  // The user is never written (the other tab went away half-way): the page waits, also when it
  // is looked at again, and the module starts from no token but its own.
  const half = page(account("t1", "u1"));
  half.write(USER_KEY, null);
  assert.equal(half.write(TOKEN_KEY, "t2"), 0);
  half.stored.look({ key: null }, NOW);
  assert.equal(half.seen.ended, 0);
  assert.equal(half.moduleToken(), null);
  // A page that started with no sign-in has none to end.
  const none = page(account(""));
  assert.equal(none.started, null);
  assert.equal(none.write(TOKEN_KEY, "t2"), 0);
});

test("a sign-out inside the page drops the stored sign-in it ran on, the user last", () => {
  // The page runs on the shared sign-in, and the person signs out in it.
  const shared = account("t1", "u1");
  const open = page(shared);
  open.stored.signedOutInside();
  assert.deepEqual(shared.log, [["remove", TOKEN_KEY], ["remove", EXPIRES_KEY], ["remove", USER_KEY]]);
  assert.equal(open.seen.ended, 0, "the page stays, with its form");
  // On its own tab's sign-in: the keys go from the tab's store, and the shared one is not touched.
  const [others, own] = [account(""), account("t9", "u1")];
  page(others, own).stored.signedOutInside();
  assert.deepEqual(own.log, [["remove", TOKEN_KEY], ["remove", EXPIRES_KEY], ["remove", USER_KEY]]);
  assert.deepEqual(others.log, []);
  // The store is another sign-in's by now (the same account signed in again elsewhere): that
  // one is not this page's to remove.
  const newer = account("t1", "u1");
  const old = page(newer);
  old.write(TOKEN_KEY, "t3");
  newer.log.length = 0;
  old.stored.signedOutInside();
  assert.deepEqual(newer.log, []);
  // A sign-in made inside the page is in no store: its sign-out removes nothing.
  const inside = page(account("t1", "u1"));
  inside.stored.signedOutInside();
  inside.stored.signedInInside();
  inside.stores[0].log.length = 0;
  inside.stored.signedOutInside();
  assert.deepEqual(inside.stores[0].log, []);
});

test("a refused token takes the stored sign-in the page ran on with it", () => {
  const shared = account("t1", "u1");
  page(shared).stored.refused();
  assert.deepEqual(shared.log, [["remove", TOKEN_KEY], ["remove", EXPIRES_KEY], ["remove", USER_KEY]]);
});

test("/play writes no sign-in, and removes one in one order", () => {
  const read = (name) => readFileSync(new URL(name, import.meta.url), "utf8");
  // The scripts: no write of the three keys, and one loop that removes them, the user last.
  const routes = read("./routes.js");
  assert.ok(routes.includes("const SIGN_IN_KEYS = [TOKEN_KEY, EXPIRES_KEY, USER_KEY];"));
  assert.equal(routes.split("for (const key of SIGN_IN_KEYS) store.removeItem(key);").length, 2);
  for (const script of ["./routes.js", "./bootstrap.js", "./startup.js"]) {
    const text = read(script);
    assert.doesNotMatch(text, /setItem\(\s*(TOKEN_KEY|EXPIRES_KEY|USER_KEY|"quasar\.auth\.(token|expires_at|user)")/, script);
    assert.doesNotMatch(text, /removeItem\(\s*(TOKEN_KEY|EXPIRES_KEY|USER_KEY|"quasar\.auth\.(token|expires_at|user)")/, script);
  }
  // The module: `seed.rs` reads only (above), and what the page writes or removes is its own
  // tab's record of the session on screen.
  for (const file of ["../src/seed.rs", "../src/live.rs", "../src/page.rs", "../src/sign_in.rs", "../src/rejoin.rs"]) {
    for (const [, key] of read(file).matchAll(/\.(?:set_item|remove_item)\(\s*([A-Za-z_"."]+)/g)) {
      assert.ok(["PLAYING", "REJOIN"].includes(key), `${file}: ${key}`);
    }
    assert.equal(read(file).includes("quasar.auth.user"), false, file);
  }
});
