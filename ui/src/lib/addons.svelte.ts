import { invoke } from "@tauri-apps/api/core";
import { SvelteMap } from "svelte/reactivity";
import { player } from "./player.svelte";
import { ui } from "./ui.svelte";

/** Mirrors addons::Catalog. */
export interface Catalog {
  /** Which row it is, whichever way the add-on was added. */
  key: string;
  addon: string;
  kind: string;
  id: string;
  name: string;
  genres: string[];
  needsGenre: boolean;
  search: boolean;
  browse: boolean;
  pages: boolean;
  hidden: boolean;
}

/** Mirrors addons::View. */
export interface Addon {
  id: string;
  name: string;
  host: string;
  description: string;
  version: string;
  logo: string;
  enabled: boolean;
  configurable: boolean;
  offers: ("catalogs" | "details" | "streams" | "subtitles")[];
  catalogs: Catalog[];
  problem: string | null;
  stale: boolean;
}

/** Mirrors addons::Preview. */
export interface Title {
  id: string;
  kind: string;
  name: string;
  poster: string;
  background: string;
  logo: string;
  description: string;
  year: string;
  rating: string;
  genres: string[];
}

export interface Video {
  id: string;
  title: string;
  season: number | null;
  episode: number | null;
  released: string;
  overview: string;
  thumbnail: string;
}

export interface Details extends Title {
  runtime: string;
  cast: string[];
  directors: string[];
  /** What to ask streams for, when the title itself plays. */
  video: string;
  videos: Video[];
}

/** Mirrors addons::Stream. */
export interface Stream {
  name: string;
  detail: string;
  file: string;
  size: number;
  /** Empty when there's no link to play: see `why`. */
  url: string;
  headers: [string, string][];
  why: "torrent" | "page" | null;
  /** The add-on's own mark for links that go together. */
  group: string;
}

export interface Listed {
  titles: Title[];
  loading: boolean;
  error: string | null;
  /** The last page has come. */
  done: boolean;
}

/** Where Discover is. */
export type Place = { scroll: number } & (
  | { at: "browse" }
  | { at: "catalog"; key: string; genre: string }
  | { at: "search"; query: string }
  | { at: "title"; title: Title; season: number | null }
  | { at: "episode"; title: Title; video: Video }
);

/** Pictures fetched at once. */
const PICTURES = 8;

export const kindName = (kind: string) =>
  ({ movie: "Movies", series: "Series", channel: "Channels", tv: "TV" })[kind] ?? (kind.startsWith("anime") ? "Anime" : kind.charAt(0).toUpperCase() + kind.slice(1));

/** What one title is. */
export const kindOf = (kind: string) => ({ movie: "Movie", channel: "Channel" })[kind] ?? kindName(kind);

const plain = (s: string) => s.normalize("NFD").replace(/\p{M}/gu, "").toLowerCase().split(/[^\p{L}\p{N}]+/u).filter(Boolean);
/** Whether every word of `query` is in `name`. */
export function matches(name: string, query: string) {
  const words = plain(name);
  return plain(query).every((q) => words.some((w) => w.startsWith(q)));
}

/** The add-ons, and what Discover shows of them. */
class Addons {
  /** Null until they've been read. */
  list = $state.raw<Addon[] | null>(null);
  /** The rows the user arranged, in order. */
  arranged = $state.raw<{ key: string; hidden: boolean }[]>([]);
  /** Kept while the player has the window, so coming back is where you left. */
  places = $state<Place[]>([{ at: "browse", scroll: 0 }]);
  place = $derived(this.places[this.places.length - 1]);

  on = $derived((this.list ?? []).filter((a) => a.enabled));
  #order = $derived(new Map(this.arranged.map((r, i) => [r.key, i])));
  /** Every row there can be, in order, hidden or not. */
  allRows = $derived(
    this.on
      .flatMap((a) => a.catalogs.filter((c) => c.browse))
      .map((c, i) => ({ c, at: this.#order.get(c.key) ?? this.arranged.length + i }))
      .sort((a, b) => a.at - b.at)
      .map(({ c }) => c),
  );
  rows = $derived(this.allRows.filter((c) => !c.hidden));
  searches = $derived(this.on.flatMap((a) => a.catalogs.filter((c) => c.search)));

  /** What the catalogs answered, by what was asked. */
  #listed = new SvelteMap<string, Listed>();
  #loading: Promise<void> | null = null;

  /** Reads the list, and fetches manifests that are getting old. */
  load() {
    return (this.#loading ??= this.#load().finally(() => (this.#loading = null)));
  }

  async #load() {
    const [list, rows] = await Promise.all([invoke<Addon[]>("addons_list"), invoke<{ key: string; hidden: boolean }[]>("addon_rows")]);
    this.arranged = rows;
    this.list = list;
    if (this.on.some((a) => a.stale)) this.list = await invoke<Addon[]>("addons_refresh");
  }

  async #change(cmd: string, args: Record<string, unknown> = {}) {
    try {
      this.list = await invoke<Addon[]>(cmd, args);
    } catch (e) {
      player.notify("error", String(e));
    }
  }

  /** Adds one by its manifest's address. Throws what's wrong with it. */
  async add(url: string) {
    this.list = await invoke<Addon[]>("addon_add", { url });
  }
  refresh = () => {
    this.#listed.clear();
    return this.#change("addons_refresh");
  };
  remove = (id: string) => this.#change("addon_remove", { id });
  move = (id: string, up: boolean) => this.#change("addon_move", { id, up });
  async enable(id: string, on: boolean) {
    await this.#change("addon_enable", { id, on });
    if (on && this.list?.some((a) => a.id === id && a.stale)) await this.#change("addons_refresh");
  }
  configure = (id: string) => invoke("addon_configure", { id }).catch((e) => player.notify("error", String(e)));

  /** Saves the rows as arranged, those of add-ons that are off included. */
  #arrange(rows: { key: string; hidden: boolean }[]) {
    const here = new Set(rows.map((r) => r.key));
    this.arranged = [...rows, ...this.arranged.filter((r) => !here.has(r.key))];
    return this.#change("addon_set_rows", { rows: this.arranged });
  }
  #rowsNow = () => this.allRows.map((c) => ({ key: c.key, hidden: c.hidden }));
  showRow(key: string, on: boolean) {
    return this.#arrange(this.#rowsNow().map((r) => (r.key === key ? { key, hidden: !on } : r)));
  }
  moveRow(key: string, up: boolean) {
    const rows = this.#rowsNow();
    const from = rows.findIndex((r) => r.key === key);
    const to = from + (up ? -1 : 1);
    if (from < 0 || !rows[to]) return;
    [rows[from], rows[to]] = [rows[to], rows[from]];
    return this.#arrange(rows);
  }

  // Lists --------------------------------------------------------------------

  #key = (c: Catalog, genre: string, search: string) => [c.addon, c.kind, c.id, genre, search].join("\u0000");
  listed = (c: Catalog, genre = "", search = "") => this.#listed.get(this.#key(c, genre, search));

  /** Fetches the catalog's first page, unless it's there already. */
  open(c: Catalog, genre = "", search = "") {
    const now = this.listed(c, genre, search);
    if (!now || (now.error && !now.loading)) void this.more(c, genre, search);
  }

  /** Fetches its next page. */
  async more(c: Catalog, genre = "", search = "") {
    const key = this.#key(c, genre, search);
    const now = this.#listed.get(key) ?? { titles: [], loading: false, error: null, done: false };
    if (now.loading || now.done) return;
    this.#listed.set(key, { ...now, loading: true, error: null });
    try {
      const asked = genre || (c.needsGenre ? c.genres[0] : "");
      const page = await invoke<Title[]>("addon_catalog", { addon: c.addon, kind: c.kind, id: c.id, genre: asked, search, skip: now.titles.length });
      const had = new Set(now.titles.map((t) => t.id));
      const fresh = page.filter((t) => !had.has(t.id));
      this.#listed.set(key, { titles: [...now.titles, ...fresh], loading: false, error: null, done: !c.pages || !fresh.length });
    } catch (e) {
      this.#listed.set(key, { ...now, loading: false, error: String(e) });
    }
  }

  // Getting around -----------------------------------------------------------

  go(place: Place) {
    this.places = [...this.places, place];
  }
  back() {
    if (this.places.length > 1) this.places = this.places.slice(0, -1);
  }
  home() {
    this.places = [{ at: "browse", scroll: 0 }];
  }
  openTitle = (title: Title) => this.go({ at: "title", title: $state.snapshot(title), season: null, scroll: 0 });
  search(query: string) {
    if (!query) return this.home();
    this.places = [{ at: "browse", scroll: 0 }, { at: "search", query, scroll: 0 }];
  }
  /** Settings, on its Extensions tab. */
  manage() {
    ui.settingsTab = "extensions";
    ui.settingsOpen = true;
  }

  // Pictures -----------------------------------------------------------------

  #pictures = new Map<string, Promise<string | null>>();
  #fetching = 0;
  #waiting: (() => void)[] = [];

  /** The file with a copy of the picture at `url`, or null if there's none. */
  picture(url: string): Promise<string | null> {
    let picture = this.#pictures.get(url);
    if (!picture) {
      picture = this.#picture(url);
      this.#pictures.set(url, picture);
    }
    return picture;
  }

  async #picture(url: string) {
    if (this.#fetching >= PICTURES) await new Promise<void>((go) => this.#waiting.push(go));
    this.#fetching++;
    try {
      return await invoke<string | null>("addon_picture", { url });
    } catch {
      // Asked for again when it's next on show.
      this.#pictures.delete(url);
      return null;
    } finally {
      this.#fetching--;
      this.#waiting.shift()?.();
    }
  }
}

export const addons = new Addons();

/** Calls `seen` once `el` is in view, or nearly: `{@attach whenNear(() => …)}`. */
export function whenNear(seen: () => void, margin = "400px") {
  return (el: HTMLElement) => {
    const observer = new IntersectionObserver(
      (entries) => {
        if (!entries.some((e) => e.isIntersecting)) return;
        observer.disconnect();
        seen();
      },
      { root: el.closest(".scroll"), rootMargin: margin },
    );
    observer.observe(el);
    return () => observer.disconnect();
  };
}
