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
 * The web token, from whichever store holds it, or null: none, no expiry, or expired.
 * `stores` is `[localStorage, sessionStorage]`; `now` is milliseconds since the epoch.
 */
export function webToken(stores, now) {
  for (const store of stores) {
    let token = null;
    let expires = null;
    try {
      token = store.getItem(TOKEN_KEY);
      expires = store.getItem(EXPIRES_KEY);
    } catch {
      continue;
    }
    if (!token) continue;
    const at = Date.parse(expires ?? "");
    if (Number.isNaN(at) || at <= now) continue;
    return token;
  }
  return null;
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

/**
 * The sign-in a page starts with: the first store's that holds one (as [webToken] picks it),
 * with that store, or null. `stores` is `[localStorage, sessionStorage]`.
 */
export function signedIn(stores, now) {
  for (const store of stores) {
    const held = storedSignIn(store, now);
    if (held) return { ...held, store };
  }
  return null;
}

/**
 * Whether a page that started with the sign-in `started` goes on, now that its store holds
 * `stored` ([storedSignIn]):
 * - nothing usable is stored: it ends, at once;
 * - the same token: it goes on;
 * - another token for the same account (signed in again): it goes on, and nothing stops;
 * - another token for another account, or where the account cannot be told: it ends.
 * The web app writes token, expiry and user one after another. While the token is new and the
 * user still the one before, this says "goes on"; the write of the user settles it.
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
 * one the bootstrap chose. Never the token: the module reads it from the one store named
 * here and asks. A sign-in written there since, whole or half, is not this page's, and the
 * module does not start from it.
 */
export function signInForModule(started, stores) {
  if (!started) return null;
  return Object.freeze({
    store: started.store === stores[0] ? "local" : "session",
    id: started.id,
    chose: (token) => token === started.token,
  });
}

/**
 * Whether a `storage` event (another tab wrote the shared store, or cleared it: `key` null)
 * ends the sign-in `started` that a page began with ([signedIn]). Only the store that sign-in
 * is in counts: a page signed in through its own tab's store goes on whatever the shared one
 * holds. No token there is a sign-out, at once. A token with its expiry or its user still
 * missing is a sign-in half written: nothing ends, and the user's write, which comes last,
 * brings the next event.
 */
export function signInEndedBy(event, started, stores, now) {
  if (![TOKEN_KEY, EXPIRES_KEY, USER_KEY, null].includes(event.key)) return false;
  if (!started || started.store !== stores[0]) return false;
  let written = [];
  try {
    written = SIGN_IN_KEYS.map((key) => stores[0].getItem(key));
  } catch { /* storage refused: read as nothing stored */ }
  if (!written[0]) return true;
  if (!written[1] || !written[2]) return false;
  return !signInGoesOn(started, storedSignIn(stores[0], now));
}

/**
 * The three keys of a sign-in, in the order /play removes them: the token first, so that a
 * reader sees a sign-out at once, and the user last, as in every write or removal of a sign-in
 * (a write is expiry, token, user; /play writes none).
 */
const SIGN_IN_KEYS = [TOKEN_KEY, EXPIRES_KEY, USER_KEY];

function removeSignIn(store) {
  for (const key of SIGN_IN_KEYS) store.removeItem(key);
}

/**
 * At a page's load only: where the shared store holds a usable sign-in, the tab's own copy of
 * one goes (its token, the token's expiry and the user). The page starts from the shared one,
 * and one sign-in is stored for the tab from then on. A page that
 * is open with its own tab's sign-in is not touched; it goes on until it is loaded again.
 */
export function dropTabSignIn(stores, now) {
  if (!storedSignIn(stores[0], now)) return;
  try {
    removeSignIn(stores[1]);
  } catch { /* storage refused */ }
}

/**
 * The sign-in a page starts with, chosen once, at a load that becomes /play (not one that
 * leaves for the classic view, and not a fixture page): the tab's own copy goes where the
 * shared store holds one ([dropTabSignIn]), then the first store's that holds one ([signedIn]).
 * This is the one place where a page chooses a sign-in: a check on whether a stored one may
 * still be used belongs here.
 */
export function chooseSignIn(stores, now) {
  dropTabSignIn(stores, now);
  return signedIn(stores, now);
}

/**
 * The page that started with the sign-in `started` ends it (it signed out, or the server
 * refused its token): drop that sign-in (its token, the token's expiry and the stored user)
 * from the store it is in, so that neither /play nor the web app starts from it again. Only
 * while that store still holds the very token the page started with, which is the only one
 * the module starts from. Any other sign-in there by now is a newer one, and stays.
 */
export function dropWebToken(started) {
  if (!started) return;
  try {
    if (started.store.getItem(TOKEN_KEY) !== started.token) return;
    removeSignIn(started.store);
  } catch { /* storage refused */ }
}

/**
 * What an open page knows of its sign-in, in one place: the stored sign-in it started with
 * (`started`, [signedIn]) and whether that one still decides about the page. `ended()` is
 * called, once, when the page has to leave as after a sign-out.
 *
 * - `look(event, now)`: a `storage` event, or a time to compare again (`{ key: null }`: the
 *   page is visible again, the module has just started). While the stored sign-in decides, the
 *   page ends when that one has ended ([signInEndedBy]).
 * - `signedOutInside()`: the person signed out inside the page. The stored sign-in, if the
 *   page still ran on it, is dropped ([dropWebToken]). The page stays, and runs on no account.
 * - `signedInInside()`: the module says who is signed in, where that is not the stored sign-in
 *   the page began with: a sign-in made inside the page. The page stays.
 *   After either of the two the stored sign-in no longer decides about the page, whoever it is
 *   for.
 * - `refused()`: the server refused the page's token. While the page runs on the stored
 *   sign-in, that one is dropped; a sign-in made inside the page is not in a store.
 * - `pageLeft()`: the page goes away. If the browser kept it and shows it again it loads
 *   itself anew, whatever the stores say (`startup.js` `startAnewWhenRestored`), so from here
 *   on nothing is decided from them.
 */
export function followStoredSignIn(started, stores, ended) {
  let follows = started !== null;
  let over = false;
  return {
    look(event, now) {
      if (over || !follows || !signInEndedBy(event, started, stores, now)) return;
      over = true;
      follows = false;
      ended();
    },
    signedOutInside() {
      if (follows && !over) dropWebToken(started);
      follows = false;
    },
    signedInInside() {
      follows = false;
    },
    refused() {
      if (follows) dropWebToken(started);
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
