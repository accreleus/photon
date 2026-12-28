// A built /play in a headless browser of its own, over fake-quasar on this Mac's own address: what check-play-drawing.mjs and
// check-play-a11y.mjs share. Nothing here judges anything.
import { spawn } from "node:child_process";
import { createPrivateKey } from "node:crypto";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import http from "node:http";
import https from "node:https";
import net from "node:net";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { pageScript } from "./page.mjs";
import { SIZE, VIDEO, listeningFault } from "./rules.mjs";

export const REPO = resolve(dirname(fileURLToPath(import.meta.url)), "../../..");
/** The sign-in form shows the server's address, so the port is part of the picture. */
export const PORT = 48434;
export const NOW = Date.parse("2026-11-25T12:00:30Z");
export const TOKEN = "made-up-token";
export const USER = {
  id: "f0000000-0000-4000-8000-000000000001", email: "player@fake-quasar.example", username: "fakeplayer", role: "user",
};
const FLAGS = [
  "--headless=new", "--remote-debugging-port=0", "--remote-debugging-address=127.0.0.1", "--no-first-run",
  "--no-default-browser-check", "--use-mock-keychain", "--password-store=basic", "--mute-audio", "--hide-scrollbars",
  // The browser listens for nobody but this Mac, which listeningFault checks. That it talks to nobody else is only asked
  // for here, not checked: no name resolves, and its own services stay off. /play asks WebRTC for its codecs,
  // which makes Chrome listen on UDP *:5353 for the names it gives to local addresses; and no search for Cast devices.
  "--disable-features=WebRtcHideLocalIpsWithMdns,MediaRouter",
  "--host-resolver-rules=MAP * ~NOTFOUND , EXCLUDE 127.0.0.1", "--disable-background-networking",
  "--disable-component-update", "--disable-sync", "--ignore-certificate-errors",
  "--force-dark-mode", "--force-device-scale-factor=1", "--force-color-profile=srgb", "--window-size=1000,787",
  "--autoplay-policy=no-user-gesture-required", "--enable-unsafe-webgpu", "--enable-unsafe-swiftshader",
];

const children = new Set();
const scratch = mkdtempSync(join(tmpdir(), "play-browser-"));
process.on("exit", () => {
  for (const child of children) child.kill("SIGKILL");
  rmSync(scratch, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 });
});
for (const signal of ["SIGINT", "SIGTERM", "SIGHUP"]) process.on(signal, () => process.exit(130));

/** A request that the browser never answered. */
class Hang extends Error {}
const ANSWER_LIMIT = 10_000;

export const sleep = (ms) => new Promise((done) => setTimeout(done, ms));

function start(command, args, env = {}) {
  const child = spawn(command, args, { stdio: ["ignore", "pipe", "pipe"], env: { ...process.env, ...env } });
  children.add(child);
  child.on("exit", () => children.delete(child));
  child.words = "";
  for (const stream of [child.stdout, child.stderr]) {
    stream.on("data", (data) => (child.words = (child.words + data).slice(-8000)));
  }
  return child;
}

/** The end of what a program said, for a message. */
const lastWords = (child) => child.words.trim().slice(-600) || "nothing";

async function stop(child) {
  if (!children.has(child)) return;
  const ended = new Promise((done) => child.once("exit", done));
  child.kill("SIGTERM");
  await Promise.race([ended, sleep(3000)]);
  child.kill("SIGKILL");
}

/** Waits until a program has said something that fits `pattern`. */
async function said(child, pattern, what) {
  let failed = null;
  child.on("error", (error) => (failed = error));
  for (const from = Date.now(); Date.now() - from < 30_000; await sleep(20)) {
    const match = pattern.exec(child.words);
    if (match) return match;
    if (failed) throw new Error(`${what} did not start: ${failed.message}`);
    if (children.has(child)) continue;
    await sleep(100); // its last words may still be on their way
    throw new Error(`${what} ended at once and said: ${lastWords(child)}`);
  }
  throw new Error(`${what} did not start in 30 s and said: ${lastWords(child)}`);
}

const freePort = () =>
  new Promise((found) => {
    const server = net.createServer().listen(0, "127.0.0.1", () => {
      const { port } = server.address();
      server.close(() => found(port));
    });
  });

/** fake-quasar, serve-play.py before it, and https before both: /play signs in only over https. */
export async function serve(bundle, fakeQuasar) {
  const tls = mkdtempSync(join(scratch, "tls-"));
  const fake = start(fakeQuasar, ["--fixtures", join(REPO, "fixtures/fake-quasar"), "--token", TOKEN, "--tls-dir", tls]);
  const { api } = JSON.parse((await said(fake, /^\{.*\}$/m, "fake-quasar"))[0]);
  const port = await freePort();
  const web = start("python3", [
    "-B", join(REPO, "scripts/web/serve-play.py"), "--dir", bundle, "--port", String(port), "--api", api, "--token", TOKEN,
  ]);
  await said(web, /http:\S+/, "serve-play.py");
  const cert = readFileSync(join(tls, "leaf.pem"));
  const key = createPrivateKey({ key: readFileSync(join(tls, "leaf.key.der")), format: "der", type: "pkcs8" })
    .export({ format: "pem", type: "pkcs8" });
  const front = https.createServer({ cert, key }, (request, answer) => {
    const { url: path, method, headers } = request;
    const onward = http.request({ host: "127.0.0.1", port, path, method, headers }, (response) => {
      answer.writeHead(response.statusCode, response.rawHeaders);
      response.pipe(answer);
    });
    onward.on("error", () => answer.destroy());
    request.pipe(onward);
  });
  await new Promise((ready, fail) => {
    front.on("error", (error) => fail(new Error(`port ${PORT} is needed and not free (${error.code})`)));
    front.listen(PORT, "127.0.0.1", ready);
  });
  return {
    words: () => `\nserve-play.py said last: ${lastWords(web)}\nfake-quasar said last: ${lastWords(fake)}`,
    async stop() {
      front.close();
      front.closeAllConnections();
      await stop(web);
      await stop(fake);
    },
  };
}

/** A new browser with a new profile, and its one page over the DevTools protocol. */
export async function openPage(chrome, metal) {
  const flags = metal ? FLAGS : [...FLAGS, "--use-webgpu-adapter=swiftshader"];
  const own = mkdtempSync(join(scratch, "browser-"));
  // Chrome leaves folders in the temporary folder, which it does not take from TMPDIR.
  const browser = start(chrome, [...flags, `--user-data-dir=${join(own, "profile")}`, "about:blank"], { MAC_CHROMIUM_TMPDIR: own });
  const socket = new WebSocket((await said(browser, /DevTools listening on (ws:\S+)/, "the browser"))[1]);
  await new Promise((open, fail) => {
    socket.onopen = open;
    socket.onerror = () => fail(new Error("the browser's DevTools socket did not open"));
  });
  const waiting = new Map();
  const log = [];
  let last = 0;
  socket.onmessage = ({ data }) => {
    const { id, error, result, method, params } = JSON.parse(data);
    if (id) {
      if (!waiting.has(id)) return;
      const { done, fail, late } = waiting.get(id);
      clearTimeout(late);
      waiting.delete(id);
      if (error) fail(new Error(error.message));
      else done(result);
    } else if (method === "Runtime.consoleAPICalled") {
      log.push(params.args.map((part) => part.value ?? part.description).join(" "));
    } else if (method === "Runtime.exceptionThrown") {
      log.push(params.exceptionDetails.exception?.description ?? params.exceptionDetails.text);
    }
  };
  socket.onclose = () => {
    for (const { fail } of waiting.values()) fail(new Error("the browser closed"));
  };
  const call = (method, params = {}, sessionId = undefined) =>
    new Promise((done, fail) => {
      const id = ++last;
      const late = setTimeout(() => {
        waiting.delete(id);
        fail(new Hang(`the page hangs: no answer to ${method} in ${ANSWER_LIMIT / 1000} s`));
      }, ANSWER_LIMIT);
      waiting.set(id, { done, fail, late });
      socket.send(JSON.stringify({ id, method, params, sessionId }));
    });
  const { targetInfos } = await call("Target.getTargets");
  const { targetId } = targetInfos.find((target) => target.type === "page");
  const { sessionId } = await call("Target.attachToTarget", { targetId, flatten: true });
  const send = (method, params) => call(method, params, sessionId);

  const page = {
    send,
    async evaluate(expression) {
      const answer = await send("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true });
      if (answer.exceptionDetails) throw new Error(answer.exceptionDetails.exception?.description);
      return answer.result.value;
    },
    async until(expression, what, limit = 12_000) {
      for (const from = Date.now(); Date.now() - from < limit; await sleep(100)) {
        const holds = await page.evaluate(expression).catch((error) => {
          if (error instanceof Hang) throw error;
          return false;
        });
        if (holds) return;
      }
      throw new Error(`${what} did not come in ${limit / 1000} s; the page's last words: ${log.slice(-6).join(" | ") || "none"}`);
    },
    /** `data-<name>` on the document, which is how /play tells how far it is. */
    mark: (name, what, limit) => page.until(`document.documentElement.dataset.${name} !== undefined`, what, limit),
    async go(path) {
      const { errorText } = await send("Page.navigate", { url: `https://127.0.0.1:${PORT}${path}` });
      if (errorText) throw new Error(`${path} did not load: ${errorText}`);
    },
    async move([x, y]) {
      await send("Input.dispatchMouseEvent", { type: "mouseMoved", x, y });
    },
    async press([x, y]) {
      await page.move([x, y]);
      for (const type of ["mousePressed", "mouseReleased"]) {
        await send("Input.dispatchMouseEvent", { type, x, y, button: "left", clickCount: 1 });
      }
    },
    async shot() {
      return Buffer.from((await send("Page.captureScreenshot", { format: "png" })).data, "base64");
    },
    /** The picture once two in a row are equal and `wanted` holds; at the limit, the last one that was still. */
    async still(name, wanted = () => true) {
      let still = null;
      let before = await page.shot();
      for (const from = Date.now(); Date.now() - from < 12_000;) {
        await sleep(300);
        const now = await page.shot();
        if (now.equals(before)) {
          still = now;
          if (wanted(now)) return now;
        }
        before = now;
      }
      if (still) return still;
      throw new Error(`${name}: the screen does not come to rest`);
    },
    listeningFault: () => listeningFault(browser.pid, own),
    async close() {
      await call("Browser.close").catch(() => {});
      await stop(browser);
    },
  };

  await send("Runtime.enable");
  await send("Page.enable");
  const { userAgent } = await call("Browser.getVersion");
  await send("Emulation.setDeviceMetricsOverride", { ...SIZE, deviceScaleFactor: 1, mobile: false });
  await send("Emulation.setUserAgentOverride", {
    userAgent: userAgent.replace(/\([^)]*\)/, "(X11; Linux x86_64)").replace("Headless", ""),
    platform: "Linux x86_64",
    acceptLanguage: "en-US",
  });
  await send("Emulation.setTimezoneOverride", { timezoneId: "UTC" });
  await send("Emulation.setLocaleOverride", { locale: "en-US" });
  await send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-color-scheme", value: "dark" }] });
  await send("Page.addScriptToEvaluateOnNewDocument", { source: pageScript({ now: NOW, video: VIDEO, ...SIZE }) });
  return page;
}
