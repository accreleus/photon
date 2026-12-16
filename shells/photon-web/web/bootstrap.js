// The /play document's bootstrap (#23). No inline script: the page loads this module, which
// decides whether this browser runs the GPUI player at all, and falls back to the classic web
// app (`/app`) on any failure, and remembers it (`localStorage`) until `?classic=0` clears it:
// for good when this browser cannot run the player (no renderer, graphics that cannot start, a
// module it cannot compile or link); for this build, and at most a day, when the player failed
// here (a panic, a wasm trap, a lost GPU device or WebGL context). A download that fails with a
// network error falls back for this visit alone.
//
// @GLUE@, @WASM@, @WORKER@, @ROUTES@, @STARTUP@, @MEDIA@, @FONTS@, @FIXTURES@ and @THREADS@ are
// filled in by scripts/web/build-play.sh with the hashed /play/assets/ URLs.
import {
  CLASSIC_KEY, classicPath, loginPath, webToken, TOKEN_KEY, EXPIRES_KEY, USER_KEY,
  webDeviceKey, clearProbeStamps, browserDecode,
} from "@ROUTES@";
import { checkIsolation, watchWorkers, startWatchdog } from "@STARTUP@";
import * as media from "@MEDIA@";

const GLUE = "@GLUE@";
const WASM = "@WASM@";
const THREADED = "@THREADS@" === "1";
// The faces the canvas draws with: separate assets, so the module carries none (src/fonts.rs).
const FONTS = "@FONTS@".split(" ").filter(Boolean);
// The worker script every thread starts from; the module reads it from here.
globalThis.photonPlay = Object.freeze({ worker: "@WORKER@" });

const here = location.pathname + location.search;
const classic = classicPath(location.pathname);
const params = new URLSearchParams(location.search);
// Fixture pages exist only in a `--fixtures` build; elsewhere the parameter means nothing.
const fixture = "@FIXTURES@" === "1" && params.has("fixture");
// `?stay`: never leave on a failure (diagnosis: the console keeps the error and its stack).
const stay = fixture || params.has("stay");
let leaving = false;
let cancelWatchdog = () => {};
let stopWatchingWorkers = () => {};

// How long a failure of this build keeps the classic view (`kind: "build"`): long enough that a
// failing build does not fail on every load, short enough that a one-off (a GPU reset on resume)
// does not keep the player away for good. A new build clears it at once.
const BUILD_FAILURE_MS = 24 * 60 * 60 * 1000;

/** The sticky flag. `kind`: "browser" (this browser cannot run the player: for good) or "build"
 *  (this build failed here: until a new build, or [BUILD_FAILURE_MS]). */
function setClassic(reason, kind = "browser") {
  try {
    localStorage.setItem(CLASSIC_KEY, JSON.stringify({
      reason, kind, build: GLUE, at: new Date().toISOString(),
    }));
  } catch {
    // Storage refused (private mode): the fallback still happens, just not sticky.
  }
}

/** Fall back to the classic web app; `sticky`: false (this visit), "browser" or "build"
 *  ([setClassic]). */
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
  location.replace(classic);
}

/** Sign in, then back here. `refused`: the server refused the token, which is dropped from both
 *  stores first, so a sign-in page that returns at once to `next` when it sees one cannot loop. */
function signIn(refused = false) {
  if (leaving || fixture) return;
  leaving = true;
  cancelWatchdog();
  stopWatchingWorkers();
  if (refused) {
    for (const store of [localStorage, sessionStorage]) {
      try {
        for (const key of [TOKEN_KEY, EXPIRES_KEY, USER_KEY]) store.removeItem(key);
      } catch { /* storage refused */ }
    }
  }
  location.replace(loginPath(here));
}

// --- the sticky flag -----------------------------------------------------------------------------
if (params.get("classic") === "0") {
  try { localStorage.removeItem(CLASSIC_KEY); } catch { /* nothing stored */ }
} else if (params.get("classic") === "1") {
  setClassic("asked for");
}
let sticky = null;
try { sticky = localStorage.getItem(CLASSIC_KEY); } catch { /* storage refused */ }
if (sticky) {
  // A build's own failure holds only for that build, and not for ever.
  let flag = null;
  try { flag = JSON.parse(sticky); } catch { /* an older, plain flag: for good */ }
  const age = Date.now() - Date.parse(flag?.at ?? "");
  if (flag?.kind === "build" && (flag.build !== GLUE || !(age >= 0 && age < BUILD_FAILURE_MS))) {
    sticky = null;
    try { localStorage.removeItem(CLASSIC_KEY); } catch { /* nothing stored */ }
  }
}
if (sticky && !fixture) {
  leaving = true;
  location.replace(classic);
}

// --- the classic link: a real HTML link, before the canvas ---------------------------------------
const link = document.getElementById("classic-link");
if (link) {
  link.href = classic;
  link.addEventListener("click", () => setClassic("chosen"));
}

// --- sign-in ---------------------------------------------------------------------------------------
if (!leaving && !fixture && !webToken([localStorage, sessionStorage], Date.now())) {
  signIn();
}
// Signed out in another tab (the persistent store is shared; sessionStorage is per tab).
// Only when no store holds a usable token any more (this tab's sessionStorage may).
addEventListener("storage", (event) => {
  if (event.key !== TOKEN_KEY && event.key !== null) return; // null: localStorage.clear()
  if (!webToken([localStorage, sessionStorage], Date.now())) signIn();
});

// --- what the module and the renderer report -------------------------------------------------------
// A panic, or a module that cannot open its window: this build would likely fail the same way on
// the next load, so the fallback holds for this build (a day at most).
document.addEventListener("photon:fail", (event) => fallBack(event.detail || "player failed", "build"));
// A lost GPU device is not recovered here: the classic view, for this build (a day at most).
document.addEventListener("gpui:device-lost", (event) =>
  fallBack(`graphics device lost: ${event.detail}`, "build"));
document.addEventListener("photon:signed-out", () => signIn(true));
document.addEventListener("gpui:graphics-unavailable", (event) =>
  fallBack(`graphics unavailable: ${event.detail}`, "browser"));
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
  if (event.error instanceof WebAssembly.RuntimeError) fallBack(`wasm: ${event.error.message}`, "build");
});
addEventListener("unhandledrejection", (event) => {
  if (event.reason instanceof WebAssembly.CompileError) fallBack(`wasm: ${event.reason.message}`, "browser");
  else if (event.reason instanceof WebAssembly.RuntimeError) fallBack(`wasm: ${event.reason.message}`, "build");
});

// --- the renderer probe ----------------------------------------------------------------------------
/** Which backend gpui_web will get: a real WebGPU adapter, else WebGL2, else none. */
async function probeRenderer() {
  if (typeof WebAssembly !== "object") return null;
  if (navigator.gpu) {
    try {
      const adapter = await navigator.gpu.requestAdapter();
      if (adapter) return "webgpu";
    } catch {
      // Fall through to WebGL2.
    }
  }
  try {
    const gl = document.createElement("canvas").getContext("webgl2");
    if (gl) {
      gl.getExtension("WEBGL_lose_context")?.loseContext();
      return "webgl2";
    }
  } catch {
    // No WebGL2 either.
  }
  return null;
}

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
  stopWatchingWorkers = watchWorkers((reason) => fallBack(reason, "build"));

  const webTransport = probeWebTransport();
  // Everything the player needs starts at once: the module compiles and the faces download while
  // the renderer probe runs (each was preloaded by play.html already).
  const glueLoad = import(GLUE);
  const moduleLoad = compile(WASM);
  const fontsLoad = Promise.all(FONTS.map(async (url) => (await download(url)).arrayBuffer()));
  // Settled below or abandoned with the page: never an unhandled rejection (which would read as
  // a module this browser cannot compile).
  for (const pending of [glueLoad, moduleLoad, fontsLoad]) pending.catch(() => {});
  const renderer = await probeRenderer();
  if (!renderer) {
    fallBack("no WebGPU or WebGL2", "browser");
    return;
  }
  document.documentElement.dataset.photonProbe = renderer;
  if (leaving) return;
  try {
    // The module first: a module this browser cannot compile is what decides a lasting fallback,
    // whichever download failed first. A face that cannot be fetched fails the visit, as the
    // module's own download would: the canvas has no other text to draw with.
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
    globalThis.photonDevice = Object.freeze({ key: deviceKey, ...decode });
    if (deviceKey) {
      try { clearProbeStamps(localStorage); } catch { /* storage refused */ }
    }
    const probe = await webTransport;
    if (probe) globalThis.photonWebTransport = probe;
    // Arm the startup watchdog only once the wasm/font downloads have completed, so slow links
    // are not forced back to the classic view; pauses automatically while the tab is hidden.
    cancelWatchdog = startWatchdog((reason) => fallBack(reason, false));
    media.install(glue);
    await glue.default({ module_or_path: module });
    media.start(glue);
  } catch (error) {
    // A module this browser cannot compile or link is for good; a failed download is not.
    const cannot = error instanceof WebAssembly.CompileError || error instanceof WebAssembly.LinkError;
    fallBack(`could not start: ${error?.message ?? error}`, cannot && "browser");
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
