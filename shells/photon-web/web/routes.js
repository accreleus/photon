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
    if (Number.isNaN(at) || at <= now) return null;
    return token;
  }
  return null;
}
