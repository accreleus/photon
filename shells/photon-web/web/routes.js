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
 * Drop the web app's sign-in from every store: its token, the token's expiry and the stored user.
 * For a token the server refused, so neither /play nor the web app starts from it again.
 */
export function dropWebToken(stores) {
  for (const store of stores) {
    try {
      for (const key of [TOKEN_KEY, EXPIRES_KEY, USER_KEY]) store.removeItem(key);
    } catch { /* storage refused */ }
  }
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
