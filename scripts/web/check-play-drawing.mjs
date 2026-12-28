#!/usr/bin/env node
// Looks at what a built /play draws (#434); docs/web/README.md, "What /play draws", says when, how and why.
import { existsSync, mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { parseArgs } from "node:util";
import { NOW, REPO, TOKEN, USER, openPage, serve, sleep } from "./play-drawing/browser.mjs";
import {
  CHROME_VERSION, GPU, SCREENS, adapterFault, browserFault, decodePng, judge, pictureFault, readBundle, readPictures, renew,
  twinFault,
} from "./play-drawing/rules.mjs";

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

/** Where the check presses, in the pictures' own pixels. Change them when a screen's layout moves. */
const PRESS = { play: [116, 308], accountMenu: [944, 28], signOut: [773, 224], nothing: [2, 698] };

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
