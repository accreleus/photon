// The rules of scripts/web/check-play-a11y.mjs, without a browser: what of Chrome's accessibility tree is compared, and what of
// a password may be where. rules.test.mjs tests them.

/** The recorded screens of docs/evidence/a11y-tree, each a fixture of the same name. */
export const SCREENS = [
  "account-appearance", "account-profile", "account-save-failed", "account-signout-confirm", "add-server-empty", "couch-leave",
  "frame-account-menu", "frame-toast", "game-loaded", "home-loaded", "hud-bar", "hud-captured", "hud-pill-bottom",
  "library-loaded", "library-palette", "loader-failure", "loader-step-2", "options-default", "servers-list", "sign-in-empty",
];

/** The character that stands in for each one of a password (`secure_mirror.rs`, STAND_IN). */
export const STAND_IN = "•";

const STATES = ["pressed", "checked", "expanded", "disabled", "focused", "level", "modal", "valuetext"];
/** Chrome's own parts of a text, and what the page has beside the app. */
const LEFT_OUT = new Set(["InlineTextBox", "StaticText", "none", "generic", "LineBreak"]);

/** Chrome's tree (`Accessibility.getFullAXTree`) as [{ depth, role, name, states }], in reading order. */
export function outline(nodes) {
  const byId = new Map(nodes.map((node) => [node.nodeId, node]));
  const found = [];
  const walk = (node, depth) => {
    const role = node.role?.value ?? "none";
    const shown = !node.ignored && !LEFT_OUT.has(role);
    if (shown) {
      const states = (node.properties ?? [])
        .filter(({ name, value }) => STATES.includes(name) && ![false, "false", undefined].includes(value.value))
        .map(({ name, value }) => `${name}=${value.value}`)
        .sort();
      const value = node.value?.value;
      if (value !== undefined && value !== "") states.push(`value=${value}`);
      if (node.description?.value) states.push(`description=${node.description.value}`);
      found.push({ depth, role, name: node.name?.value ?? "", states });
    }
    for (const id of node.childIds ?? []) if (byId.has(id)) walk(byId.get(id), depth + (shown ? 1 : 0));
  };
  for (const node of nodes) if (!byId.has(node.parentId)) walk(node, 0);
  return found;
}

export const write = (found) =>
  found.map(({ depth, role, name, states }) => `${"  ".repeat(depth)}${role} ${JSON.stringify(name)}${states.map((s) => ` [${s}]`).join("")}\n`).join("");

const SAME_ROLE = {
  Button: "button", Navigation: "navigation", ListItem: "listitem", Region: "region", Alert: "alert", Video: "image", Status: "status",
  UrlInput: "textbox", Toolbar: "toolbar", TextInput: "textbox", PasswordInput: "textbox", EmailInput: "textbox", List: "list",
  Image: "image", CheckBox: "checkbox", Group: "group",
};

/** The nodes of a macOS dump (`<name>.native.txt`) as "role name", in reading order; the window left out. */
export function native(text) {
  return text.split("\n").filter(Boolean).flatMap((line) => {
    const [, role, name] = /^\s*(\S+)\s+"(.*)"\s+#\S*$/.exec(line) ?? [];
    if (!role) throw new Error(`not a line of a dump: ${line}`);
    if (role === "Window") return [];
    if (!SAME_ROLE[role]) throw new Error(`no ARIA role is known for ${role}`);
    return [`${SAME_ROLE[role]} ${name}`];
  });
}

/** What only one of two lists has, as lines "- …" (the first) and "+ …" (the second), in order. */
export function differences(first, second) {
  const length = Array.from({ length: first.length + 1 }, () => new Array(second.length + 1).fill(0));
  for (let i = first.length - 1; i >= 0; i--) {
    for (let j = second.length - 1; j >= 0; j--) {
      length[i][j] = first[i] === second[j] ? length[i + 1][j + 1] + 1 : Math.max(length[i + 1][j], length[i][j + 1]);
    }
  }
  const lines = [];
  let i = 0;
  let j = 0;
  while (i < first.length || j < second.length) {
    if (i < first.length && j < second.length && first[i] === second[j]) {
      i++;
      j++;
    } else if (j >= second.length || (i < first.length && length[i + 1][j] >= length[i][j + 1])) lines.push(`- ${first[i++]}`);
    else lines.push(`+ ${second[j++]}`);
  }
  return lines;
}

/**
 * Why a password that was typed (`typed` so far) is where it must not be, or null.
 *
 * `strings`: [{ where, text }] of everything that the page and Chrome's tree hold, but for the value of the password element, which
 * is `field` (null: there is none). The text may be nowhere. In the password element there are stand-in characters, as many as
 * the password has, as in every website's password field; and for the moment until the app takes it, the one character that
 * was just typed.
 */
export function secretFault(typed, { field, strings }) {
  const pieces = [];
  for (let at = 0; at + 2 <= typed.length; at++) pieces.push(typed.slice(at, at + 2));
  for (const { where, text } of strings) {
    const piece = pieces.find((part) => text.includes(part));
    if (piece !== undefined) return `a piece of the password is in ${where}`;
    // Words that count, as "Password, 7 characters".
    if (typed && new RegExp(`\\b${[...typed].length} characters?\\b`).test(text)) return `the password's length is told in ${where}`;
    if (typed && text.includes(STAND_IN)) return `the password's length is in ${where}`;
  }
  const plain = [...(field ?? "")].filter((character) => character !== STAND_IN);
  if (plain.length > 1) return `the password element holds ${plain.length} characters of the password at once`;
  return null;
}
