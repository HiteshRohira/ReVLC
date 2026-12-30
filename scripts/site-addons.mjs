// Fills site/addons/, which the site serves and every installed ReVLC reads,
// from addons/: the .lua files, and the catalogue with each file's SHA-256
// and the revlc.version it needs. Part of `npm run deploy:site`.
//
//   node scripts/site-addons.mjs            checks addons/ and fills site/addons/
//   node scripts/site-addons.mjs --live     also checks it against what's published
//   node scripts/site-addons.mjs --clean    removes site/addons/
import { createHash } from "node:crypto";
import { mkdirSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const LIVE = "https://revlc.vercel.app/addons/catalog.json";
const VERSION = /^\d{1,6}(\.\d{1,6}){0,3}$/;
const ID = /^(?!(con|prn|aux|nul|com\d|lpt\d)$)[a-z0-9][a-z0-9-]{0,39}$/;

/** What `field` is in the table that a script's descriptor() returns, or in the constant it names there. */
function described(source, field) {
  const table = source.match(/^function descriptor\(\)([\s\S]*?)^end/m)?.[1] ?? "";
  const value = table.match(new RegExp(`\\b${field}\\s*=\\s*("[^"]*"|[\\w.]+)`))?.[1];
  if (value === undefined || /^["\d]/.test(value)) return value?.replaceAll('"', "");
  return source.match(new RegExp(`^local ${value}\\s*=\\s*"([^"]*)"`, "m"))?.[1];
}

/**
 * The files of the site's folder, by name. Throws with everything that's
 * wrong. The rules are those of `checked` in src-tauri/src/extensions/catalog.rs,
 * which leaves out an entry that breaks one.
 * `api`: the revlc.version of this checkout, for an add-on that doesn't say.
 */
export function build(entries, sources, api) {
  const wrong = [];
  const files = {};
  const text = (t, most) => typeof t === "string" && t.trim() !== "" && [...t].length <= most && !/[\p{Cc}\p{Cf}\u2028\u2029]/u.test(t);
  const seen = new Set();
  const catalog = entries.map((entry) => {
    const { id, file, version, uses } = entry;
    const must = (ok, why) => ok || wrong.push(`${id}: ${why}`);
    must(ID.test(id), "the id can only have a-z, 0-9 and -");
    must(!seen.has(id), "it's there twice");
    seen.add(id);
    must(file === `${id}.lua`, `the file must be ${id}.lua`);
    must(VERSION.test(version), "the version must be numbers, like 1.2.0");
    for (const field of ["title", "author", "category"]) must(text(entry[field], 60), `${field} must be 1 to 60 characters`);
    must(text(entry.description, 200), "description must be 1 to 200 characters");
    must(uses?.length >= 1 && uses.length <= 8 && uses.every((u) => text(u.text, 120)) && new Set(uses.map((u) => u.text)).size === uses.length, "uses must be 1 to 8 different texts of at most 120 characters");
    if (sources[file] === undefined) return void wrong.push(`${id}: addons/${file} isn't there`);
    // The same bytes, and so the same hash, whatever system this runs on.
    const source = sources[file].replaceAll("\r\n", "\n");
    must(Buffer.byteLength(source) <= 2 << 20, "the file is larger than 2 MB");
    const own = described(source, "version");
    must(own === version, `the catalogue says version ${version}, the file says ${own}`);
    const revlc = Number(described(source, "revlc") ?? api);
    must(Number.isInteger(revlc) && revlc >= 1 && revlc <= api, `revlc must be a version up to ${api}`);
    files[file] = source;
    return { ...entry, sha256: createHash("sha256").update(source).digest("hex"), revlc };
  });
  for (const file of Object.keys(sources)) if (!entries.some((e) => e.file === file)) wrong.push(`addons/${file} isn't in the catalogue`);
  if (wrong.length) throw new Error(wrong.join("\n"));
  return { ...files, "catalog.json": `${JSON.stringify(catalog, null, 2)}\n` };
}

const older = (a, b) => {
  const [x, y] = [a, b].map((v) => v.split(".").map(Number));
  const at = [0, 1, 2, 3].find((i) => (x[i] ?? 0) !== (y[i] ?? 0));
  return at !== undefined && (x[at] ?? 0) < (y[at] ?? 0);
};

/** What would keep people who have the `published` add-ons from getting these: installed copies go by the version. */
export function notUpdates(catalog, published) {
  return published.flatMap((was) => {
    const now = catalog.find((e) => e.id === was.id);
    if (!now) return [];
    if (older(now.version, was.version)) return [`${was.id}: ${was.version} is published, which is newer than ${now.version}. Is this checkout up to date?`];
    if (!older(was.version, now.version) && now.sha256 !== was.sha256) return [`${was.id}: the file changed since ${was.version} was published. Give it a higher version, in the file and in the catalogue.`];
    return [];
  });
}

async function main(args) {
  const root = join(dirname(fileURLToPath(import.meta.url)), "..");
  const out = join(root, "site", "addons");
  rmSync(out, { recursive: true, force: true });
  if (args.includes("--clean")) return;

  const read = (...path) => readFileSync(join(root, ...path), "utf8");
  const api = Number(read("src-tauri", "src", "extensions", "revlc.rs").match(/const VERSION: i32 = (\d+);/)?.[1]);
  const sources = Object.fromEntries(readdirSync(join(root, "addons")).filter((f) => f.endsWith(".lua")).map((f) => [f, read("addons", f)]));
  const files = build(JSON.parse(read("addons", "catalog.json")), sources, api);
  const catalog = JSON.parse(files["catalog.json"]);

  if (args.includes("--live")) {
    const answer = await fetch(LIVE, { signal: AbortSignal.timeout(20_000) });
    // None is there before the first time.
    if (!answer.ok && answer.status !== 404) throw new Error(`${LIVE} answered with ${answer.status}`);
    const wrong = answer.ok ? notUpdates(catalog, await answer.json()) : [];
    if (wrong.length) throw new Error(wrong.join("\n"));
  }

  mkdirSync(out, { recursive: true });
  for (const [name, content] of Object.entries(files)) writeFileSync(join(out, name), content);
  console.log(`site/addons: ${catalog.map((e) => `${e.id} ${e.version}`).join(", ")}`);
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  main(process.argv.slice(2)).catch((e) => {
    console.error(`The add-ons can't be published:\n${e.message}`);
    process.exit(1);
  });
}
