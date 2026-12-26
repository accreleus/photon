#!/usr/bin/env node
// Looks at what a built /play draws (#434); docs/web/README.md, "What /play draws", says when, how and why.
import { spawn } from "node:child_process";
import { createPrivateKey } from "node:crypto";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import http from "node:http";
import https from "node:https";
import net from "node:net";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";
import { pageScript } from "./play-drawing/page.mjs";
import {
  CHROME_VERSION, GPU, SCREENS, SIZE, VIDEO, adapterFault, browserFault, decodePng, judge, listeningFault, pictureFault,
  readBundle, readPictures, renew, twinFault,
} from "./play-drawing/rules.mjs";

const REPO = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
const PICTURES = join(REPO, "scripts/web/play-drawing");
const HELP = `Draws four screens of a built /play in a headless Chrome and compares them with the committed pictures.

  scripts/web/check-play-drawing.mjs --chrome CHROME [--bundle DIR]          compare with the committed pictures
  scripts/web/check-play-drawing.mjs --chrome CHROME [--bundle DIR] --renew  make the committed pictures anew
  scripts/web/check-play-drawing.mjs --chrome CHROME [--bundle DIR] --metal OTHER
                                                                             compare two bundles, drawn by this Mac's GPU
When to run it, the setup, and what it does not catch: docs/web/README.md, "What /play draws".

  --chrome PATH       Chrome for Testing ${CHROME_VERSION}, exactly (or PHOTON_CHROME)
  --bundle DIR        what scripts/web/build-play.sh wrote (default target/play-web)
  --fake-quasar PATH  the stand-in server (default shells/photon/target/debug/fake-quasar;
                      cd shells/photon && cargo build --locked -p fake-quasar)
  --out DIR           where the drawn pictures go (default target/play-drawing)

Exit status: 0 the same, 1 a difference or a failed rule, 2 wrong usage.`;

/** The sign-in form shows the server's address, so the port is part of the picture. */
const PORT = 48434;
const NOW = Date.parse("2026-11-25T12:00:30Z");
const TOKEN = "made-up-token";
const USER = {
  id: "f0000000-0000-4000-8000-000000000001", email: "player@fake-quasar.example", username: "fakeplayer", role: "user",
};
/** Where the check presses, in the pictures' own pixels. Change them when a screen's layout moves. */
const PRESS = { play: [116, 308], accountMenu: [944, 28], signOut: [773, 224], nothing: [2, 698] };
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
let scratch = null;
process.on("exit", () => {
  for (const child of children) child.kill("SIGKILL");
  if (scratch) rmSync(scratch, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 });
});
for (const signal of ["SIGINT", "SIGTERM", "SIGHUP"]) process.on(signal, () => process.exit(130));

/** A request that the browser never answered. */
class Hang extends Error {}
const ANSWER_LIMIT = 10_000;

const sleep = (ms) => new Promise((done) => setTimeout(done, ms));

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
async function serve(bundle, fakeQuasar) {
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
async function openPage(chrome, metal) {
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

/** Each screen: how to get there from any other, and its picture. */
const DRAW = {
  async home(page) {
    await page.go("/play");
    await page.mark("photonReady", "home: the first frame");
    await page.mark("photonLibraryMs", "home: the library");
    await page.move(PRESS.nothing);
    await sleep(400);
    return page.still("home");
  },
  async account(page) {
    await page.go("/play/account");
    await page.mark("photonReady", "account: the first frame");
    await page.move(PRESS.nothing);
    await sleep(400);
    return page.still("account");
  },
  async session(page) {
    await DRAW.home(page);
    await page.press(PRESS.play);
    await page.mark("photonSession", `session: a session after a press on Play at ${PRESS.play}`);
    await page.move(PRESS.nothing);
    // The hint stays for 3 s and appears with the first picture of the video.
    return page.still("session", (png) => pictureFault("session", decodePng(png)) === null);
  },
  async "sign-in"(page) {
    await DRAW.home(page);
    await page.press(PRESS.accountMenu);
    await sleep(700);
    await page.press(PRESS.signOut);
    await page.until("localStorage.getItem('quasar.auth.token') === null", `sign-in: a sign-out after a press at ${PRESS.signOut}`);
    await page.move(PRESS.nothing);
    await sleep(1200);
    return page.still("sign-in");
  },
};

/** All four screens of one bundle, in a browser and with servers of their own. */
async function draw(bundle, { chrome, fakeQuasar, metal }) {
  const servers = await serve(bundle, fakeQuasar);
  const page = await openPage(chrome, metal);
  // A socket may open late: the one on port 5353 comes with the first load of /play, not with the browser.
  const staysLocal = () => {
    const fault = page.listeningFault();
    if (fault) throw new Error(fault);
  };
  try {
    await page.go("/login");
    await page.until("document.readyState === 'complete' && location.pathname === '/login'", "the sign-in's stand-in page");
    const adapter = await page.evaluate(`navigator.gpu?.requestAdapter().then((found) =>
      found && { vendor: found.info.vendor, architecture: found.info.architecture })`);
    const fault = adapterFault(adapter, metal);
    if (fault) throw new Error(fault);
    staysLocal();
    // The player's worker has the real clock, so the sign-in must last for years.
    const signIn = {
      token: TOKEN, expires_at: "2036-01-01T00:00:00.000Z", user: JSON.stringify(USER), signed_in_at: String(NOW),
    };
    await page.evaluate(`for (const [key, value] of Object.entries(${JSON.stringify(signIn)}))
      localStorage.setItem("quasar.auth." + key, value)`);
    const drawn = {};
    for (const name of SCREENS) {
      drawn[name] = await DRAW[name](page);
      staysLocal();
    }
    return drawn;
  } catch (error) {
    throw new Error(error.message + servers.words());
  } finally {
    await page.close();
    await servers.stop();
  }
}

function save(drawn, directory) {
  mkdirSync(directory, { recursive: true });
  for (const [name, png] of Object.entries(drawn)) writeFileSync(join(directory, `${name}.png`), png);
  return directory;
}

function finish(faults) {
  for (const fault of faults) console.error(`FAIL ${fault}`);
  process.exit(faults.length ? 1 : 0);
}

async function main() {
  let options;
  try {
    options = parseArgs({
      options: {
        help: { type: "boolean", short: "h" }, renew: { type: "boolean" }, metal: { type: "string" },
        chrome: { type: "string", default: process.env.PHOTON_CHROME ?? "" },
        bundle: { type: "string", default: join(REPO, "target/play-web") },
        "fake-quasar": { type: "string", default: join(REPO, "shells/photon/target/debug/fake-quasar") },
        out: { type: "string", default: join(REPO, "target/play-drawing") },
      },
    }).values;
    if (options.renew && options.metal !== undefined) throw new Error("--renew and --metal do not go together");
  } catch (error) {
    console.error(`${error.message}\n\n${HELP}`);
    process.exit(2);
  }
  if (options.help) {
    console.log(HELP);
    return;
  }

  const metal = options.metal !== undefined;
  const committed = options.renew || metal ? { pictures: null, faults: [] } : readPictures(PICTURES);
  const faults = [browserFault(options.chrome), ...committed.faults].filter(Boolean);
  const bundles = (metal ? [options.bundle, options.metal] : [options.bundle]).map(readBundle);
  faults.push(...bundles.map(({ fault }) => fault).filter(Boolean));
  if (metal && !faults.length) faults.push(...[twinFault(...bundles)].filter(Boolean));
  if (!existsSync(options["fake-quasar"])) faults.push(`no fake-quasar: there is no file ${options["fake-quasar"]}`);
  if (typeof WebSocket === "undefined") faults.push(`Node ${process.version} is too old: the check needs 22 or later`);
  if (process.platform !== "darwin") faults.push("not a Mac: the pictures are made and compared on a Mac only");
  if (faults.length) finish(faults);

  console.log(`drawing ${bundles.map(({ module }) => module).join(" and ")}`);
  scratch = mkdtempSync(join(tmpdir(), "play-drawing-"));
  const from = Date.now();
  const tools = { chrome: options.chrome, fakeQuasar: options["fake-quasar"], metal };
  const drawn = await draw(options.bundle, tools);
  const saved = [save(drawn, options.out)];
  let result;
  if (options.renew) {
    const again = await draw(options.bundle, tools);
    saved.push(save(again, join(options.out, "again")));
    result = { faults: renew(drawn, again, PICTURES), notes: [] };
  } else if (metal) {
    const other = await draw(options.metal, tools);
    saved.push(save(other, join(options.out, "other")));
    result = judge(drawn, other, GPU);
  } else {
    result = judge(drawn, committed.pictures);
  }
  for (const note of result.notes) console.log(`ok   ${note}`);
  console.log(`drawn in ${((Date.now() - from) / 1000).toFixed(0)} s: ${saved.join(", ")}`);
  if (options.renew && !result.faults.length) {
    console.log(`New pictures are in ${PICTURES}. LOOK AT ALL FOUR before you commit them:`);
    for (const name of SCREENS) console.log(`  ${join(PICTURES, `${name}.png`)}`);
  }
  finish(result.faults);
}

main().catch((error) => finish([error.message]));
