#!/usr/bin/env node
// What Chrome's accessibility tree has of a built /play (#274): docs/web/accessibility.md, "The check in a browser".
import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { parseArgs } from "node:util";
import { NOW, REPO, TOKEN, USER, openPage, serve, sleep } from "./play-drawing/browser.mjs";
import { readBundle } from "./play-drawing/rules.mjs";
import { SCREENS, differences, native, outline, secretFault, write } from "./play-a11y/rules.mjs";

const TREES = join(REPO, "scripts/web/play-a11y");
const DUMPS = join(REPO, "docs/evidence/a11y-tree");
const HELP = `What a screen reader can find on /play, read from Chrome's accessibility tree in a headless browser. No person, and no
screen reader: what one says is not known from this.

  scripts/web/check-play-a11y.mjs --chrome CHROME --bundle DIR [--only NAME] [--renew] [--time]

  --chrome PATH       Google Chrome or Chromium (or PHOTON_CHROME). On a Mac its signature has to be valid.
  --bundle DIR        a build with the fixed screens: scripts/web/build-play.sh --fixtures --out DIR
  --fake-quasar PATH  the stand-in server (default shells/photon/target/debug/fake-quasar)
  --only NAME         one part: ${["off", "screens", "press", "focus", "password", "typing", "game", "time"].join(", ")}
  --renew             write the trees of the screens anew
  --time              also measure a frame of the library with and without a screen reader's tree (no verdict)
  --metal             draw with this Mac's GPU, for --time
  --out DIR           where the trees that were read go (default target/play-a11y)

Exit status: 0 right, 1 a fault, 2 wrong usage.`;

const SECRET = "Zq7#xW9v";
const SWITCH = "Turn on screen reader support";

/** What the page tells about itself. In the page, as text. */
const inPage = {
  nodes: `document.querySelectorAll("[data-node]").length`,
  active: `(() => { const at = document.activeElement;
    return { tag: at.tagName, type: at.type ?? "", name: at.getAttribute("aria-label") ?? "", node: at.dataset?.node ?? null }; })()`,
  node: (role, name) => `[...document.querySelectorAll('[data-node][role="${role}"]')]
    .find((node) => node.getAttribute("aria-label") === ${JSON.stringify(name)})`,
};

function tools(page) {
  const own = {
    tree: async () => outline((await page.send("Accessibility.getFullAXTree")).nodes),
    active: () => page.evaluate(inPage.active),
    has: (role, name) => page.until(`!!${inPage.node(role, name)}`, `${role} "${name}"`),
    async press(role, name) {
      await own.has(role, name);
      // As a screen reader does it: the focus first, then the press.
      await page.evaluate(`(() => { const node = ${inPage.node(role, name)}; node.focus(); node.click(); })()`);
    },
    async key(key, { code = key, text, modifiers = 0, wait = 60 } = {}) {
      const windowsVirtualKeyCode = { Tab: 9, Enter: 13, Escape: 27, Backspace: 8, ArrowLeft: 37 }[key] ?? key.toUpperCase().charCodeAt(0);
      await page.send("Input.dispatchKeyEvent", { type: text ? "keyDown" : "rawKeyDown", key, code, text, modifiers, windowsVirtualKeyCode });
      await page.send("Input.dispatchKeyEvent", { type: "keyUp", key, code, modifiers, windowsVirtualKeyCode });
      await sleep(wait);
    },
    /** Control, Alt and Shift with a letter, each a key of its own: the game's input keeps account of what is held. */
    async shortcut(letter) {
      const held = [["Control", 17, 2], ["Alt", 18, 3], ["Shift", 16, 11]];
      const send = (type, key, code, windowsVirtualKeyCode, modifiers) =>
        page.send("Input.dispatchKeyEvent", { type, key, code, windowsVirtualKeyCode, modifiers });
      for (const [key, number, modifiers] of held) await send("rawKeyDown", key, `${key}Left`, number, modifiers);
      await own.key(letter, { code: `Key${letter}`, modifiers: 11 });
      for (const [key, number] of held) await send("keyUp", key, `${key}Left`, number, 0);
    },
    async turnOn() {
      await page.evaluate(`document.getElementById("reader-switch").click()`);
      await page.until(`${inPage.nodes} > 0`, "an element for a node after the switch was pressed");
    },
    /** The tree once it is the same twice. */
    async settled() {
      let before = "";
      for (let i = 0; i < 40; i++) {
        const tree = await own.tree();
        const now = write(tree);
        if (now === before) return tree;
        before = now;
        await sleep(150);
      }
      throw new Error("the tree does not come to rest");
    },
    /** Chrome's tree has the page's own three things and nothing for a control of the app. */
    async nothingOfTheApp(when, faults) {
      const found = (await own.tree()).map(({ role, name }) => `${role} ${name}`).slice(1);
      const wanted = [`button ${SWITCH}`, "link Use classic view"];
      const more = found.filter((line) => !wanted.includes(line) && !line.startsWith("textbox Photon"));
      if (more.length || found.length !== 3) faults.push(`${when}: Chrome's tree has ${found.length} things: ${found.slice(0, 6).join(", ")}`);
    },
    async home() {
      await page.go("/play");
      await page.mark("photonReady", "the first frame");
      await page.mark("photonLibraryMs", "the library");
    },
  };
  return own;
}

const PARTS = {
  /** Not turned on: no element, no tree, and the text element has the focus. The switch is the first stop of the page. */
  async off(page, faults) {
    const own = tools(page);
    await own.home();
    await sleep(500);
    if (await page.evaluate(inPage.nodes)) faults.push("off: the page has elements for nodes before the switch was pressed");
    await own.nothingOfTheApp("off", faults);
    const active = await own.active();
    if (active.tag !== "TEXTAREA") faults.push(`off: ${active.tag} has the focus, not the text element`);
    if (!active.name.includes(SWITCH)) faults.push(`off: the text element does not name the switch: "${active.name}"`);
    const first = await page.evaluate(`[...document.querySelectorAll("a[href], button, input, textarea, [tabindex]")]
      .find((element) => element.tabIndex >= 0)?.textContent`);
    if (first !== SWITCH) faults.push(`off: the first stop for the keyboard is "${first}"`);
    const [root, next] = await own.tree();
    if (next?.role !== "button" || next.name !== SWITCH) faults.push(`off: after ${root.role}, a screen reader finds ${next?.role} "${next?.name}"`);
    // On and off again: as before, also in a page that is not in use at that moment.
    await page.send("Emulation.setFocusEmulationEnabled", { enabled: false });
    await own.turnOn();
    await page.evaluate(`document.getElementById("reader-switch").click()`);
    await sleep(400);
    if (await page.evaluate(inPage.nodes)) faults.push("off: elements are left after it was turned off");
    await own.nothingOfTheApp("off again", faults);
    if ((await own.active()).tag !== "TEXTAREA") faults.push("off: the keys go nowhere after it was turned off");
  },

  /** Chrome's tree of each recorded screen, against the committed one, and beside the macOS dump. */
  async screens(page, faults, { renew, out }) {
    const own = tools(page);
    const unlike = [];
    for (const name of SCREENS) {
      await page.go(`/play?fixture=${name}`);
      await page.mark("photonReady", `${name}: the first frame`);
      await own.turnOn();
      const tree = await own.settled();
      const text = write(tree);
      writeFileSync(join(out, `${name}.txt`), text);
      const app = tree.filter(({ role, name: what }) => role !== "RootWebArea" && !/screen reader support|Use classic view/.test(what));
      const nodes = app.map(({ role, name: what }) => `${role} ${what}`);
      const lines = differences(native(readFileSync(join(DUMPS, `${name}.native.txt`), "utf8")), nodes);
      if (lines.length) unlike.push(`${name}\n${lines.map((line) => `  ${line}\n`).join("")}`);
      if (renew) writeFileSync(join(TREES, `${name}.txt`), text);
      else {
        const file = join(TREES, `${name}.txt`);
        const wanted = existsSync(file) ? readFileSync(file, "utf8") : "";
        const changed = differences(wanted.split("\n"), text.split("\n"));
        if (changed.length) faults.push(`${name}: not the committed tree:\n    ${changed.slice(0, 12).join("\n    ")}`);
      }
    }
    const file = join(TREES, "unlike-macos.txt");
    writeFileSync(join(out, "unlike-macos.txt"), unlike.join(""));
    if (renew) writeFileSync(file, unlike.join(""));
    else if (!existsSync(file) || readFileSync(file, "utf8") !== unlike.join("")) faults.push(`screens: the differences from macOS are not those in ${file}`);
  },

  /** A press on an element acts on the control that it names. */
  async press(page, faults) {
    const own = tools(page);
    await own.home();
    await own.turnOn();
    await own.press("button", "Rally Forever, Most played. Show details");
    await page.until(`location.pathname.includes("/game/")`, "press: the game's page after a press on its tile");
    await own.home();
    await own.turnOn();
    await own.press("button", "Play Rally Forever");
    await page.mark("photonSession", "press: a session after a press on Play");
  },

  /** Tab moves the page's focus with gpui's, and Return presses the control that the page names. */
  async focus(page, faults) {
    const own = tools(page);
    await own.home();
    await own.turnOn();
    const names = [];
    const nodes = [];
    for (let i = 0; i < 30 && !names.includes("Library"); i++) {
      await own.key("Tab");
      const { node, name } = await own.active();
      if (node === null) faults.push(`focus: after Tab ${i + 1} the page's focus is on no control`);
      names.push(name);
      nodes.push(node);
    }
    // By node: a game can have a tile in two rows, each with its name.
    if (new Set(nodes).size !== nodes.length) faults.push(`focus: Tab names one control twice: ${names.join(", ")}`);
    if (!names.includes("Library")) throw new Error(`focus: Tab does not come to Library: ${names.join(", ")}`);
    await own.key("Enter", { text: "\r" });
    await page.until(`location.pathname.endsWith("/library")`, "focus: the library after Return on Library");
    // The other way: a screen reader moves the page's focus, and gpui follows.
    await own.has("button", "Home");
    await page.evaluate(`${inPage.node("button", "Home")}.focus()`);
    await sleep(200);
    await own.key("Enter", { text: "\r" });
    await page.until(`!location.pathname.endsWith("/library")`, "focus: Home after Return on Home");
  },

  /** Sign in by name; the password is nowhere but where every site has it, at each moment. */
  async password(page, faults) {
    const own = tools(page);
    await own.home();
    await own.turnOn();
    await own.press("button", "Account");
    await own.press("button", "Sign out");
    await own.press("textbox", "Email");
    await page.until(`document.activeElement.getAttribute("aria-label") === "Email"`, "password: the text element with the name Email");
    for (const letter of "a@b.example") await own.key(letter, { text: letter, wait: 15 });
    await page.evaluate(`(${watchSecret})(${JSON.stringify(SECRET)})`);
    await own.press("textbox", "Password");
    await page.until(`document.activeElement.type === "password" && document.activeElement.getAttribute("aria-label") === "Password"`,
      "password: a password element with the name Password");
    const look = async (typed, when) => {
      const held = await page.evaluate(`(${readStrings})()`);
      for (const { role, name, states } of await own.tree()) {
        // Chrome tells the password element's own value as every site's: that one is not looked at.
        const value = role === "textbox" && name === "Password" && states.some((state) => state === "focused=true");
        held.strings.push({ where: `Chrome's tree, ${role}`, text: [name, ...(value ? states.filter((state) => !state.startsWith("value=")) : states)].join(" ") });
      }
      const fault = secretFault(typed, held);
      if (fault) faults.push(`password: ${when}: ${fault}`);
      return held.field;
    };
    let typed = "";
    for (const letter of SECRET) {
      await own.key(letter, { text: letter, wait: 0 });
      typed += letter;
      await look(typed, `right after key ${typed.length}`);
      await sleep(150);
      const field = await look(typed, `after key ${typed.length}`);
      if ([...(field ?? "")].length !== typed.length) faults.push(`password: the element holds ${field?.length} characters after ${typed.length} keys`);
    }
    await own.press("textbox", "Email");
    await page.until(`document.activeElement.tagName === "TEXTAREA"`, "password: the text element for the e-mail address again");
    await look(SECRET, "back in the e-mail field");
    await own.press("textbox", "Password");
    await page.until(`document.activeElement.type === "password"`, "password: the password element again");
    await sleep(200);
    await look(SECRET, "in the password field again");
    for (const fault of await page.evaluate("globalThis.secretFaults")) faults.push(`password: ${fault}`);
  },

  /** Letters of several bytes, in a field and on the app's on-screen keyboard; and the caret after another tab was in front. */
  async typing(page, faults) {
    const own = tools(page);
    // A controller of the page's own: its first button opens the on-screen keyboard on a field, its second closes that.
    await page.send("Page.addScriptToEvaluateOnNewDocument", { source: `(() => {
      const buttons = Array.from({ length: 17 }, () => ({ pressed: false, touched: false, value: 0 }));
      const pad = { id: "made up", index: 0, connected: true, mapping: "standard", axes: [0, 0, 0, 0], buttons, timestamp: 0 };
      globalThis.padButton = (at, down) => { buttons[at] = { pressed: down, touched: down, value: down ? 1 : 0 }; pad.timestamp = performance.now(); };
      navigator.getGamepads = () => [pad, null, null, null];
      addEventListener("load", () => dispatchEvent(Object.assign(new Event("gamepadconnected"), { gamepad: pad })));
    })()` });
    const pad = async (at) => {
      await page.evaluate(`padButton(${at}, true)`);
      await sleep(120);
      await page.evaluate(`padButton(${at}, false)`);
      await sleep(300);
    };
    await own.home();
    await own.turnOn();
    await own.press("button", "Account");
    await own.press("button", "Sign out");
    await own.press("textbox", "Email");
    await page.until(`document.activeElement.getAttribute("aria-label") === "Email"`, "typing: the text element with the name Email");
    const held = () => page.evaluate(`(() => { const { value, selectionStart: from, selectionEnd: to } = document.activeElement; return value + " " + from + "-" + to; })()`);
    const letter = (key) => own.key(key, { code: "KeyO", text: key, wait: 60 });
    const expect = async (wanted, when) => {
      await sleep(200);
      const now = await held();
      if (now !== wanted) faults.push(`typing: ${when}: "${now}", not "${wanted}"`);
    };
    for (const key of "öÉßя") await letter(key);
    await expect("öÉßя 4-4", "each letter once in the field");
    for (let i = 0; i < 2; i++) await own.key("ArrowLeft");
    await expect("öÉßя 2-2", "the caret in the middle");
    // Another tab in front, twice: the second time the letter comes as soon as the page is back.
    await page.send("Emulation.setFocusEmulationEnabled", { enabled: false });
    const leave = async () => {
      const { targetId } = await page.send("Target.createTarget", { url: "about:blank" });
      await sleep(400);
      if (await page.evaluate("document.visibilityState") !== "hidden") throw new Error("typing: the page is not hidden behind the other tab");
      await page.send("Target.closeTarget", { targetId });
      await page.send("Page.bringToFront");
      await page.until("document.hasFocus()", "typing: the focus back in the page");
    };
    for (const [wait, key, wanted] of [[500, "x", "öÉxßя 3-3"], [0, "y", "öÉxyßя 4-4"]]) {
      await leave();
      await sleep(wait);
      await letter(key);
      await expect(wanted, `a letter ${wait} ms after the page came back`);
    }
    // A selection is there again too, and a letter takes its place.
    for (let i = 0; i < 2; i++) await own.key("ArrowLeft", { modifiers: 8 });
    await expect("öÉxyßя 2-4", "two letters selected");
    await leave();
    await expect("öÉxyßя 2-4", "the selection after the page came back");
    await letter("z");
    await expect("öÉzßя 3-3", "a letter in place of the selection");
    await page.send("Emulation.setFocusEmulationEnabled", { enabled: true });
    // The on-screen keyboard: what a real keyboard types goes in at the end of what it shows.
    // A controller that was just seen has to be at rest first, so its first press may not count.
    for (let press = 0; press < 5; press++) {
      await pad(0);
      if (await page.evaluate(`!!document.querySelector('[data-node][aria-label^="Email, "]')`)) break;
      await sleep(500);
    }
    await page.until(`!!document.querySelector('[data-node][aria-label^="Email, "]')`, "typing: the on-screen keyboard");
    const shown = () => page.evaluate(`document.querySelector('[data-node][aria-label^="Email, "]')?.getAttribute("aria-label")`);
    const before = await shown();
    if (before !== "Email, öÉzßя") faults.push(`typing: the on-screen keyboard shows "${before}", not the field's text`);
    for (const key of "öÉß") await letter(key);
    await sleep(300);
    const after = await shown();
    if (after !== `${before}öÉß`) faults.push(`typing: on the on-screen keyboard: "${after}", not "${before}öÉß"`);
  },

  /** While the game has the input: one line, no change of the page, and no key taken. */
  async game(page, faults) {
    const own = tools(page);
    await own.home();
    await own.turnOn();
    await own.press("button", "Play Rally Forever");
    await page.mark("photonSession", "game: a session");
    // The game takes the input by itself when it starts. Released, and taken again with the button of the session's menu.
    await page.until(`${inPage.nodes} === 0`, "game: no element for a node once the game has started");
    await own.shortcut("Z");
    await own.has("button", "Capture input (Ctrl+Alt+Shift+Z)");
    const at = await page.evaluate("document.activeElement.getAttribute('aria-description') ?? ''");
    if (!at.includes("Ctrl+Alt+Shift+Q opens the session menu")) faults.push(`game: where the focus rests does not say how to go on, but "${at}"`);
    const video = (await own.tree()).find(({ role }) => role === "Video");
    if (video) faults.push(`game: the video element is there beside the app's own picture: "${video.name}"`);
    await own.press("button", "Capture input (Ctrl+Alt+Shift+Z)");
    await page.until(`${inPage.nodes} === 0`, "game: no element for a node once the input is captured");
    await sleep(300);
    await page.evaluate(`(() => {
      globalThis.pageChanges = [];
      const text = document.activeElement.parentElement;
      new MutationObserver((all) => all.forEach(({ type, target, attributeName }) =>
        globalThis.pageChanges.push(type + " " + target.nodeName + " " + (attributeName ?? ""))))
        .observe(text, { subtree: true, childList: true, attributes: true, characterData: true });
    })()`);
    for (let i = 0; i < 10; i++) {
      await own.key("w", { code: "KeyW", text: "w", wait: 20 });
      await sleep(400);
    }
    const changes = await page.evaluate("globalThis.pageChanges");
    if (changes.length) faults.push(`game: ${changes.length} changes of the page while the game has the input: ${changes.slice(0, 4).join(", ")}`);
    const line = await page.evaluate("document.activeElement.parentElement.innerText.trim()");
    if (!line.startsWith("Input captured.")) faults.push(`game: the line that says how to release the input is not there, but "${line.slice(0, 80)}"`);
    const { tag, name } = await own.active();
    if (tag !== "TEXTAREA" || !name.startsWith("Input captured.")) faults.push(`game: ${tag} "${name}" has the focus, not the text element with the same words`);
    await own.shortcut("Z");
    await page.until(`${inPage.nodes} > 0`, "game: the controls again after the input was released");
  },

  /** How long the page works while the library scrolls: a frame, and everything (the mirror writes from a timer). No verdict. */
  async time(page) {
    const own = tools(page);
    await page.send("Performance.enable");
    const worked = async () => (await page.send("Performance.getMetrics")).metrics.find(({ name }) => name === "TaskDuration").value * 1000;
    const run = async () => {
      await page.evaluate("globalThis.frameTimes.length = 0");
      const before = await worked();
      for (let i = 0; i < 60; i++) {
        await page.send("Input.dispatchMouseEvent", { type: "mouseWheel", x: 500, y: 400, deltaX: 0, deltaY: i % 30 < 15 ? 60 : -60 });
        await sleep(25);
      }
      const all = (await worked()) - before;
      const times = (await page.evaluate("globalThis.frameTimes")).filter((time) => time > 0.3).sort((a, b) => a - b);
      const at = (part) => times[Math.floor((times.length - 1) * part)]?.toFixed(2);
      return `${times.length} frames, median ${at(0.5)} ms, 95 % ${at(0.95)} ms; the page worked ${all.toFixed(0)} ms in all`;
    };
    await page.send("Page.addScriptToEvaluateOnNewDocument", { source: `(() => {
      globalThis.frameTimes = [];
      const real = globalThis.requestAnimationFrame;
      globalThis.requestAnimationFrame = (draw) => real((now) => {
        const from = performance.now();
        draw(now);
        globalThis.frameTimes.push(performance.now() - from);
      });
    })()` });
    await page.go("/play/library");
    await page.mark("photonLibraryMs", "time: the library");
    for (let round = 1; round <= 3; round++) {
      console.log(`time ${round}, off: ${await run()}`);
      await own.turnOn();
      console.log(`time ${round}, on:  ${await run()}`);
      await page.evaluate(`document.getElementById("reader-switch").click()`);
      await sleep(300);
    }
  },
};

/** In the page: hears each moment at which the page changes, or a character arrives. */
function watchSecret(secret) {
  const faults = (globalThis.secretFaults = []);
  const pieces = Array.from({ length: secret.length - 1 }, (_, at) => secret.slice(at, at + 2));
  const say = (fault) => faults.includes(fault) || faults.push(fault);
  const plain = (text) => [...text].filter((character) => character !== "•").length;
  addEventListener("input", ({ target }) => {
    if (target.type === "password" && plain(target.value) > 1) say("more than one typed character is in the password element at once");
  }, true);
  new MutationObserver((all) => {
    for (const { target, attributeName, addedNodes } of all) {
      const texts = attributeName ? [target.getAttribute(attributeName) ?? ""] : [...addedNodes].map((node) => node.outerHTML ?? node.data ?? "");
      for (const text of texts) {
        if (pieces.some((piece) => text.includes(piece))) say(`a piece of the password was written into ${target.nodeName}`);
        if (text.includes("•")) say(`stand-in characters were written into ${target.nodeName}`);
      }
    }
  }).observe(document, { subtree: true, childList: true, attributes: true, characterData: true });
}

/** In the page: every text, attribute and value that it holds, and the password element's value apart. */
function readStrings() {
  const strings = [];
  let field = null;
  for (const element of document.querySelectorAll("body, body *")) {
    if (element.tagName === "SCRIPT") continue;
    for (const { name, value } of element.attributes) strings.push({ where: `${element.tagName} ${name}`, text: value });
    for (const child of element.childNodes) if (child.nodeType === 3) strings.push({ where: `the text of ${element.tagName}`, text: child.data });
    if (element.type === "password") field = element.value;
    else if (typeof element.value === "string") strings.push({ where: `the value of ${element.tagName}`, text: element.value });
  }
  return { field, strings };
}

/** Why this browser is not to be started, or null: on a Mac nothing runs whose signature is broken. */
function browserFault(path) {
  if (!path || !existsSync(path)) return `no browser: there is no file ${path || "(--chrome is not given)"}`;
  if (process.platform !== "darwin") return null;
  const app = path.includes(".app/") ? dirname(dirname(dirname(path))) : path;
  // Not --strict: that also refuses what Finder writes beside a sound signature.
  const { status, stderr } = spawnSync("codesign", ["--verify", "--deep", app], { encoding: "utf8" });
  return status === 0 ? null : `the browser's signature is not valid, so it is not started: ${stderr.trim().split("\n")[0]}`;
}

async function main() {
  let options;
  try {
    options = parseArgs({
      options: {
        help: { type: "boolean", short: "h" }, renew: { type: "boolean" }, time: { type: "boolean" }, metal: { type: "boolean" },
        only: { type: "string" }, chrome: { type: "string", default: process.env.PHOTON_CHROME ?? "" },
        bundle: { type: "string", default: join(REPO, "target/play-web") },
        "fake-quasar": { type: "string", default: join(REPO, "shells/photon/target/debug/fake-quasar") },
        out: { type: "string", default: join(REPO, "target/play-a11y") },
      },
    }).values;
    if (options.only && !PARTS[options.only]) throw new Error(`no part ${options.only}`);
  } catch (error) {
    console.error(`${error.message}\n\n${HELP}`);
    process.exit(2);
  }
  if (options.help) {
    console.log(HELP);
    return [];
  }
  const { fault, module } = readBundle(options.bundle);
  const faults = [browserFault(options.chrome), fault].filter(Boolean);
  if (!existsSync(options["fake-quasar"])) faults.push(`no fake-quasar: there is no file ${options["fake-quasar"]}`);
  if (faults.length) return faults;
  console.log(`reading ${module}`);
  mkdirSync(options.out, { recursive: true });
  const parts = options.only ? [options.only] : Object.keys(PARTS).filter((name) => name !== "time" || options.time);
  for (const name of parts) {
    const from = Date.now();
    const servers = await serve(options.bundle, options["fake-quasar"]);
    const page = await openPage(options.chrome, options.metal);
    const own = [];
    try {
      await page.go("/login");
      await page.until("document.readyState === 'complete' && location.pathname === '/login'", "the sign-in's stand-in page");
      const signIn = { token: TOKEN, expires_at: "2036-01-01T00:00:00.000Z", user: JSON.stringify(USER), signed_in_at: String(NOW) };
      await page.evaluate(`for (const [key, value] of Object.entries(${JSON.stringify(signIn)}))
        localStorage.setItem("quasar.auth." + key, value)`);
      await page.send("Accessibility.enable");
      // As in a window that a person uses: headless Chrome says of its page that it has no focus.
      await page.send("Emulation.setFocusEmulationEnabled", { enabled: true });
      await PARTS[name](page, own, options);
      const open = page.listeningFault();
      if (open) own.push(open);
    } catch (error) {
      own.push(`${name}: ${error.message}${servers.words()}`);
    } finally {
      await page.close();
      await servers.stop();
    }
    console.log(`${own.length ? "FAIL" : "ok  "} ${name} (${((Date.now() - from) / 1000).toFixed(0)} s)`);
    faults.push(...own);
  }
  if (options.renew) console.log(`New trees are in ${TREES}. Read them before you commit them.`);
  return faults;
}

main().catch((error) => [error.stack]).then((faults) => {
  for (const fault of faults) console.error(`FAIL ${fault}`);
  process.exit(faults.length ? 1 : 0);
});
