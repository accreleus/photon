// The /play document's bootstrap (#23). No inline script: the page loads this module, which
// decides whether this browser runs the GPUI player at all, and falls back to the classic web
// app (`/app`) on any failure, for good (a sticky flag), until `?classic=0` clears it.
//
// @GLUE@, @WASM@, @WORKER@ and @ROUTES@ are filled in by scripts/web/build-play.sh with the hashed
// /play/assets/ URLs.
import { CLASSIC_KEY, classicPath, loginPath, webToken, TOKEN_KEY } from "@ROUTES@";

const GLUE = "@GLUE@";
const WASM = "@WASM@";
// The worker script every thread starts from; the module reads it from here.
globalThis.photonPlay = Object.freeze({ worker: "@WORKER@" });

const here = location.pathname + location.search;
const classic = classicPath(location.pathname);
const params = new URLSearchParams(location.search);
const fixture = params.has("fixture");
// `?stay`: never leave on a failure (diagnosis: the console keeps the error and its stack).
const stay = fixture || params.has("stay");
let leaving = false;

function setClassic(reason) {
  try {
    localStorage.setItem(CLASSIC_KEY, JSON.stringify({ reason, at: new Date().toISOString() }));
  } catch {
    // Storage refused (private mode): the fallback still happens, just not sticky.
  }
}

/** Fall back to the classic web app for good: any failure of the renderer or the module. */
function fallBack(reason) {
  if (leaving) return;
  leaving = true;
  console.warn(`photon-web: falling back to the classic view (${reason})`);
  if (stay) {
    // A fixture page is a test fixture, and `?stay` is diagnosis: say why on the page instead
    // of leaving it.
    document.documentElement.dataset.photonFailed = String(reason);
    return;
  }
  setClassic(String(reason));
  location.replace(classic);
}

function signIn() {
  if (leaving || fixture) return;
  leaving = true;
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
addEventListener("storage", (event) => {
  if (event.key === TOKEN_KEY && !event.newValue) signIn();
  if (event.key === null) signIn(); // localStorage.clear()
});

// --- what the module and the renderer report -------------------------------------------------------
document.addEventListener("photon:fail", (event) => fallBack(event.detail || "player failed"));
document.addEventListener("photon:signed-out", signIn);
document.addEventListener("gpui:graphics-unavailable", (event) =>
  fallBack(`graphics unavailable: ${event.detail}`));
document.addEventListener("gpui:graphics-ready", (event) => {
  document.documentElement.dataset.photonBackend = String(event.detail);
});
document.addEventListener("photon:ready", () => {
  const status = document.getElementById("play-status");
  if (status) status.textContent = "";
});
// A WebGL canvas that loses its context does not come back by itself.
document.addEventListener("webglcontextlost", () => fallBack("graphics device lost"), true);
addEventListener("error", (event) => {
  if (event.error instanceof WebAssembly.RuntimeError) fallBack(`wasm: ${event.error.message}`);
});
addEventListener("unhandledrejection", (event) => {
  if (event.reason instanceof WebAssembly.RuntimeError || event.reason instanceof WebAssembly.CompileError) {
    fallBack(`wasm: ${event.reason.message}`);
  }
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

async function boot() {
  const renderer = await probeRenderer();
  if (!renderer) {
    fallBack("no WebGPU or WebGL2");
    return;
  }
  document.documentElement.dataset.photonProbe = renderer;
  if (leaving) return;
  try {
    const glue = await import(GLUE);
    await glue.default({ module_or_path: WASM });
  } catch (error) {
    fallBack(`could not start: ${error?.message ?? error}`);
  }
}

// `?report`: for measurements in browsers that cannot be automated (scripts/web/serve-play.py
// logs it; the real server answers 404). What the page knows 15 s after start, or once the
// library is usable.
if (params.has("report")) {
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

if (!leaving) boot();
