// node --test scripts/web/play-a11y/rules.test.mjs — the rules of scripts/web/check-play-a11y.mjs, without a browser.
import { test } from "node:test";
import assert from "node:assert/strict";
import { existsSync, readFileSync, readdirSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { SCREENS, differences, native, outline, secretFault, write } from "./rules.mjs";

const here = dirname(fileURLToPath(import.meta.url));
const dumps = join(here, "../../../docs/evidence/a11y-tree");
const ax = (nodeId, role, name, childIds = [], more = {}) => ({
  nodeId, role: { value: role }, name: { value: name }, childIds, ...more,
});

test("Chrome's tree is read in its order, without what it left out", () => {
  const nodes = [
    ax("1", "RootWebArea", "Quasar", ["2", "3"]),
    { ...ax("3", "button", "Home", ["5"], { properties: [{ name: "focused", value: { value: true } }] }), parentId: "1" },
    { ...ax("2", "none", "", ["4"], { ignored: true }), parentId: "1" },
    { ...ax("4", "navigation", "Primary"), parentId: "2" },
    { ...ax("5", "StaticText", "Home"), parentId: "3" },
  ];
  assert.equal(write(outline(nodes)), 'RootWebArea "Quasar"\n  navigation "Primary"\n  button "Home" [focused=true]\n');
});

test("a node's description is written with it", () => {
  const nodes = [ax("1", "image", "Rally Forever", [], { description: { value: "Playing." } })];
  assert.equal(write(outline(nodes)), 'image "Rally Forever" [description=Playing.]\n');
});

test("each recorded screen has a macOS dump that can be read, and there is no other", () => {
  const names = readdirSync(dumps).filter((name) => name.endsWith(".native.txt")).map((name) => name.replace(".native.txt", ""));
  assert.deepEqual(names.sort(), [...SCREENS].sort());
  for (const name of SCREENS) assert.ok(native(readFileSync(join(dumps, `${name}.native.txt`), "utf8")).length > 0, name);
});

test("each recorded screen has a committed tree", () => {
  for (const name of SCREENS) assert.ok(existsSync(join(here, `${name}.txt`)), name);
});

test("a line that only one list has is named with its side", () => {
  assert.deepEqual(differences(["a", "b", "c"], ["a", "c", "d"]), ["- b", "+ d"]);
  assert.deepEqual(differences(["a", "b"], ["b", "a"]).length, 2);
  assert.deepEqual(differences(["a"], ["a"]), []);
});

const page = (field, ...texts) => ({ field, strings: texts.map((text) => ({ where: "somewhere", text })) });

test("a password may be in the password element only, as stand-ins and the one character just typed", () => {
  assert.equal(secretFault("Zq7#", page("••••", "Password", "Sign in")), null);
  assert.equal(secretFault("Zq7#", page("•••#", "Password")), null);
  assert.equal(secretFault("", page("", "•")), null);
  assert.match(secretFault("Zq7#", page("••7#", "Password")), /holds 2 characters/);
  assert.match(secretFault("Zq7#", page("••••", "xZq7#x")), /a piece of the password/);
  assert.match(secretFault("Zq7#", page("••••", "q7")), /a piece of the password/);
  assert.match(secretFault("Zq7#", page("••••", "••••")), /length is in somewhere/);
  assert.match(secretFault("Z", page("•", "•")), /length is in somewhere/);
  assert.match(secretFault("Zq7#", page("••••", "Password, 4 characters")), /length is told in somewhere/);
  assert.match(secretFault("Z", page("•", "Password, 1 character")), /length is told in somewhere/);
  assert.equal(secretFault("Zq7#", page("••••", "Password, filled", "14 characters")), null);
});
