import { invoke } from "@tauri-apps/api/core";

/** Mirrors podcasts::Subscription. */
export interface Subscription {
  /** The feed's address, which is what a show is known by. */
  url: string;
  title: string;
  author: string;
  image: string;
  /** When its newest episode came out, in Unix ms. */
  latest: number | null;
  episodes: number;
}

/** Mirrors podcasts::feed::Episode. */
export interface Episode {
  /** The media's address, also what the history knows it by. */
  url: string;
  title: string;
  summary: string;
  published: number | null;
  /** In ms, 0 when unknown. */
  duration: number;
  video: boolean;
}

export interface Feed {
  title: string;
  author: string;
  description: string;
  image: string;
  serial: boolean;
  episodes: Episode[];
}

/** A show in Apple's directory. */
export interface FoundShow {
  url: string;
  title: string;
  author: string;
  image: string;
  genre: string;
}

/** The same for one feed's http and https addresses (mirrors same_feed). */
const feedKey = (url: string) => url.replace(/^https?:\/\//, "").replace(/\/+$/, "");

/** Feeds fetched at once. */
const AT_ONCE = 4;

/** The podcasts subscribed to, and keeping them up to date. */
class Podcasts {
  /** Null until they've been read. */
  shows = $state.raw<Subscription[] | null>(null);
  refreshing = $state(false);
  /** The feeds the last refresh couldn't fetch. */
  #failed = $state.raw<string[]>([]);
  #failedSet = $derived(new Set(this.#failed));
  #showKeys = $derived(new Set((this.shows ?? []).map((s) => feedKey(s.url))));
  /** Their shows' names, those still subscribed to. */
  failed = $derived((this.shows ?? []).filter((s) => this.#failedSet.has(s.url)).map((s) => s.title));
  /** Episodes picked to play one after another. */
  queue = $state.raw<Episode[]>([]);

  #run = 0;

  async load() {
    this.shows = await invoke<Subscription[]>("podcasts_list").catch(() => this.shows ?? []);
  }

  has = (url: string) => this.#showKeys.has(feedKey(url));

  /** Fetches every feed, a few at a time, showing what's new as it comes. */
  async refresh(force = false) {
    const run = ++this.#run;
    const waiting = [...(this.shows ?? [])];
    const failed: string[] = [];
    this.refreshing = waiting.length > 0;
    const worker = async () => {
      for (let show = waiting.shift(); show && run === this.#run; show = waiting.shift()) {
        try {
          if (await invoke<boolean>("podcast_refresh", { url: show.url, force })) await this.load();
        } catch {
          failed.push(show.url);
        }
      }
    };
    await Promise.all(Array.from({ length: AT_ONCE }, worker));
    if (run !== this.#run) return;
    this.#failed = failed;
    this.refreshing = false;
  }

  /** Fetches no more feeds: the page has closed. */
  stop() {
    this.#run++;
    this.refreshing = false;
  }

  async subscribe(url: string, on: boolean) {
    this.shows = await invoke<Subscription[]>("podcast_subscribe", { url, on });
  }

  async import(path: string) {
    this.shows = await invoke<Subscription[]>("podcasts_import", { path });
    void this.refresh();
  }

  toggleQueued(episode: Episode) {
    const rest = this.queue.filter((e) => e.url !== episode.url);
    this.queue = rest.length < this.queue.length ? rest : [...rest, episode];
  }
}

export const podcasts = new Podcasts();

const artwork = new Map<string, Promise<string | null>>();
const lines: (() => void)[] = [];
let loading = 0;

/**
 * The file with a show's artwork, fetched the first time it's shown, a few
 * at a time: a page of search results asks for dozens.
 */
export function artworkFile(url: string): Promise<string | null> {
  let file = artwork.get(url);
  if (!file) {
    file = (async () => {
      if (loading >= 6) await new Promise<void>((next) => lines.push(next));
      loading++;
      try {
        return await invoke<string | null>("podcast_artwork", { url });
      } catch {
        // Offline, say: asked for again next time.
        artwork.delete(url);
        return null;
      } finally {
        loading--;
        lines.shift()?.();
      }
    })();
    artwork.set(url, file);
  }
  return file;
}
