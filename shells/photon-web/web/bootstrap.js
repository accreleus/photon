// The /play document's bootstrap (#23). No inline script: the page loads this module, which
// probes whether this browser can run the GPUI player (WebGPU → WebGL2) on every load and falls
// back to the classic web app (`/app`) on failure. A failed probe is never persisted; only an
// explicit user choice (`kind: "choice"`, via the classic link or `?classic=1`) stays sticky
// until `?classic=0` clears it, and a build/runtime failure (`kind: "build"`, including wasm
// compile/link/runtime errors, missing SharedArrayBuffer, or device-lost) holds for this build
// (at most a day). A download that fails with a network error falls back for this visit alone.
//
// @GLUE@, @WASM@, @WORKER@, @ROUTES@, @STARTUP@, @MEDIA@, @FONTS@, @FIXTURES@ and @THREADS@ are
// filled in by scripts/web/build-play.sh with the hashed /play/assets/ URLs.
import {
  CLASSIC_KEY, classicPath, loginPath, chooseSignIn, signInForModule, followStoredSignIn,
  afterEndPath, revokeRequest,
  webDeviceKey, clearProbeStamps, browserDecode,
} from "@ROUTES@";
import {
  checkIsolation, watchWorkers, startWatchdog,
  checkClassicFlag, rememberClassicChoice, rememberBuildFailure,
  probeRenderer, buildDeviceFacts, fallbackStickyForError, dropHeldKeys,
  keepTabInSession,
  startAnewWhenRestored,
} from "@STARTUP@";
import * as media from "@MEDIA@";

const GLUE = "@GLUE@";
const WASM = "@WASM@";
const THREADED = "@THREADS@" === "1";
// The faces the canvas draws with: separate assets, so the module carries none (src/fonts.rs).
const FONTS = "@FONTS@".split(" ").filter(Boolean);
// The worker script every thread starts from; the module reads it from here.
globalThis.photonPlay = Object.freeze({ worker: "@WORKER@" });

// The address follows the route on screen (`photon:moved`), so both are read when they are used.
const here = () => location.pathname + location.search;
const classic = () => classicPath(location.pathname);
const params = new URLSearchParams(location.search);
// Fixture pages exist only in a `--fixtures` build; elsewhere the parameter means nothing.
const fixture = "@FIXTURES@" === "1" && params.has("fixture");
// `?stay`: never leave on a failure (diagnosis: the console keeps the error and its stack).
const stay = fixture || params.has("stay");
let leaving = false;
let cancelWatchdog = () => {};
let stopWatchingWorkers = () => {};

/** Persist the classic preference: "choice" (explicit user choice) or "build" (this build
 *  crashed or lost its GPU device here: until a new build, or [BUILD_FAILURE_MS]). Capability
 *  and renderer probe failures never persist. */
function setClassic(reason, kind) {
  if (kind === "choice") {
    rememberClassicChoice(localStorage, reason, GLUE, Date.now(), CLASSIC_KEY);
  } else if (kind === "build") {
    rememberBuildFailure(localStorage, reason, GLUE, Date.now(), CLASSIC_KEY);
  }
}

/** Fall back to the classic web app; `sticky`: false (this visit) or "build" ([setClassic]). */
function fallBack(reason, sticky = false) {
  if (leaving) return;
  leaving = true;
  cancelWatchdog();
  stopWatchingWorkers();
  console.warn(`photon-web: falling back to the classic view (${reason})`);
  if (stay) {
    // A fixture page is a test fixture, and `?stay` is diagnosis: say why on the page instead
    // of leaving it.
    document.documentElement.dataset.photonFailed = String(reason);
    return;
  }
  if (sticky) setClassic(String(reason), sticky);
  location.replace(classic());
}

const authStores = [localStorage, sessionStorage];
// What the page drew goes off the screen: as it is left, and as it leaves for the sign-in page.
const hidePage = () => { document.documentElement.style.visibility = "hidden"; };

/** Leave for `to`: the sign-in page, or /play loaded anew. Once; the page is off the screen
 *  from here on, whether the next one comes or not. */
function leave(to) {
  if (leaving || fixture) return;
  leaving = true;
  cancelWatchdog();
  stopWatchingWorkers();
  hidePage();
  location.replace(to);
}

// --- the sticky flag -----------------------------------------------------------------------------
if (checkClassicFlag(localStorage, { params, build: GLUE, fixture, key: CLASSIC_KEY })) {
  leaving = true;
  location.replace(classic());
}

// --- the classic link: a real HTML link, before the canvas ---------------------------------------
const link = document.getElementById("classic-link");
if (link) {
  const follow = () => { link.href = classic(); };
  follow();
  document.addEventListener("photon:moved", follow);
  link.addEventListener("click", () => setClassic("chosen", "choice"));
}

// --- the screen reader's switch --------------------------------------------------------------------
// The module reads the mark when it starts, and hears each press after that (`src/page.rs`).
const reader = document.getElementById("reader-switch");
reader?.addEventListener("click", () => {
  const on = document.documentElement.toggleAttribute("data-photon-reader");
  reader.textContent = on ? "Turn off screen reader support" : "Turn on screen reader support";
  document.dispatchEvent(new Event("photon:reader"));
});

// --- a page that is left, and one restored by Back or Forward ---------------------------------------
// Before anything of the module listens: the forms end, the page is taken off the screen, and
// only then does the module write its record for a reload. A page that comes back loads itself
// anew, always: what it could read in the stores by then decides nothing (`stored.pageLeft`).
// From here on it is leaving for good: nothing it still hears (a refused request, a lost
// graphics device) may go somewhere else or change what is stored, over the load of a return.
startAnewWhenRestored(globalThis, {
  leaving: () => {
    stored.pageLeft();
    document.dispatchEvent(new Event("photon:leaving"));
  },
  hide: () => {
    leaving = true;
    hidePage();
  },
  reload: () => location.reload(),
});

// --- sign-in ---------------------------------------------------------------------------------------
// The sign-in this page starts with (`routes.js`), chosen once, here, where the page really
// becomes /play: after the classic flag, and never in a fixture page.
const startedWith = leaving || fixture ? null : chooseSignIn(authStores, Date.now());
// The module is told which store and whose, and may ask whether a token is the chosen one. Never
// the token: it reads that one store itself, and does not start from another sign-in there.
globalThis.photonSignIn = signInForModule(startedWith, authStores);
// What the page knows of its sign-in from here on (`routes.js` `followStoredSignIn`, the rule the
// web app and /play share). While it runs on the sign-in it started with, the stored one decides
// about it: when another tab has written the user's key, emptied the store, or left a sign-out
// note for the account the page holds, the page reads the stored sign-in again; the same account
// stored, it goes on, nobody or another account, it ends. Compared again when the page is visible
// again (an event may be lost) and once the module has started; the listener stands before the
// module reads. A sign-out or a sign-in made inside the page (`photon:sign-in`, `detail`: the
// account's id, empty after a sign-out) ends that: the page then runs on a sign-in of its own,
// which only its account's sign-out note ends.
//
// A page that ends does not pass its address on (`afterEndPath`), and revokes its own token if
// that is the stored one no more: best effort, the page is going.
const stored = followStoredSignIn(startedWith, authStores, (end) => {
  if (leaving) return;
  if (end.revoke) {
    try {
      fetch(...revokeRequest(end.revoke)).catch(() => {});
    } catch { /* best effort */ }
  }
  leave(afterEndPath(end, here()));
});
addEventListener("storage", (event) => stored.look(event, Date.now()));
document.addEventListener("visibilitychange", () => {
  if (document.visibilityState === "visible") stored.look({ key: null }, Date.now());
});
document.addEventListener("photon:sign-in", (event) => {
  if (event.detail) stored.signedInInside(String(event.detail));
  else stored.signedOutInside(Date.now());
});
// A load that finds nobody signed in: no page is ending, and the address is kept for the return.
if (!startedWith) leave(loginPath(here()));

// --- what the module and the renderer report -------------------------------------------------------
// A panic, or a module that cannot open its window: this build would likely fail the same way on
// the next load, so the fallback holds for this build (a day at most).
document.addEventListener("photon:fail", (event) => fallBack(event.detail || "player failed", "build"));
// A lost GPU device is not recovered here: the classic view, for this build (a day at most).
document.addEventListener("gpui:device-lost", (event) =>
  fallBack(`graphics device lost: ${event.detail}`, "build"));
// The server refused the page's token, or the module did not start from the chosen sign-in: the
// page ends, and goes by what is stored now.
document.addEventListener("photon:signed-out", () => {
  if (!leaving) leave(afterEndPath(stored.refused(Date.now()), here()));
});
// The probe passed but the renderer cannot start graphics in this browser: it will fail the same
// way on the next load, so hold the fallback for this build (a day at most) rather than download
// the bundle again on every visit.
document.addEventListener("gpui:graphics-unavailable", (event) =>
  fallBack(`graphics unavailable: ${event.detail}`, "build"));
document.addEventListener("gpui:graphics-ready", (event) => {
  document.documentElement.dataset.photonBackend = String(event.detail);
});
document.addEventListener("photon:ready", () => {
  cancelWatchdog();
  stopWatchingWorkers();
  const status = document.getElementById("play-status");
  if (status) status.textContent = "";
});
// A WebGL canvas that loses its context does not come back by itself.
document.addEventListener("webglcontextlost", () => fallBack("graphics device lost", "build"), true);
addEventListener("error", (event) => {
  const sticky = fallbackStickyForError(event.error);
  if (sticky) fallBack(`wasm: ${event.error.message}`, sticky);
});
addEventListener("unhandledrejection", (event) => {
  const sticky = fallbackStickyForError(event.reason);
  if (sticky) fallBack(`wasm: ${event.reason.message}`, sticky);
});

/** A download that answers with an error status fails like a network error. */
async function download(url) {
  const response = await fetch(url);
  if (!response.ok) throw new TypeError(`${url}: HTTP ${response.status}`);
  return response;
}

/** Compile the module from its download as the bytes arrive when it comes as
 *  `application/wasm` (the server's type), else from the whole download. */
async function compile(url) {
  const response = await download(url);
  const streams = (response.headers.get("Content-Type") ?? "").startsWith("application/wasm");
  if (streams && WebAssembly.compileStreaming) return WebAssembly.compileStreaming(response);
  return WebAssembly.compile(await response.arrayBuffer());
}

// --- the WebTransport developer switch ----------------------------------------------------------------
// `?transport=webtransport` asks for WebTransport for this tab (as the web client's switch does);
// `?transport=webrtc` drops it. Off by default: the session plays WebRTC.
const TRANSPORT_KEY = "quasar.play.transport";
try {
  if (params.get("transport") === "webtransport") sessionStorage.setItem(TRANSPORT_KEY, "webtransport");
  else if (params.has("transport")) sessionStorage.removeItem(TRANSPORT_KEY);
} catch {
  // No storage here (blocked): the switch is simply off.
}

/** With the switch on: whether this browser can play WebTransport media (WebTransport with
 *  datagrams, WebCodecs H.264 and Opus); its answer, or null. */
async function probeWebTransport() {
  try {
    if (sessionStorage.getItem(TRANSPORT_KEY) !== "webtransport") return null;
    if (typeof WebTransport !== "function" || !("datagrams" in WebTransport.prototype)) return null;
    if (typeof VideoDecoder !== "function" || typeof AudioDecoder !== "function") return null;
    const [video, audio] = await Promise.all([
      VideoDecoder.isConfigSupported({ codec: "avc1.64002a", optimizeForLatency: true }),
      AudioDecoder.isConfigSupported({ codec: "opus", sampleRate: 48000, numberOfChannels: 2 }),
    ]);
    return video.supported && audio.supported ? { h264: true, opus: true } : null;
  } catch {
    return null;
  }
}

async function boot() {
  // Check cross-origin isolation before downloading the threaded wasm bundle: without COOP/COEP
  // and SharedArrayBuffer, worker threads cannot start and the page would otherwise hang on
  // "Loading…".
  const isolationProblem = checkIsolation(THREADED);
  if (isolationProblem) {
    fallBack(isolationProblem.reason, isolationProblem.sticky);
    return;
  }
  // Probe the renderer before kicking off module compilation and font downloads: play.html has
  // already issued `<link rel="preload">` for capable browsers, while a browser without WebGPU or
  // WebGL2 fails fast without starting JS module imports or wasm streaming compilation.
  const rendererProbe = await probeRenderer();
  if (!rendererProbe) {
    fallBack("no WebGPU or WebGL2", false);
    return;
  }
  document.documentElement.dataset.photonProbe = rendererProbe.renderer;
  if (leaving) return;

  stopWatchingWorkers = watchWorkers((reason) => fallBack(reason, "build"));

  const webTransport = probeWebTransport();
  // Everything the player needs starts at once: the module compiles and the faces download in
  // parallel (each was preloaded by play.html already).
  const glueLoad = import(GLUE);
  const moduleLoad = compile(WASM);
  const fontsLoad = Promise.all(FONTS.map(async (url) => (await download(url)).arrayBuffer()));
  // Settled below or abandoned with the page: never an unhandled rejection (which would read as
  // a module this browser cannot compile).
  for (const pending of [glueLoad, moduleLoad, fontsLoad]) pending.catch(() => {});
  try {
    // Await the module first: a wasm compile/link error decides a per-build fallback
    // (`kind: "build"`), whichever download failed first. A network/fetch failure for the module
    // or a face falls back for this visit alone (`false`): the canvas has no other text to draw.
    const module = await moduleLoad;
    const [glue, fonts] = await Promise.all([glueLoad, fontsLoad]);
    if (leaving) return;
    globalThis.photonFonts = fonts;
    // This browser as a device (`routes.js`): the web app's device key, which /play's capability
    // report goes under (the row its token is bound to), and the codecs WebRTC receives here.
    // The web app is told to post its own capabilities again on its next load.
    let deviceKey = null;
    try { deviceKey = webDeviceKey(localStorage); } catch { /* storage refused */ }
    const decode = await browserDecode(globalThis.RTCRtpReceiver, navigator.mediaCapabilities);
    globalThis.photonDevice = Object.freeze(buildDeviceFacts(deviceKey, decode, rendererProbe));
    if (deviceKey) {
      try { clearProbeStamps(localStorage); } catch { /* storage refused */ }
    }
    const probe = await webTransport;
    if (probe) globalThis.photonWebTransport = probe;
    // Arm the startup watchdog only once the wasm/font downloads have completed, so slow links
    // are not forced back to the classic view; pauses automatically while the tab is hidden.
    cancelWatchdog = startWatchdog((reason) => fallBack(reason, false));
    dropHeldKeys(globalThis);
    keepTabInSession(globalThis, document.documentElement);
    media.install(glue);
    await glue.default({ module_or_path: module });
    stored.look({ key: null }, Date.now());
    media.start(glue);
  } catch (error) {
    fallBack(`could not start: ${error?.message ?? error}`, fallbackStickyForError(error));
  }
}

// @DEV_REPORT_START@
// `?report`: only in `--fixtures` builds (stripped from production builds by build-play.sh).
// For measurements in browsers that cannot be automated (scripts/web/serve-play.py logs it;
// the real server has no such route). What the page knows 15 s after start, or once the library
// is usable.
if ("@FIXTURES@" === "1" && params.has("report")) {
  const send = () => {
    const body = JSON.stringify({
      ua: navigator.userAgent,
      href: location.href,
      crossOriginIsolated: self.crossOriginIsolated,
      data: { ...document.documentElement.dataset },
    });
    fetch("/__dev/report", { method: "POST", body, headers: { "Content-Type": "application/json" } })
      .catch(() => {});
  };
  const started = performance.now();
  const timer = setInterval(() => {
    const data = document.documentElement.dataset;
    const done = data.photonLibraryMs || (fixture && data.photonReady) || data.photonFailed;
    if (done || performance.now() - started > 15000) {
      clearInterval(timer);
      send();
    }
  }, 250);
}
// @DEV_REPORT_END@

if (!leaving) boot();
