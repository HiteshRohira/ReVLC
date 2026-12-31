// libVLC's options as the Advanced page shows them: the tree VLC's own
// Preferences put them in, searching it, and reading and writing values.

export type Value = boolean | number | string;

type Kind = "bool" | "int" | "float" | "colour" | "text" | "password" | "key" | "module" | "modules" | "openFile" | "saveFile" | "folder" | "font";

export type Place = "general" | "video" | "audio" | "subtitles" | "input" | "shortcuts" | "effects" | "player";

/** Mirrors `Listed` in src-tauri/src/advanced.rs. */
export interface Option {
  name: string;
  module: string;
  moduleName: string;
  category: number;
  subcategory: number;
  kind: Kind;
  label: string;
  help: string;
  default: Value;
  min: number | null;
  max: number | null;
  choices: [Value, string][];
  rule: { is: "editable" } | { is: "elsewhere"; why: Place } | { is: "fixed"; why: string };
  commandLine: boolean;
}

export interface Values {
  values: Record<string, Value>;
  /** Left out since a start with them went wrong. */
  suspended: boolean;
  /** libVLC started with other values. */
  restart: boolean;
  /** So did a video that's open. */
  reopen: boolean;
}

export type Row =
  | { type: "group"; id: string; label: string; depth: number; open: boolean; count: number; changed: number }
  | { type: "option"; id: string; depth: number; option: Option };

// VLC's names for its categories (vlc_config_cat.h), in British spelling.
const CATEGORIES: Record<number, string> = {
  1: "Interface",
  2: "Audio",
  3: "Video",
  4: "Input and codecs",
  5: "Stream output",
  6: "Advanced",
  7: "Playlist",
};
// The general ones (101, 201…) aren't here: as in VLC, their options are
// directly under the category.
const SUBCATEGORIES: Record<number, string> = {
  102: "Main interfaces",
  103: "Control interfaces",
  104: "Hotkeys",
  202: "Output modules",
  203: "Filters",
  204: "Visualisations",
  206: "Resampler",
  302: "Output modules",
  303: "Filters",
  305: "Subtitles / OSD",
  306: "Splitters",
  402: "Access modules",
  403: "Demuxers",
  404: "Video codecs",
  405: "Audio codecs",
  406: "Subtitle codecs",
  407: "Stream filters",
  502: "Sout stream",
  503: "Muxers",
  504: "Access output",
  505: "Packetisers",
  506: "SAP",
  507: "VOD",
  603: "Network",
  702: "Services discovery",
};

/** The headings an option is under, outermost first. */
export function path(o: Option): string[] {
  // Options VLC leaves out of its tree (the saved bookmarks) are its playlist's.
  const parts = [CATEGORIES[o.category] ?? CATEGORIES[7]];
  if (SUBCATEGORIES[o.subcategory]) parts.push(SUBCATEGORIES[o.subcategory]);
  if (o.module !== "core") parts.push(o.moduleName || o.module);
  return parts;
}

interface Group {
  label: string;
  groups: Map<string, Group>;
  options: Option[];
}

/** Everything a search looks through, in lower case. */
export const haystack = (o: Option) => [o.label, o.name, ...path(o), o.help].join("\n").toLowerCase();

/**
 * The rows to show for `options`. `open` says whether a heading, by its id,
 * shows what's under it.
 */
export function rows(options: Option[], values: Record<string, Value>, open: (id: string) => boolean): Row[] {
  const root: Group = { label: "", groups: new Map(), options: [] };
  for (const o of options) {
    let at = root;
    for (const label of path(o)) {
      if (!at.groups.has(label)) at.groups.set(label, { label, groups: new Map(), options: [] });
      at = at.groups.get(label)!;
    }
    at.options.push(o);
  }
  const all = (g: Group): Option[] => [...g.options, ...[...g.groups.values()].flatMap(all)];
  const out: Row[] = [];
  const add = (g: Group, parent: string, depth: number) => {
    for (const o of g.options) out.push({ type: "option", id: o.name, depth, option: o });
    for (const sub of [...g.groups.values()].sort((a, b) => a.label.localeCompare(b.label))) {
      const id = `${parent}/${sub.label}`;
      const under = all(sub);
      const shown = open(id);
      out.push({ type: "group", id, label: sub.label, depth, open: shown, count: under.length, changed: under.filter((o) => o.name in values).length });
      if (shown) add(sub, id, depth + 1);
    }
  };
  add(root, "", 0);
  return out;
}

/** A module list's entries: "a{x=1:2}:b" is a (with settings) and b. */
export function entries(list: string): string[] {
  const out: string[] = [];
  let depth = 0;
  let from = 0;
  for (let i = 0; i <= list.length; i++) {
    const c = list[i];
    if (c === "{") depth++;
    else if (c === "}") depth--;
    else if (c === undefined || (c === ":" && depth <= 0)) {
      if (i > from) out.push(list.slice(from, i));
      from = i + 1;
    }
  }
  return out;
}

export const entryName = (entry: string) => entry.split("{")[0].trim();

/** `list` with the module `name` put at the end, or taken out. */
export const withEntry = (list: string, name: string, on: boolean) =>
  [...entries(list).filter((e) => entryName(e) !== name), ...(on ? [name] : [])].join(":");

/** A value the way the page writes it. */
export function describe(o: Option, value: Value): string {
  if (typeof value === "boolean") return value ? "On" : "Off";
  const choice = o.choices.find(([v]) => v === value);
  if (choice && o.kind !== "modules") return choice[1];
  if (value === "") return "Empty";
  return o.kind === "colour" ? hex(value as number) : String(value);
}

export const hex = (n: number) => `#${(n & 0xffffff).toString(16).padStart(6, "0")}`;
