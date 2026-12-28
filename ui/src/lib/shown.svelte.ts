import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { ui } from "./ui.svelte";

// What extensions add to the window: pages in the sidebar and panels beside
// the video. Mirrors src-tauri/src/extensions/ui.rs, where each part is
// described, and src-tauri/src/extension_host.rs.

/** The number an extension's function is called by. */
type Call = number | null;

export interface Button { title: string; icon: string; tip: string; disabled: boolean; copy: string; confirm: string; pressed: Call }
export interface Hero { items: { title: string; logo: string; picture: string; rating: string; facts: string; text: string; button: string; icon: string }[]; busy: boolean; open: Call }
export interface Tile { title: string; sub: string; rating: string; picture: string; progress: number }
export interface Tiles { title: string; items: Tile[]; busy: boolean; error: string; open: Call; near: Call; more: Call; retry: Call }
export interface About { title: string; logo: string; picture: string; wide: boolean; rating: string; facts: string; tags: string[]; text: string; lines: { label: string; text: string }[] }
export interface Choice { label: string; options: string[]; picked: number; pick: Call }
export interface Item {
  picture: string; icon: string; label: string; title: string; sub: string; text: string; small: string; end: string; status: string;
  bad: boolean; busy: boolean; current: boolean; dim: boolean; switch: { on: boolean; tip: string; changed: Call } | null; buttons: Button[];
}
export interface List { label: string; look: string; items: Item[]; open: Call }
export interface Form { label: string; placeholder: string; button: string; secret: boolean; busy: boolean; error: string; submit: Call }

export type Block = { id: string } & (
  | ({ kind: "hero" } & Hero)
  | ({ kind: "row" | "grid" } & Tiles)
  | ({ kind: "about" } & About)
  | { kind: "heading"; text: string; small: boolean; button: Button | null; choice: Choice | null }
  | ({ kind: "choice" } & Choice)
  | ({ kind: "list" } & List)
  | { kind: "note"; text: string; busy: boolean; error: boolean; button: Button | null }
  | ({ kind: "form" } & Form)
  | { kind: "empty"; icon: string; title: string; text: string; form: Form | null; button: Button | null }
);

export interface View {
  back: string;
  subtitle: string;
  backdrop: string;
  search: { placeholder: string; text: string; submit: Call } | null;
  buttons: Button[];
  blocks: Block[];
}

export interface ShownPage {
  extension: string;
  page: number;
  title: string;
  icon: string;
  /** The last is on show. */
  views: { id: number; view: View }[];
}

export interface ShownPanel {
  window: string;
  extension: string;
  panel: number;
  title: string;
  icon: string;
  tip: string;
  view: View;
  /** Whether the extension opened it, for a window that comes later. */
  open?: boolean;
}

interface State {
  rev: number;
  pages: ShownPage[];
  panels: ShownPanel[];
}

type Change = { rev: number; extension: string; window: string } & (
  | { do: "page"; page: number; title: string; icon: string }
  | { do: "pageGone"; page: number }
  | { do: "push" | "view"; page: number; id: number; view: View }
  | { do: "back"; page: number; keep: number }
  | { do: "block"; page: number; id: number; block: Block }
  | { do: "blockGone"; page: number; id: number; block: string }
  | { do: "panel"; panel: number; title: string; icon: string; tip: string; view: View }
  | { do: "panelGone"; panel: number }
  | { do: "panelOpen"; panel: number; open: boolean }
  /** The extension ended. */
  | { do: "gone" }
);

export const pageKey = (p: { extension: string; page: number }) => `extension:${p.extension}:${p.page}` as const;
export const panelKey = (p: { extension: string; panel: number }) => `${p.extension}:${p.panel}`;

class Shown {
  pages = $state.raw<ShownPage[]>([]);
  /** This window's. */
  panels = $state.raw<ShownPanel[]>([]);
  /** How far down each view was left. */
  scrolls = new Map<string, number>();
  #rev = 0;
  /** Changes that came before the state they're to be made to. */
  #early: Change[] | null = [];
  #label = "";

  start(): Promise<() => void> {
    this.#label = getCurrentWebview().label;
    this.#early = [];
    const listening = listen<Change>("extensions://shown", (e) => (this.#early ? this.#early.push(e.payload) : this.#apply(e.payload)));
    return listening.then(async (off) => {
      const state = await invoke<State | null>("extensions_shown").catch(() => null);
      if (state) {
        this.#rev = state.rev;
        this.pages = state.pages;
        this.panels = state.panels.filter((p) => p.window === this.#label);
        const open = this.panels.find((p) => p.open);
        if (open) this.openPanel(panelKey(open));
      }
      const early = this.#early ?? [];
      this.#early = null;
      early.forEach((c) => this.#apply(c));
      return off;
    });
  }

  #page(c: { extension: string; page: number }, change: (views: ShownPage["views"]) => ShownPage["views"]) {
    this.pages = this.pages.map((p) => (p.page === c.page && p.extension === c.extension ? { ...p, views: change(p.views) } : p));
  }
  #view(c: { extension: string; page: number; id: number }, change: (view: View) => View) {
    this.#page(c, (views) => views.map((v) => (v.id === c.id ? { ...v, view: change(v.view) } : v)));
  }

  #apply(c: Change) {
    if (c.rev <= this.#rev) return;
    this.#rev = c.rev;
    const its = (p: { extension: string }) => p.extension === c.extension;
    switch (c.do) {
      case "page": {
        const added = [...this.pages, { extension: c.extension, page: c.page, title: c.title, icon: c.icon, views: [] }];
        this.pages = added.sort((a, b) => (a.extension < b.extension ? -1 : a.extension > b.extension ? 1 : a.page - b.page));
        break;
      }
      case "pageGone":
        this.pages = this.pages.filter((p) => !its(p) || p.page !== c.page);
        break;
      case "push":
        this.#page(c, (views) => [...views, { id: c.id, view: c.view }]);
        break;
      case "back":
        this.#page(c, (views) => views.slice(0, c.keep));
        break;
      case "view":
        this.#view(c, () => c.view);
        break;
      case "block":
        this.#view(c, (v) => ({ ...v, blocks: v.blocks.some((b) => b.id === c.block.id) ? v.blocks.map((b) => (b.id === c.block.id ? c.block : b)) : [...v.blocks, c.block] }));
        break;
      case "blockGone":
        this.#view(c, (v) => ({ ...v, blocks: v.blocks.filter((b) => b.id !== c.block) }));
        break;
      case "gone":
        this.pages = this.pages.filter((p) => !its(p));
        this.panels = this.panels.filter((p) => !its(p));
        break;
      default:
        if (c.window === this.#label) this.#panel(c);
        // It's in one window at a time.
        else if (c.do !== "panelOpen") this.panels = this.panels.filter((p) => panelKey(p) !== panelKey(c));
    }
    if (ui.panelOpen !== null && !this.panels.some((p) => panelKey(p) === ui.panelOpen)) ui.panelOpen = null;
  }

  #panel(c: Extract<Change, { panel: number }>) {
    const key = panelKey(c);
    if (c.do === "panel") {
      const { extension, window, panel, title, icon, tip, view } = c;
      const now = { extension, window, panel, title, icon, tip, view };
      this.panels = this.panels.some((p) => panelKey(p) === key) ? this.panels.map((p) => (panelKey(p) === key ? now : p)) : [...this.panels, now];
    } else if (c.do === "panelGone") this.panels = this.panels.filter((p) => panelKey(p) !== key);
    else if (c.open) this.openPanel(key);
    else if (ui.panelOpen === key) ui.panelOpen = null;
  }

  openPanel(key: string) {
    ui.playlistOpen = false;
    ui.menu = null;
    ui.panelOpen = key;
  }
  togglePanel = (key: string) => (ui.panelOpen === key ? (ui.panelOpen = null) : this.openPanel(key));

  // An extension that has just ended has nothing left to click.
  #used = (extension: string, event: Record<string, unknown>) => invoke("extension_used", { extension, event }).then(() => {}, () => {});
  /** Calls one of an extension's functions. */
  call = (extension: string, call: Call, ...args: unknown[]) => (call === null ? Promise.resolve() : this.#used(extension, { kind: "call", function: call, args }));
  opened = (p: ShownPage) => this.#used(p.extension, { kind: "opened", page: p.page });
  back = (p: ShownPage) => this.#used(p.extension, { kind: "back", page: p.page });
  panelOpened = (p: ShownPanel) => this.#used(p.extension, { kind: "panelOpened", panel: p.panel });
  home = (p: ShownPage) => this.#used(p.extension, { kind: "home", page: p.page });
}

export const shown = new Shown();
