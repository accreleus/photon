// The /play document's address rules (#23), pure so they are tested on their own
// (`routes.test.mjs`, run by scripts/web/build-play.sh).

/** localStorage: once set, /play goes straight to the classic web app (`/app`). */
export const CLASSIC_KEY = "quasar.play.classic";

/** The web app's token stores (the React app's `auth/storage.ts`): exactly one holds a session. */
export const TOKEN_KEY = "quasar.auth.token";
export const EXPIRES_KEY = "quasar.auth.expires_at";
export const USER_KEY = "quasar.auth.user";

const ID = "[A-Za-z0-9._~-]+";

/**
 * The classic web app's route for a /play path. Explicit, one row per screen both documents
 * have; anything else is the classic app's home. The query and fragment are not carried over.
 */
export function classicPath(playPath) {
  const rest = playPath.replace(/^\/play(?=\/|$)/, "");
  if (rest === playPath) return "/app";
  if (rest === "" || rest === "/") return "/app";
  if (rest === "/library" || rest === "/library/") return "/app/library";
  let match = new RegExp(`^/game/(${ID})/?$`).exec(rest);
  if (match) return `/app/game/${match[1]}`;
  match = new RegExp(`^/session/(${ID})/?$`).exec(rest);
  if (match) return `/app/session/${match[1]}`;
  return "/app";
}

/** The /play path for a classic route: the inverse of `classicPath` on the rows it maps. */
export function playPath(appPath) {
  if (appPath === "/app" || appPath === "/app/") return "/play";
  if (appPath === "/app/library") return "/play/library";
  let match = new RegExp(`^/app/game/(${ID})/?$`).exec(appPath);
  if (match) return `/play/game/${match[1]}`;
  match = new RegExp(`^/app/session/(${ID})/?$`).exec(appPath);
  if (match) return `/play/session/${match[1]}`;
  return "/play";
}

/** Sign-in, returning to `here` (a /play path with its query) afterwards. */
export function loginPath(here) {
  return `/login?next=${encodeURIComponent(here)}`;
}

/**
 * The sign-in one store holds: its usable token and the id of the account it is for, or null
 * (no token, no expiry, or expired). The web app keeps the user (JSON with an `id`) beside the
 * token; `id` is null where the store does not say whose the token is.
 */
export function storedSignIn(store, now) {
  let token = null;
  let expires = null;
  let user = null;
  try {
    token = store.getItem(TOKEN_KEY);
    expires = store.getItem(EXPIRES_KEY);
    user = store.getItem(USER_KEY);
  } catch {
    return null;
  }
  if (!token) return null;
  const at = Date.parse(expires ?? "");
  if (Number.isNaN(at) || at <= now) return null;
  let id = null;
  try {
    const stored = JSON.parse(user ?? "null")?.id;
    if ((typeof stored === "string" && stored !== "") || typeof stored === "number") id = String(stored);
  } catch { /* not the web app's JSON: whose it is cannot be told */ }
  return { token, id };
}

// --- the sign-in rule the web app and /play share ------------------------------------------------
//
// The web app keeps a sign-in in the shared store (`localStorage`) or in the tab's own
// (`sessionStorage`), and both pages read, end and remove it by one rule. /play's half of that
// rule is this section and nothing else: the keys, the two times, and what a reader, an open
// page and a sign-out do. /play writes no sign-in.

/** The tab's store only: when its sign-in was made (ms), written before the sign-in itself. */
export const SIGNED_IN_AT_KEY = "quasar.auth.signed_in_at";
/** The shared store only: `<prefix><user id>` holds when that account last signed out (ms).
 *  Never removed; a later sign-out overwrites it. */
export const SIGNED_OUT_PREFIX = "quasar.auth.signed_out.";
/** Where a page goes that may not pass its address on. */
export const PLAY_ROOT = "/play";

/** A sign-in's keys in the order they are removed: the user last, as in every write or
 *  removal of a sign-in (a write is the time, the expiry, the token, the user). */
const REMOVED = [TOKEN_KEY, EXPIRES_KEY, SIGNED_IN_AT_KEY, USER_KEY];

function removeSignIn(store) {
  for (const key of REMOVED) store.removeItem(key);
}

function read(store, key) {
  try {
    return store.getItem(key);
  } catch {
    return null;
  }
}

/** A time as a store holds it (ms). A missing or unreadable one counts as 0. */
export function storedTime(text) {
  const time = typeof text === "string" && text.trim() !== "" ? Number(text) : NaN;
  return Number.isFinite(time) ? time : 0;
}

/** Whether a person's sign-out note ends a tab-only sign-in of theirs made at `signedInAt`:
 *  there is a note, and the sign-in is not later than it. */
export function endedByNote(note, signedInAt) {
  const at = storedTime(note);
  return at > 0 && at >= storedTime(signedInAt);
}

/** The note a sign-out leaves: not before the note that is there, nor before this tab's own
 *  sign-in, whatever the clock says by now. */
export function signOutNote(now, noteThere, signedInAt) {
  return Math.max(now, storedTime(noteThere) + 1, storedTime(signedInAt));
}

/**
 * The stored sign-in, without the shared store's precedence: the shared store's, or else the
 * tab's own unless its account's note has ended it (the copy is dropped then). The shared store
 * needs no such check.
 */
export function signedIn(stores, now) {
  const shared = storedSignIn(stores[0], now);
  if (shared) return { ...shared, store: stores[0] };
  const own = storedSignIn(stores[1], now);
  if (!own) return null;
  const note = own.id === null ? null : read(stores[0], SIGNED_OUT_PREFIX + own.id);
  if (endedByNote(note, read(stores[1], SIGNED_IN_AT_KEY))) {
    try {
      removeSignIn(stores[1]);
    } catch { /* storage refused */ }
    return null;
  }
  return { ...own, store: stores[1] };
}

/**
 * Where the shared store holds a usable sign-in, the tab's own copy of one goes: the shared
 * one wins, and one sign-in is stored for the tab from then on.
 */
export function dropTabSignIn(stores, now) {
  if (!storedSignIn(stores[0], now)) return;
  try {
    removeSignIn(stores[1]);
  } catch { /* storage refused */ }
}

/**
 * Read the stored sign-in, as every reader does every time, a page's start included: a usable
 * one in the shared store wins and removes the tab's own copy ([dropTabSignIn]); a tab-only
 * one is dropped when its account's note has ended it ([signedIn]). With its store, or null.
 *
 * This is the one place where a page chooses a sign-in. The bootstrap calls it once, at a load
 * that becomes /play (not one that leaves for the classic view, and not a fixture page).
 */
export function chooseSignIn(stores, now) {
  dropTabSignIn(stores, now);
  return signedIn(stores, now);
}

/**
 * Whether a page that started with the sign-in `started` goes on, now that `stored` is what a
 * reader finds ([chooseSignIn]):
 * - nothing usable is stored: it ends;
 * - the same token: it goes on;
 * - another token for the same account (signed in again): it goes on, and nothing stops;
 * - another token for another account, or where the account cannot be told: it ends.
 */
export function signInGoesOn(started, stored) {
  if (!stored) return false;
  // The same token whose user reads as another account now: the page loaded between the
  // token's write and the user's, and took the user before for its own.
  if (stored.token === started.token) {
    return started.id === null || stored.id === null || stored.id === started.id;
  }
  return started.id !== null && stored.id === started.id;
}

/**
 * What the bootstrap hands the module of the sign-in the page starts with: which store holds
 * it (`"local"` or `"session"`), the account's id, and `chose(token)`: whether a token is the
 * one the bootstrap chose and still the one a reader finds ([chooseSignIn], read anew).
 * Never the token: the module reads it from the one store named here and asks. A sign-in
 * written there since, whole or half, is not this page's, and the module does not start from
 * it; nor from one that has been ended since.
 */
export function signInForModule(started, stores, now = () => Date.now()) {
  if (!started) return null;
  return Object.freeze({
    store: started.store === stores[0] ? "local" : "session",
    id: started.id,
    chose: (token) => token === started.token && chooseSignIn(stores, now())?.token === started.token,
  });
}

/**
 * The page that started with the sign-in `started` had its token refused by the server: drop
 * that sign-in from the store it is in, so that neither /play nor the web app starts from it
 * again. Only while that store still holds the very token the page started with, which is the
 * only one the module starts from. A different sign-in there by now is left alone.
 */
export function dropWebToken(started) {
  if (!started) return;
  try {
    if (started.store.getItem(TOKEN_KEY) !== started.token) return;
    removeSignIn(started.store);
  } catch { /* storage refused */ }
}

/**
 * Where a page goes that has ended (`end`: who it was for, and what a reader finds now). It
 * never passes its address on: an address belongs to the sign-in it was opened in.
 * Nobody stored: the sign-in page, coming back to /play's root. Another account:
 * /play's root, loaded anew. The same account (signed in again): the same address, `here`.
 * A load that finds nobody signed in is no page ending, and keeps its address ([loginPath]).
 */
export function afterEndPath(end, here) {
  if (!end.stored) return loginPath(PLAY_ROOT);
  if (end.person !== null && end.stored.id === end.person) return here;
  return PLAY_ROOT;
}

/** The request that revokes `token` at the server, for a page that is about to go. */
export function revokeRequest(token) {
  return ["/v1/auth/logout", { method: "POST", headers: { Authorization: `Bearer ${token}` }, keepalive: true }];
}

/**
 * What an open page knows of its sign-in, in one place: the stored sign-in it started with
 * (`started`, [chooseSignIn]), whether that one still decides about the page, and the account
 * the page holds now. `ended(end)` is called, once, when the page has to go: `end.person` and
 * `end.stored` say where ([afterEndPath]), `end.revoke` is the page's own token when it is to
 * be revoked (it is the stored one no more; a token that is still stored is never revoked).
 * A page that ends while it runs on a sign-in made inside the page revokes nothing: that token
 * is the module's alone, was never stored, and goes with the page. No second copy of it is kept
 * here for a best-effort call.
 *
 * - `look(event, now)`: a `storage` event, or a time to compare again (`{ key: null }`: the
 *   page is visible again, the module has just started). The page reacts to the user's key,
 *   which is written and removed last, to a store that was emptied, and to the note of the
 *   account it holds; then it reads the stored sign-in as every reader does.
 *   While the stored sign-in decides: the same account stored, it goes on; nobody or another
 *   account, it ends ([signInGoesOn]). A sign-in whose expiry or user is not written yet ends
 *   nothing; the user's write brings the next event.
 *   The note of its account: its own token still the stored one (signed in after the note), it
 *   goes on; otherwise it ends, also where it runs on a sign-in made inside the page. Such a
 *   page, when it is looked at again, reads its account's note itself: one later than the note
 *   its sign-in found ends it.
 * - `signedOutInside(now)`: the person signed out inside the page, their own act. The module
 *   says so at the press, before it asks the server, which may answer late or never: a page
 *   closed or loaded anew meanwhile must find nothing stored. What is stored of that account's
 *   sign-in is removed from both stores, the user last; then the note is left for the other
 *   tabs ([signOutNote]). Another account's stored sign-in is not theirs to end. The page
 *   stays, and holds nobody; a second word of the same sign-out finds nothing to do, and
 *   leaves no later note. The module revokes the token.
 * - `signedInInside(id)`: the module says who is signed in, where that is not the stored
 *   sign-in the page began with: a sign-in made inside the page. The page stays.
 *   After either of the two the stored sign-in no longer decides about the page, whoever it is
 *   for. One case apart: the page could not read whose the stored sign-in is as it loaded, it
 *   still follows that sign-in, and its token is still stored. Then the module's word says
 *   whose that token is, and the page goes on following, for that account.
 * - `refused(now)`: the server refused the page's token, or the module did not start from the
 *   chosen sign-in. That is no sign-out of the person's: no note. While the page runs on the
 *   stored sign-in, that one is dropped ([dropWebToken]). Returns the `end` to go by, which
 *   keeps the address for nobody.
 * - `pageLeft()`: the page goes away. If the browser kept it and shows it again it loads
 *   itself anew, whatever the stores say (`startup.js` `startAnewWhenRestored`), so from here
 *   on nothing is decided from them.
 */
export function followStoredSignIn(started, stores, ended) {
  let follows = started !== null;
  let person = started?.id ?? null;
  // The person's sign-out note as it stood when they signed in inside the page.
  let noteThen = 0;
  let over = false;
  const stillStored = () => stores.some((store) => read(store, TOKEN_KEY) === started.token);
  const end = (stored) => {
    over = true;
    const revoke = follows && !stillStored() ? started.token : null;
    follows = false;
    ended({ person, stored, revoke });
  };
  return {
    look(event, now) {
      if (over) return;
      if (person !== null && event.key === SIGNED_OUT_PREFIX + person) {
        if (storedTime(event.newValue) === 0) return;
        const stored = chooseSignIn(stores, now);
        if (!follows || stored?.token !== started.token) end(stored);
      } else if (follows && (event.key === USER_KEY || event.key === null)) {
        const half = read(stores[0], TOKEN_KEY)
          && !(read(stores[0], EXPIRES_KEY) && read(stores[0], USER_KEY));
        if (half) return;
        const stored = chooseSignIn(stores, now);
        if (!signInGoesOn(started, stored)) end(stored);
      } else if (!follows && person !== null && event.key === null) {
        // A sign-in made inside the page, looked at again: the note's event may have been
        // lost while the tab was hidden. A note later than the one that sign-in found ends it.
        if (storedTime(read(stores[0], SIGNED_OUT_PREFIX + person)) > noteThen) {
          end(chooseSignIn(stores, now));
        }
      }
    },
    signedOutInside(now) {
      if (over) return;
      const signedInAt = read(stores[1], SIGNED_IN_AT_KEY);
      for (const store of stores) {
        try {
          const theirs = (follows && store.getItem(TOKEN_KEY) === started.token)
            || (person !== null && storedSignIn(store, now)?.id === person);
          if (theirs) removeSignIn(store);
        } catch { /* storage refused */ }
      }
      follows = false;
      if (person !== null) {
        try {
          const key = SIGNED_OUT_PREFIX + person;
          stores[0].setItem(key, String(signOutNote(now, stores[0].getItem(key), signedInAt)));
        } catch { /* storage refused: the sign-out itself stands */ }
      }
      person = null;
    },
    signedInInside(id) {
      if (over) return;
      if (follows && person === null && stillStored()) {
        // The stored user could not be read as the page loaded, and the module now says whose
        // the stored token is: the page holds that account, and goes on following.
        person = id;
        started = { ...started, id };
        return;
      }
      follows = false;
      person = id;
      noteThen = storedTime(read(stores[0], SIGNED_OUT_PREFIX + id));
    },
    refused(now) {
      if (follows) dropWebToken(started);
      follows = false;
      // Who the stored sign-in is for is not asked here: the module may have found another
      // sign-in half written, and the address is not passed on.
      return { person: null, stored: chooseSignIn(stores, now), revoke: null };
    },
    pageLeft() {
      over = true;
    },
  };
}

// --- this browser as a device -------------------------------------------------------------------
//
// /play signs in with the web app's token, so the server binds what /play launches to the web
// app's device row (its `device_key`, `user_devices`) and plans the transport and codecs from the
// capabilities stored there (control-api.md §The choice: "the launching device's fresh probe").
// /play therefore reports its own capabilities on that row (under the same key), and has the web
// app post its own again on its next load.

/** The web app's device key (the React app's `webrtc/capability.ts`). */
export const DEVICE_KEY = "quasar_device_key";

/** The web app's "probe posted" stamps (`quasar_device_posted_v5` today; any version). */
export const PROBE_STAMP_PREFIX = "quasar_device_posted_v";

/** The web app's device key from `store`, or null: none, unreadable or implausible. */
export function webDeviceKey(store) {
  let key = null;
  try {
    key = store.getItem(DEVICE_KEY);
  } catch {
    return null;
  }
  return typeof key === "string" && key.trim() !== "" && key.length <= 128 ? key : null;
}

/**
 * Forget the web app's "probe posted" stamps in `store`, so it posts its own capabilities on its
 * next load (it otherwise waits a day). Returns how many were removed.
 */
export function clearProbeStamps(store) {
  const keys = [];
  try {
    for (let i = 0; i < store.length; i += 1) {
      const key = store.key(i);
      if (key?.startsWith(PROBE_STAMP_PREFIX)) keys.push(key);
    }
    for (const key of keys) store.removeItem(key);
  } catch {
    return 0;
  }
  return keys.length;
}

/**
 * The video codecs this browser's WebRTC receives beyond H.264 (the floor):
 * `RTCRtpReceiver.getCapabilities("video")`. `Receiver` is the `RTCRtpReceiver` class.
 */
export function receiverCodecs(Receiver) {
  let mimes = [];
  try {
    mimes = (Receiver?.getCapabilities?.("video")?.codecs ?? [])
      .map((codec) => String(codec?.mimeType ?? "").toLowerCase());
  } catch {
    mimes = [];
  }
  return { hevc: mimes.includes("video/h265"), av1: mimes.includes("video/av1") };
}

/**
 * What this browser's WebRTC decodes well: a codec beyond H.264 counts when its receiver lists it
 * (`receiverCodecs`) **and** `MediaCapabilities` calls a 1080p60 WebRTC stream of it supported,
 * smooth and power-efficient (a software decoder is listed too, but is not good enough to plan
 * for); `maxHeight` is 2160 when H.264 is so at 2160p60, else 1080. `mediaCapabilities` is
 * `navigator.mediaCapabilities`.
 */
export async function browserDecode(Receiver, mediaCapabilities) {
  const listed = receiverCodecs(Receiver);
  const good = async (contentType, width, height) => {
    try {
      const info = await mediaCapabilities?.decodingInfo?.({
        type: "webrtc",
        video: { contentType, width, height, bitrate: 20_000_000, framerate: 60 },
      });
      return Boolean(info?.supported && info?.smooth && info?.powerEfficient);
    } catch {
      return false;
    }
  };
  const [hevc, av1, uhd] = await Promise.all([
    listed.hevc ? good("video/h265", 1920, 1080) : false,
    listed.av1 ? good("video/av1", 1920, 1080) : false,
    good("video/h264", 3840, 2160),
  ]);
  return { hevc, av1, maxHeight: uhd ? 2160 : 1080 };
}
