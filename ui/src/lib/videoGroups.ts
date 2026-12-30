import type { LibraryItem } from "./player.svelte";

export interface Group {
  key: string;
  root: string;
  /** Show name or folder ("" for files directly in the library folder). */
  title: string;
  detail: string;
  art: string | null;
  sections: { label: string | null; items: LibraryItem[] }[];
  /** Every item, in display order. */
  items: LibraryItem[];
}

export type VideoSort = "name" | "modified" | "year" | "length";
export const VIDEO_SORTS: [VideoSort, string][] = [["name", "Name"], ["modified", "Recently modified"], ["year", "Newest release"], ["length", "Longest"]];

/** What a sort goes by, the most first. By name is the order they're listed in. */
const BY: Record<Exclude<VideoSort, "name">, (i: LibraryItem) => number> = {
  modified: (i) => i.modified,
  year: (i) => i.year ?? 0,
  length: (i) => i.duration,
};

/**
 * The library grouped into shows (by season) and folders. A show's episodes
 * stay in their order whatever the sort, which then only places the show.
 */
export function groupVideos(items: LibraryItem[], sort: VideoSort = "name"): Group[] {
  const by = sort === "name" ? null : BY[sort];
  const map = new Map<string, { root: string; show: string | null; folder: string; items: LibraryItem[] }>();
  for (let i = 0; i < items.length; i++) {
    const item = items[i];
    const key = item.show ? `${item.root}\u0000show\u0000${item.show.toLowerCase()}` : `${item.root}\u0000${item.folder}`;
    let entry = map.get(key);
    if (!entry) {
      entry = { root: item.root, show: item.show, folder: item.folder, items: [] };
      map.set(key, entry);
    }
    entry.items.push(item);
  }
  const result: Group[] = [];
  for (const [key, g] of map) {
    const art = g.items.find((i) => i.groupArt)?.groupArt ?? null;
    if (!g.show) {
      if (by) g.items.sort((a, b) => by(b) - by(a));
      result.push({ key, root: g.root, title: g.folder, detail: "", art, sections: [{ label: null, items: g.items }], items: g.items });
      continue;
    }
    const seasons = new Map<number | null, LibraryItem[]>();
    const sorted = [...g.items].sort((a, b) => (a.season ?? 0) - (b.season ?? 0) || (a.episode ?? 0) - (b.episode ?? 0));
    for (let i = 0; i < sorted.length; i++) {
      const item = sorted[i];
      let s = seasons.get(item.season);
      if (!s) {
        s = [];
        seasons.set(item.season, s);
      }
      s.push(item);
    }
    const n = seasons.size;
    result.push({
      key,
      root: g.root,
      title: g.show,
      detail: `${n > 1 ? `${n} seasons · ` : ""}${sorted.length} episode${sorted.length === 1 ? "" : "s"}`,
      art,
      sections: [...seasons.entries()].map(([season, list]) => ({ label: season === null ? "Episodes" : season === 0 ? "Specials" : `Season ${season}`, items: list })),
      items: sorted,
    });
  }
  if (by) {
    const most = new Map(result.map((g) => [g, g.items.reduce((n, i) => Math.max(n, by(i)), 0)]));
    result.sort((a, b) => most.get(b)! - most.get(a)!);
  }
  return result;
}

const pad = (n: number) => String(n).padStart(2, "0");
let indexedFor: LibraryItem[] | null = null;
let indexed: string[] = [];

/** The videos whose name, show, folder, year or episode ("s01e02") have every word of `query`. */
export function searchVideos(items: LibraryItem[], query: string): LibraryItem[] {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  if (!words.length) return items;
  // Made once for a library, not for every letter typed.
  if (indexedFor !== items) {
    indexed = items.map((i) =>
      [i.name, i.title, i.show, i.folder, i.year, i.season !== null && i.episode !== null ? `s${pad(i.season)}e${pad(i.episode)}` : ""].filter(Boolean).join("\u0000").toLowerCase(),
    );
    indexedFor = items;
  }
  return items.filter((_, i) => words.every((w) => indexed[i].includes(w)));
}
