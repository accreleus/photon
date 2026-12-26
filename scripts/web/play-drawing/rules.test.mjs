// node --test scripts/web/play-drawing/rules.test.mjs — the rules of scripts/web/check-play-drawing.mjs on made-up pictures,
// without a browser: what must pass, what must fail and with which message.
import { after, test } from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { chmodSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { deflateSync } from "node:zlib";
import {
  CHROME_VERSION, GPU, HINT, SCREENS, SIZE, VIDEO,
  adapterFault, browserFault, compare, decodePng, family, judge, listeningFault, pictureFault, readBundle, readPictures, renew, socketFault,
  twinFault,
} from "./rules.mjs";

const here = dirname(fileURLToPath(import.meta.url));
const scratch = mkdtempSync(join(tmpdir(), "play-drawing-test-"));
after(() => rmSync(scratch, { recursive: true, force: true }));
const folder = () => mkdtempSync(join(scratch, "pictures-"));

const DARK = [12, 14, 20];
const CARD = [24, 28, 36];
const WHITE = [250, 250, 255];
const GREY = [120, 124, 136];
/** The letter K, 5 by 7, as the made-up pictures write it. */
const K = ["#...#", "#..#.", "#.#..", "##...", "#.#..", "#..#.", "#...#"];

function blank(colour = DARK, { width, height } = SIZE) {
  const rgb = new Uint8Array(width * height * 3);
  for (let i = 0; i < rgb.length; i += 3) rgb.set(colour, i);
  return { width, height, rgb };
}

function box(picture, left, top, right, bottom, paint) {
  for (let y = top; y < bottom; y++) {
    for (let x = left; x < right; x++) {
      const at = (y * picture.width + x) * 3;
      const now = [...picture.rgb.subarray(at, at + 3)];
      picture.rgb.set(typeof paint === "function" ? paint(now) : paint, at);
    }
  }
  return picture;
}

function write(picture, left, top, letters, colour) {
  for (let n = 0; n < letters; n++) {
    K.forEach((row, y) => [...row].forEach((mark, x) => {
      if (mark === "#") box(picture, left + n * 7 + x, top + y, left + n * 7 + x + 1, top + y + 1, colour);
    }));
  }
  return picture;
}

/** A screen with a card, a white button of 168 by 40 with a word on it, and a line of small grey text. */
function screen({ letters = 12, textAt = 40, text = GREY, button = WHITE } = {}) {
  const picture = box(blank(), 20, 60, 600, 400, CARD);
  box(picture, 34, 288, 202, 328, button);
  write(picture, 100, 304, 4, DARK);
  return write(picture, textAt, 100, letters, text);
}

/** The video's four quarters, with the half-transparent hint over them or without. */
function session({ hint = true } = {}) {
  const [x, y] = [SIZE.width / 2, SIZE.height / 2];
  const picture = blank();
  VIDEO.forEach((colour, i) => {
    const [left, top] = [(i % 2) * x, (i >> 1) * y];
    box(picture, left, top, left + x, top + y, colour);
  });
  if (!hint) return picture;
  box(picture, HINT.left, HINT.top, HINT.right, HINT.bottom, (now) => now.map((level) => Math.round(level * 0.2 + 10)));
  return write(picture, HINT.left + 20, HINT.top + 18, 30, GREY);
}

/** An RGB PNG with no row filter, or with the rows as given. Chrome's own pictures have the other four filters. */
function png({ width, height, rgb }, rows = null) {
  const chunk = (kind, body) => {
    const head = Buffer.alloc(8);
    head.writeUInt32BE(body.length);
    head.write(kind, 4, "latin1");
    return Buffer.concat([head, body, Buffer.alloc(4)]);
  };
  const header = Buffer.alloc(13);
  header.writeUInt32BE(width, 0);
  header.writeUInt32BE(height, 4);
  header.set([8, 2], 8);
  const stride = width * 3;
  const raw = rows ?? Buffer.alloc(height * (stride + 1));
  for (let y = 0; !rows && y < height; y++) raw.set(rgb.subarray(y * stride, (y + 1) * stride), y * (stride + 1) + 1);
  const signature = Buffer.from("89504e470d0a1a0a", "hex");
  return Buffer.concat([signature, chunk("IHDR", header), chunk("IDAT", deflateSync(raw, { level: 1 })), chunk("IEND", Buffer.alloc(0))]);
}

const FOUR = {
  home: png(screen()), account: png(screen({ letters: 20 })), session: png(session()), "sign-in": png(screen({ letters: 30 })),
};
const four = (changed = {}) => ({ ...FOUR, ...changed });
const faultsOf = (home, limits) => judge(four({ home: png(home) }), four(), limits).faults;

test("Chrome's own PNG is read right: below the hint the session is the video's four colours and nothing else", () => {
  const { width, height, rgb } = decodePng(readFileSync(join(here, "session.png")));
  assert.deepEqual({ width, height }, SIZE);
  for (let i = 60 * width; i < width * height; i++) {
    const quarter = (i % width < width / 2 ? 0 : 1) + (i < (width * height) / 2 ? 0 : 2);
    if (VIDEO[quarter].some((level, c) => rgb[i * 3 + c] !== level)) {
      assert.fail(`(${i % width}, ${Math.floor(i / width)}) is ${rgb.subarray(i * 3, i * 3 + 3)}, not ${VIDEO[quarter]}`);
    }
  }
});

test("the average of a PNG's row filter is rounded down", () => {
  // Too few rows of Chrome's session picture have it to show that.
  const file = png({ width: 2, height: 1 }, Buffer.from([3, 10, 20, 31, 5, 5, 5]));
  assert.deepEqual([...decodePng(file).rgb], [10, 20, 31, 10, 15, 20]);
});

test("what is no 8-bit RGB PNG fails by its screen's name", () => {
  const withHoles = Buffer.from(FOUR.home);
  withHoles[25] = 6;
  assert.deepEqual(judge(four({ home: withHoles })).faults, ["home: not a plain 8-bit RGB PNG"]);
  assert.deepEqual(judge(four({ account: Buffer.from("no picture") })).faults, ["account: not a PNG"]);
});

test("equal pictures pass", () => {
  assert.deepEqual(judge(four(), four()), { faults: [], notes: SCREENS.map((name) => `${name}: the same`) });
});

const CONTROLS = [
  ["one missing letter", screen({ letters: 11 }), / within \(117, 100\) to \(121, 106\)$/],
  ["a word that moved by one pixel", screen({ textAt: 41 }), /^home: \d+ pixels differ/],
  ["a button whose blue is 3 levels off", screen({ button: [250, 250, 252] }), /, 0 by more than 16/],
];
for (const [what, picture, message] of CONTROLS) {
  test(`${what} fails, against the committed picture and on the GPU`, () => {
    for (const limits of [undefined, GPU]) {
      const faults = faultsOf(picture, limits);
      assert.equal(faults.length, 1);
      assert.match(faults[0], message);
    }
  });
}

test("against the committed picture one pixel by one level fails; on the GPU the limits are exact", () => {
  const changed = (count, by, top = 450) =>
    box(screen(), 0, top, count, top + 1, (now) => now.map((level) => level + by));
  assert.deepEqual(faultsOf(changed(1, 1)), [
    "home: 1 pixels differ, 0 by more than 2 levels, 0 by more than 16, within (0, 450) to (0, 450)",
  ]);
  assert.deepEqual(faultsOf(changed(8, 17), GPU), []);
  assert.equal(faultsOf(changed(9, 17), GPU).length, 1);
  assert.deepEqual(faultsOf(changed(9, 16), GPU), []);
  assert.deepEqual(faultsOf(changed(1000, 3), GPU), []);
  assert.equal(faultsOf(box(changed(1000, 3), 0, 451, 1, 452, [15, 17, 23]), GPU).length, 1);
  assert.deepEqual(faultsOf(box(changed(1000, 2), 0, 451, 999, 452, [14, 16, 22]), GPU), []);
});

test("the last 40 rows are not compared", () => {
  const changed = (top) => box(screen(), 0, top, 100, top + 1, WHITE);
  assert.equal(faultsOf(changed(659)).length, 1);
  assert.deepEqual(faultsOf(changed(660)), []);
  assert.deepEqual(compare(screen(), box(screen(), 7, 9, 8, 10, WHITE)), {
    any: 1, slight: 1, strong: 1, box: { left: 7, top: 9, right: 7, bottom: 9 },
  });
});

// Each of these must fail alone, against the committed pictures, and when new pictures are made.
const withLink = write(blank(), 22, SIZE.height - 25, 16, GREY);
const BAD = [
  ["a canvas that was never drawn", "home", blank([0, 0, 0]), /^home: blank: one colour covers 100\.0 %/],
  ["a canvas of one other colour", "sign-in", blank([90, 20, 160]), /^sign-in: blank/],
  ["a blank canvas above the page's own link", "account", withLink, /^account: blank/],
  ["a session of one colour", "session", blank([40, 60, 200]), /^session: blank/],
  ["a session that shows only its video", "session", session({ hint: false }), /^session: the hint "Input captured" is not over/],
  ["a picture of another size", "home", box(blank(DARK, { width: 500, height: 700 }), 0, 0, 200, 300, WHITE), /^home: the picture is 500x700/],
];
for (const [what, name, picture, message] of BAD) {
  test(`${what} fails, also as a picture to commit`, () => {
    assert.match(pictureFault(name, picture), message);
    const drawn = four({ [name]: png(picture) });
    for (const references of [null, four(), drawn]) {
      const { faults } = judge(drawn, references);
      assert.equal(faults.length, 1);
      assert.match(faults[0], message);
    }
    const kept = folder();
    writeFileSync(join(kept, "home.png"), "the picture from before");
    for (const [first, second] of [[drawn, drawn], [drawn, four()], [four(), drawn]]) {
      assert.match(renew(first, second, kept).join("\n"), message);
    }
    assert.deepEqual(readdirSync(kept), ["home.png"]);
    assert.equal(readFileSync(join(kept, "home.png"), "utf8"), "the picture from before");
  });
}

test("a committed picture that is itself no drawn screen fails, and says so", () => {
  const { faults } = judge(four(), four({ session: png(session({ hint: false })) }));
  assert.equal(faults.length, 1);
  assert.match(faults[0], /^the picture to compare with is no drawn screen: session: the hint/);
});

test("a screen that was not drawn fails", () => {
  assert.deepEqual(judge(four({ account: undefined }), four()).faults, ["account: not drawn"]);
});

test("two equal screens fail, also as pictures to commit: one of them was not reached", () => {
  const drawn = four({ account: FOUR.home });
  const message = "account: the same picture as home: one of the two screens was not reached";
  assert.deepEqual(judge(drawn, drawn).faults, [message]);
  const kept = folder();
  assert.deepEqual(renew(drawn, drawn, kept), [message]);
  assert.deepEqual(readdirSync(kept), []);
});

test("new pictures are written when two runs are equal, and only then", () => {
  const kept = folder();
  assert.match(renew(four(), four({ home: png(screen({ letters: 11 })) }), kept).join(), /^home: \d+ pixels differ/);
  assert.deepEqual(readdirSync(kept), []);
  assert.deepEqual(renew(four(), four(), kept), []);
  assert.deepEqual(readPictures(kept), { pictures: four(), faults: [] });
});

test("a missing committed picture fails by its name", () => {
  const kept = folder();
  renew(four(), four(), kept);
  rmSync(join(kept, "session.png"));
  const { faults } = readPictures(kept);
  assert.equal(faults.length, 1);
  assert.match(faults[0], /^session: there is no committed picture .*session\.png/);
});

test("the four committed pictures are drawn screens", () => {
  const { pictures, faults } = readPictures(here);
  assert.deepEqual(faults, []);
  assert.deepEqual(judge(pictures).faults, []);
});

/** A stand-in for the browser that only answers --version. */
function browser(name, answer) {
  const file = join(scratch, name);
  writeFileSync(file, `#!/bin/sh\necho "${answer}"\n`);
  chmodSync(file, 0o755);
  return file;
}

test("a missing browser and a wrong version fail, each with its message", () => {
  assert.equal(browserFault(browser("right", `Google Chrome for Testing ${CHROME_VERSION} `)), null);
  assert.match(browserFault(""), /^no browser: .*--chrome is not given/);
  assert.match(browserFault(join(scratch, "nowhere")), /^no browser: there is no file .*nowhere/);
  assert.match(browserFault(browser("silent", "")), /^no browser: .* names no version/);
  // One build away, and a longer number that begins the same.
  for (const other of ["159.0.8154.113", `${CHROME_VERSION}0`]) {
    assert.match(browserFault(browser("wrong", `Google Chrome ${other}`)), /^wrong browser version: .* the pictures need/);
  }
});

test("another graphics adapter than the wanted one fails", () => {
  const software = { vendor: "google", architecture: "swiftshader" };
  const gpu = { vendor: "apple", architecture: "metal-3" };
  assert.equal(adapterFault(software, false), null);
  assert.equal(adapterFault(gpu, true), null);
  assert.match(adapterFault(gpu, false), /^wrong graphics adapter: the page got apple metal-3, not SwiftShader/);
  assert.match(adapterFault(software, true), /not Metal/);
  assert.match(adapterFault(null, false), /no adapter/);
});

/** A bundle's folder with these wasm modules and this page. */
function bundle(entry, ...modules) {
  const directory = folder();
  mkdirSync(join(directory, "play/assets"), { recursive: true });
  writeFileSync(join(directory, "play.html"), entry);
  for (const name of modules) writeFileSync(join(directory, "play/assets", name), "");
  return directory;
}

test("a bundle is told by its module; none, two modules or two equal bundles fail", () => {
  const [one, other] = [bundle("a", "photon-1.wasm", "media-1.js"), bundle("b", "photon-1.wasm")].map(readBundle);
  assert.deepEqual(one, { module: "photon-1.wasm", entry: "a" });
  assert.equal(twinFault(one, other), null, "another script is another bundle");
  assert.equal(twinFault(one, one), "the two bundles are the same: both have photon-1.wasm");
  assert.match(readBundle(scratch).fault, /^no bundle: .*play\.html/);
  assert.match(readBundle(bundle("a")).fault, /has 0 wasm modules/);
  assert.match(readBundle(bundle("a", "photon-1.wasm", "photon-2.wasm")).fault, /has 2 wasm modules/);
});

// As ps and lsof on a Mac write it: the browser 100, its network process 102, its crash handler 104, and other programs.
const FOLDER = "/tmp/browser-abc";
const PS = `    1     0 /sbin/launchd
  100    50 /Chrome for Testing --headless=new
  101   100 /Helper (Renderer) --type=renderer
  102   100 /Helper --type=utility --utility-sub-type=network.mojom.NetworkService
  103   102 /Helper of a helper
  104     1 /chrome_crashpad_handler --database=/private/tmp/browser-abc/profile/Crashpad
  105   104 /started by the crash handler
  200     1 /Chrome --user-data-dir=/tmp/browser-abd/profile
  201   200 /Helper --type=utility --utility-sub-type=network.mojom.NetworkService
`;
const DEVTOOLS = ["p100", "f70", "PTCP", "n127.0.0.1:50321", "TST=LISTEN", "f71", "PTCP", "n127.0.0.1:50321->127.0.0.1:50400", "TST=ESTABLISHED"];
const socketsWith = (...more) => socketFault(100, family(100, FOLDER, PS), [...DEVTOOLS, "p102", ...more, ""].join("\n"));

test("the browser's family is what it or its crash handler started, and no other browser", () => {
  assert.deepEqual(family(100, FOLDER, PS).map(({ pid }) => pid), [100, 104, 101, 102, 105, 103]);
  assert.deepEqual(family(999, "/browser-other", PS), []);
});

test("a browser that listens on this Mac's own addresses only passes", () => {
  assert.equal(socketsWith(), null);
  assert.equal(socketsWith("f30", "PUDP", "n[::1]:5000", "f31", "PTCP", "n[::1]:5001", "TST=LISTEN"), null);
  const talks = ["f32", "PTCP", "n192.0.2.7:5002->192.0.2.8:443", "TST=ESTABLISHED", "f33", "PUDP", "n192.0.2.7:5003->192.0.2.8:443"];
  assert.equal(socketsWith(...talks, "f34", "PUDP", "n*:*"), null, "a socket that is connected or has no port waits for nobody");
});

test("a browser that listens to the network fails, and the message names each port once", () => {
  const mdns = ["f35", "PUDP", "n*:5353", "f36", "PUDP", "n*:5353"];
  assert.match(socketsWith(...mdns), /^the browser listens to the network, on UDP \*:5353: only 127\.0\.0\.1 is allowed/);
  for (const [protocol, name] of [["TCP", "*:9222"], ["TCP", "192.0.2.7:80"], ["UDP", "192.0.2.7:1900"], ["TCP", "[::]:80"], ["UDP", "127.0.0.1.example:5"]]) {
    const fault = socketsWith("f35", `P${protocol}`, `n${name}`, ...(protocol === "TCP" ? ["TST=LISTEN"] : []));
    assert.ok(fault?.includes(`on ${protocol} ${name}:`), `${protocol} ${name}: ${fault}`);
  }
});

test("a list of sockets that cannot be right fails: an empty one, or one without the network process", () => {
  const blind = /^the browser's sockets cannot be checked/;
  assert.match(socketFault(100, family(100, FOLDER, PS), ""), blind);
  assert.match(socketFault(100, [], DEVTOOLS.join("\n")), blind);
  assert.match(socketFault(100, family(100, FOLDER, PS).slice(0, 2), DEVTOOLS.join("\n")), blind);
  assert.match(socketFault(100, family(100, FOLDER, PS), DEVTOOLS.join("\n").replace("p100", "p102")), blind);
});

test("a socket without an address or a protocol fails with a message for people", () => {
  const message = "the browser's sockets cannot be checked: lsof names no protocol or no address for one of process 102";
  assert.equal(socketsWith("f35", "PUDP"), message);
  assert.equal(socketsWith("f35", "n*:5353"), message);
});

/** A stand-in for ps or lsof that writes `text`, and then does what `end` says. */
function lister(name, text, end) {
  const file = join(scratch, name);
  writeFileSync(`${file}.txt`, text);
  writeFileSync(file, `#!/bin/sh\ncat "${file}.txt"\n${end}\n`);
  chmodSync(file, 0o755);
  return file;
}

test("a list that ps or lsof did not finish fails, however good it looks; lsof's 1 is usual when it says nothing", () => {
  const sockets = [...DEVTOOLS, "p102", ""].join("\n");
  const look = (psEnd, lsofEnd, limit = 5000) =>
    listeningFault(100, FOLDER, { ps: lister("ps", PS, psEnd), lsof: lister("lsof", sockets, lsofEnd), limit });
  assert.equal(look("exit 0", "exit 0"), null);
  assert.equal(look("exit 0", "exit 1"), null);
  assert.equal(look("exit 0", "echo a warning >&2; exit 0"), null);
  assert.match(look("exit 0", "echo illegal process ID >&2; exit 1"), /cannot be checked: .*\/lsof ended with 1 illegal process ID$/);
  const unfinished = /^the browser's sockets cannot be checked: .*\/(ps|lsof) (ended with \d|was ended by SIGKILL|failed: .*ETIMEDOUT)$/;
  for (const [psEnd, lsofEnd, limit] of [
    ["exit 1", "exit 0"], ["kill -9 $$", "exit 0"], ["exec sleep 5", "exit 0", 300],
    ["exit 0", "exit 2"], ["exit 0", "kill -9 $$"], ["exit 0", "exec sleep 5", 300],
    // Stopped at the limit, and yet a normal answer.
    ["exit 0", "trap 'exit 0' TERM; sleep 1 >/dev/null 2>&1 & wait", 300],
  ]) assert.match(look(psEnd, lsofEnd, limit) ?? "passed", unfinished, `${psEnd}, ${lsofEnd}`);
  assert.match(listeningFault(100, FOLDER, { ps: join(scratch, "nowhere") }), /cannot be checked: .*nowhere failed: .*ENOENT/);
});

test("lsof is asked about every process of the browser", () => {
  const asked = join(scratch, "asked");
  const lsof = lister("lsof-asked", DEVTOOLS.join("\n"), `echo "$@" > "${asked}"`);
  assert.equal(listeningFault(100, FOLDER, { ps: lister("ps-asked", PS, "exit 0"), lsof }), null);
  assert.match(readFileSync(asked, "utf8"), /-p 100,100,104,101,102,105,103 /);
});

test("the command fails before it starts a browser: 1 for a fault, 2 for wrong usage", () => {
  const run = (...args) => {
    const command = [join(here, "../check-play-drawing.mjs"), "--bundle", scratch, ...args];
    const { PHOTON_CHROME: _, ...env } = process.env;
    const { status, stderr } = spawnSync(process.execPath, command, { encoding: "utf8", env });
    return { status, stderr };
  };
  const wrong = browser("old", "Google Chrome 158.0.1.2");
  for (const mode of [[], ["--renew"], ["--metal", scratch]]) {
    const { status, stderr } = run("--chrome", wrong, ...mode);
    assert.equal(status, 1);
    assert.match(stderr, /^FAIL wrong browser version: /m);
    assert.match(stderr, /^FAIL no bundle: /m);
  }
  assert.match(run().stderr, /^FAIL no browser: /m);
  assert.equal(run("--renew", "--metal", scratch).status, 2);
  assert.equal(run("--unknown").status, 2);
});
