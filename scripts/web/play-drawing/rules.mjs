// The rules of scripts/web/check-play-drawing.mjs: what a drawn picture must be, and how far it may be from the committed one.
// Nothing here needs a browser; rules.test.mjs tests it.
import { spawnSync } from "node:child_process";
import { existsSync, readFileSync, readdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { inflateSync } from "node:zlib";

/** The one browser version that the committed pictures are made with and compared in. */
export const CHROME_VERSION = "159.0.8154.112";
export const SCREENS = ["home", "account", "session", "sign-in"];
export const SIZE = { width: 1000, height: 700 };
/** The last rows hold the page's link to the classic app, in a font of the system: not compared. */
export const ROWS_LEFT_OUT = 40;
/** How many pixels may differ at all, by more than 2 levels, and by more than 16. */
export const EXACT = { any: 0, slight: 0, strong: 0 };
/** Two runs on the GPU are not always equal: a gradient moves by a few levels. */
export const GPU = { any: Infinity, slight: 1000, strong: 8 };
/** The largest share that one colour may have. The sign-in form, the emptiest screen, has 0.67. */
const ONE_COLOUR = 0.97;
/** The stand-in video's four colours, and where the hint "Input captured" lies over them. */
export const VIDEO = [[200, 40, 40], [40, 160, 60], [40, 60, 200], [210, 180, 40]];
export const HINT = { left: 193, top: 16, right: 807, bottom: 59 };

/** An 8-bit RGB PNG, which is what Chrome writes for a page without holes, as { width, height, rgb }. */
export function decodePng(file) {
  if (file.length < 8 || file.readUInt32BE(0) !== 0x89504e47) throw new Error("not a PNG");
  let width, height;
  const data = [];
  for (let at = 8; at < file.length;) {
    const length = file.readUInt32BE(at);
    const kind = file.toString("latin1", at + 4, at + 8);
    const body = file.subarray(at + 8, at + 8 + length);
    if (kind === "IHDR") {
      width = body.readUInt32BE(0);
      height = body.readUInt32BE(4);
      if (body[8] !== 8 || body[9] !== 2 || body[12] !== 0) throw new Error("not a plain 8-bit RGB PNG");
    } else if (kind === "IDAT") data.push(body);
    at += length + 12;
  }
  const raw = inflateSync(Buffer.concat(data));
  const stride = width * 3;
  if (raw.length !== height * (stride + 1)) throw new Error("a PNG with missing rows");
  const rgb = new Uint8Array(height * stride);
  let above = new Uint8Array(stride);
  for (let y = 0; y < height; y++) {
    const filter = raw[y * (stride + 1)];
    const row = rgb.subarray(y * stride, (y + 1) * stride);
    row.set(raw.subarray(y * (stride + 1) + 1, (y + 1) * (stride + 1)));
    for (let i = 0; i < stride; i++) {
      const left = i < 3 ? 0 : row[i - 3];
      const up = above[i];
      const corner = i < 3 ? 0 : above[i - 3];
      if (filter === 1) row[i] += left;
      else if (filter === 2) row[i] += up;
      else if (filter === 3) row[i] += (left + up) >> 1;
      else if (filter === 4) row[i] += paeth(left, up, corner);
    }
    above = row;
  }
  return { width, height, rgb };
}

function paeth(left, up, corner) {
  const guess = left + up - corner;
  const [a, b, c] = [Math.abs(guess - left), Math.abs(guess - up), Math.abs(guess - corner)];
  return a <= b && a <= c ? left : b <= c ? up : corner;
}

const compared = (picture) => picture.width * (picture.height - ROWS_LEFT_OUT);

/** How many pixels of two pictures of one size differ: at all, by over 2 levels, by over 16; and the box around them. */
export function compare(one, other) {
  const found = { any: 0, slight: 0, strong: 0, box: null };
  for (let i = 0; i < compared(one); i++) {
    let far = 0;
    for (let c = 0; c < 3; c++) far = Math.max(far, Math.abs(one.rgb[i * 3 + c] - other.rgb[i * 3 + c]));
    if (!far) continue;
    found.any++;
    if (far > 2) found.slight++;
    if (far > 16) found.strong++;
    const [x, y] = [i % one.width, Math.floor(i / one.width)];
    const box = (found.box ??= { left: x, top: y, right: x, bottom: y });
    box.left = Math.min(box.left, x);
    box.right = Math.max(box.right, x);
    box.bottom = y;
  }
  return found;
}

/** Why a picture cannot be a drawn screen, or null. It holds for a picture to compare and for one to commit. */
export function pictureFault(name, picture) {
  const { width, height, rgb } = picture;
  if (width !== SIZE.width || height !== SIZE.height) {
    return `${name}: the picture is ${width}x${height}, not ${SIZE.width}x${SIZE.height}`;
  }
  const colours = new Map();
  for (let i = 0; i < compared(picture); i++) {
    const colour = (rgb[i * 3] << 16) | (rgb[i * 3 + 1] << 8) | rgb[i * 3 + 2];
    colours.set(colour, (colours.get(colour) ?? 0) + 1);
  }
  const share = Math.max(...colours.values()) / compared(picture);
  if (share > ONE_COLOUR) return `${name}: blank: one colour covers ${(share * 100).toFixed(1)} % of the canvas`;

  if (name === "session" && !hasHint(picture)) {
    return "session: the hint \"Input captured\" is not over the video: the video alone does not show that the canvas is drawn";
  }
  return null;
}

/** Most of the hint's box is some other colour than the video's four. */
function hasHint({ width, rgb }) {
  let other = 0;
  for (let y = HINT.top; y < HINT.bottom; y++) {
    for (let x = HINT.left; x < HINT.right; x++) {
      const at = (y * width + x) * 3;
      if (!VIDEO.some((colour) => colour.every((level, c) => Math.abs(rgb[at + c] - level) <= 12))) other++;
    }
  }
  return other > ((HINT.bottom - HINT.top) * (HINT.right - HINT.left)) / 2;
}

/**
 * Judges the drawn PNG files, { screen: Buffer }, alone and against `references` when given.
 * Returns { faults, notes }: a note for every comparison, a fault for everything that fails the check.
 */
export function judge(drawn, references = null, limits = EXACT) {
  const faults = [];
  const notes = [];
  const good = {};
  const read = (name, file) => {
    try {
      const picture = decodePng(file);
      return { picture, fault: pictureFault(name, picture) };
    } catch (error) {
      return { fault: `${name}: ${error.message}` };
    }
  };
  for (const name of SCREENS) {
    if (!drawn[name]) {
      faults.push(`${name}: not drawn`);
      continue;
    }
    const { picture, fault } = read(name, drawn[name]);
    if (fault) {
      faults.push(fault);
      continue;
    }
    const twin = Object.keys(good).find((other) => compare(good[other], picture).any === 0);
    if (twin) faults.push(`${name}: the same picture as ${twin}: one of the two screens was not reached`);
    good[name] = picture;
    if (!references) continue;
    const reference = read(name, references[name]);
    if (reference.fault) {
      faults.push(`the picture to compare with is no drawn screen: ${reference.fault}`);
      continue;
    }
    const found = compare(picture, reference.picture);
    const { any, slight, strong, box } = found;
    const text = any
      ? `${name}: ${any} pixels differ, ${slight} by more than 2 levels, ${strong} by more than 16, ` +
        `within (${box.left}, ${box.top}) to (${box.right}, ${box.bottom})`
      : `${name}: the same`;
    if (Object.keys(limits).some((kind) => found[kind] > limits[kind])) faults.push(text);
    else notes.push(text);
  }
  return { faults, notes };
}

/** The committed pictures as { pictures, faults }: a fault for each that is missing. */
export function readPictures(directory) {
  const pictures = {};
  const faults = [];
  for (const name of SCREENS) {
    const file = join(directory, `${name}.png`);
    if (existsSync(file)) pictures[name] = readFileSync(file);
    else faults.push(`${name}: there is no committed picture ${file}; --renew makes it`);
  }
  return { pictures, faults };
}

/** Writes new pictures, but only when two runs pass every rule and are equal. Returns the faults. */
export function renew(first, second, directory) {
  const alone = judge(first).faults;
  const faults = alone.length ? alone : judge(second, first).faults;
  if (!faults.length) for (const name of SCREENS) writeFileSync(join(directory, `${name}.png`), first[name]);
  return faults;
}

/** Why the browser at `path` cannot be used, or null. */
export function browserFault(path) {
  if (!path || !existsSync(path)) {
    return `no browser: there is no file ${path || "(--chrome is not given)"}; the check needs Chrome for Testing ${CHROME_VERSION}`;
  }
  const answer = spawnSync(path, ["--version"], { encoding: "utf8", timeout: 20_000 });
  const version = /\d+(\.\d+){3}/.exec(answer.stdout ?? "")?.[0];
  if (!version) return `no browser: ${path} --version names no version`;
  if (version === CHROME_VERSION) return null;
  return `wrong browser version: ${path} is ${version}; the pictures need ${CHROME_VERSION}`;
}

/** Why the page's WebGPU adapter ({ vendor, architecture }, or null) is not the one that was asked for, or null. */
export function adapterFault(adapter, metal) {
  const right = metal ? adapter?.vendor === "apple" : adapter?.architecture === "swiftshader";
  if (right) return null;
  const got = adapter ? `${adapter.vendor} ${adapter.architecture}` : "no adapter";
  return `wrong graphics adapter: the page got ${got}, not ${metal ? "Metal" : "SwiftShader"}`;
}

/** What `directory` holds as { module, entry }: the wasm's name, which has its hash, and the page; or { fault }. */
export function readBundle(directory) {
  try {
    const entry = readFileSync(join(directory, "play.html"), "utf8");
    const modules = readdirSync(join(directory, "play/assets")).filter((name) => name.endsWith(".wasm"));
    if (modules.length === 1) return { module: modules[0], entry };
    return { fault: `no bundle: ${directory} has ${modules.length} wasm modules, not one` };
  } catch (error) {
    return { fault: `no bundle: ${error.message}; scripts/web/build-play.sh makes one` };
  }
}

/** Why two bundles are not worth comparing, or null. The page names every asset by its hash, so equal pages are equal bundles. */
export const twinFault = (one, other) =>
  one.entry === other.entry ? `the two bundles are the same: both have ${one.module}` : null;

/**
 * The browser as [{ pid, command }], from `ps -axww -o pid=,ppid=,command=`: the process `root`, every process whose command
 * names the browser's own folder (its crash handlers are no children of it), and everything that these started.
 */
export function family(root, folder, processes) {
  const all = [...processes.matchAll(/^\s*(\d+)\s+(\d+)\s+(.*)$/gm)]
    .map(([, pid, parent, command]) => ({ pid: Number(pid), parent: Number(parent), command }));
  const found = new Set(all.filter(({ pid, command }) => pid === root || command.includes(folder)));
  for (const { pid } of found) for (const each of all) if (each.parent === pid) found.add(each);
  return [...found].map(({ pid, command }) => ({ pid, command }));
}

/**
 * Why the browser's sockets are not in order, or null: each one that waits for others must be on this Mac's own address.
 * `sockets` is what `lsof -F pPnT` tells of `processes`. A list that lacks what must be there is a fault too.
 */
export function socketFault(root, processes, sockets) {
  const all = [];
  let pid, socket;
  for (const line of sockets.split("\n")) {
    const value = line.slice(1);
    if (line[0] === "p") pid = Number(value);
    else if (line[0] === "f") all.push((socket = { pid }));
    else if (line[0] === "P") socket.protocol = value;
    else if (line[0] === "n") socket.name = value;
    else if (line.startsWith("TST=")) socket.state = line.slice(4);
  }
  const unknown = all.find(({ protocol, name }) => !protocol || !name);
  if (unknown) {
    return `the browser's sockets cannot be checked: lsof names no protocol or no address for one of process ${unknown.pid}`;
  }
  const waits = ({ protocol, state, name }) =>
    protocol === "TCP" ? state === "LISTEN" : protocol === "UDP" && !name.includes("->") && name !== "*:*";
  const open = all.filter(waits);
  const local = ({ name }) => /^(127\.0\.0\.1|\[::1\]):\d+$/.test(name);
  const network = processes.find(({ command }) => command.includes("network.mojom.NetworkService"));
  if (!network || !open.some((each) => each.pid === root && each.protocol === "TCP" && local(each))) {
    return "the browser's sockets cannot be checked: ps and lsof do not show its network process and its DevTools port";
  }
  const names = new Set(open.filter((each) => !local(each)).map((each) => `${each.protocol} ${each.name}`));
  if (!names.size) return null;
  return `the browser listens to the network, on ${[...names].join(", ")}: only 127.0.0.1 is allowed (docs/web/README.md)`;
}

/** The same for a browser that runs, with its own folder. A list that `ps` or `lsof` did not finish is a fault. */
export function listeningFault(root, folder, { ps = "ps", lsof = "lsof", limit = 10_000 } = {}) {
  const list = (command, args, normal) => {
    const options = { encoding: "utf8", timeout: limit, maxBuffer: 1 << 26 };
    const { error, signal, status, stdout, stderr } = spawnSync(command, args, options);
    if (!error && !signal && normal.includes(status) && (status === 0 || !stderr)) return stdout;
    throw new Error(`${command} ${error ? `failed: ${error.message}` : signal ? `was ended by ${signal}` : `ended with ${status} ${stderr.slice(0, 200)}`.trim()}`);
  };
  try {
    const processes = family(root, folder, list(ps, ["-axww", "-o", "pid=,ppid=,command="], [0]));
    const pids = [root, ...processes.map(({ pid }) => pid)].join(",");
    // lsof ends with 1 as soon as one of the processes has no such socket, which is usual, or is gone;
    // it says nothing then. With a real error it ends with 1 too, and says which.
    return socketFault(root, processes, list(lsof, ["-nP", "-a", "-p", pids, "-i", "-F", "pfPnT"], [0, 1]));
  } catch (error) {
    return `the browser's sockets cannot be checked: ${error.message}`;
  }
}
