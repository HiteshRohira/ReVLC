import test from "node:test";
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readdirSync, readFileSync } from "node:fs";
import { build, notUpdates } from "./site-addons.mjs";

const lua = (version, more = "") => `local V = "1.0"\nfunction descriptor()\n  return { title = "Finds", version = ${version}${more} }\nend\n`;
const entry = { id: "finds", file: "finds.lua", title: "Finds", version: "1.0", author: "ReVLC", category: "Test", icon: "tv", description: "Finds things.", uses: [{ icon: "tv", text: "Looks" }] };
const catalogOf = (files) => JSON.parse(files["catalog.json"]);

test("the add-ons in this checkout can be published", () => {
  const dir = new URL("../addons/", import.meta.url);
  const read = (f) => readFileSync(new URL(f, dir), "utf8");
  const names = readdirSync(dir).filter((f) => f.endsWith(".lua"));
  const files = build(JSON.parse(read("catalog.json")), Object.fromEntries(names.map((f) => [f, read(f)])), 3);
  assert.deepEqual(Object.keys(files).sort(), [...names, "catalog.json"].sort());
  for (const e of catalogOf(files)) assert.equal(e.sha256, createHash("sha256").update(files[e.file]).digest("hex"));
});

test("the hash is of the file as it's served, whatever its line endings are here", () => {
  const [unix, windows] = [lua('"1.0"'), lua('"1.0"').replaceAll("\n", "\r\n")].map((source) => build([entry], { "finds.lua": source }, 3));
  assert.deepEqual(unix, windows);
  assert.equal(unix["finds.lua"], lua('"1.0"'));
});

test("the version and the API it needs come from the file itself", () => {
  const revlc = (source) => catalogOf(build([entry], { "finds.lua": source }, 3))[0].revlc;
  assert.equal(revlc(lua("V")), 3);
  assert.equal(revlc(lua("V", ", revlc = 2")), 2);
  assert.throws(() => revlc(lua("V", ", revlc = 4")), /up to 3/);
  assert.throws(() => revlc(lua('"1.1"')), /says version 1\.0, the file says 1\.1/);
});

test("everything the app would leave out is refused, all at once", () => {
  const bad = [{ ...entry, file: "other.lua" }, { ...entry, id: "../x" }, { ...entry, uses: [] }, { ...entry, title: "" }];
  assert.throws(() => build(bad, { "finds.lua": lua("V"), "left.lua": "" }, 3), (e) => ["must be finds.lua", "a-z", "uses must", "title must", "twice", "left.lua isn't in the catalogue"].every((w) => e.message.includes(w)));
  assert.throws(() => build([entry], {}, 3), /finds\.lua isn't there/);
});

test("a changed file needs a higher version than the published one", () => {
  const at = (version, sha256) => [{ id: "finds", version, sha256 }];
  assert.deepEqual(notUpdates(at("1.10", "b"), at("1.9", "a")), []);
  assert.deepEqual(notUpdates(at("1.0", "a"), at("1.0.0", "a")), []);
  assert.deepEqual(notUpdates(at("1.0", "a"), []), []);
  assert.match(notUpdates(at("1.0", "b"), at("1.0", "a"))[0], /higher version/);
  assert.match(notUpdates(at("1.9", "b"), at("1.10", "a"))[0], /up to date/);
});
