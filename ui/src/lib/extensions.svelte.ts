import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { player } from "./player.svelte";
import { ui } from "./ui.svelte";

/** Mirrors `Info` in src-tauri/src/extensions/manager.rs. */
export interface ExtensionInfo {
  name: string;
  title: string;
  version: string | null;
  author: string | null;
  description: string | null;
  shortdesc: string | null;
  url: string | null;
  /** Runs once each time it is chosen, rather than being turned on. */
  trigger: boolean;
  allowed: boolean;
  /** Allowed once, but the file has changed since. */
  changed: boolean;
  active: boolean;
  error: string | null;
  /** What's left to do before it works, as it says itself, while it's on. */
  setup: string | null;
  /** The SHA-256 of the file as listed: allowing it names this. */
  hash: string;
  /** It saved something, which uninstalling it can delete too. */
  hasData: boolean;
  /** What it does, if this is the file of an official add-on. Null for any other, whatever it calls itself. */
  official: Official | null;
}

export interface Listing {
  folder: string;
  extensions: ExtensionInfo[];
  failed: { file: string; error: string }[];
}

/** One thing an official add-on does with the user's things. */
export interface AddonUse {
  icon: string;
  text: string;
}

/** What an official add-on's file does, as said where the file came from. */
export interface Official {
  author: string;
  description: string;
  uses: AddonUse[];
  /** It comes with the app, rather than from ReVLC's site. */
  builtIn: boolean;
}

/** Mirrors `CatalogItem` in src-tauri/src/extensions/catalog.rs. */
export interface CatalogItem {
  id: string;
  file: string;
  title: string;
  version: string;
  author: string;
  category: string;
  icon: string;
  description: string;
  installed: boolean;
  active: boolean;
  allowed: boolean;
  /** False if it needs a newer ReVLC. */
  available: boolean;
  updateAvailable: boolean;
  installedVersion: string | null;
  hash: string | null;
  uses: AddonUse[];
  /** The hash of the file that Get and Update install, which `author` and `uses` are about. */
  offeredHash: string;
  builtIn: boolean;
}

/** One allowed extension in the player's panel of them. */
export interface MenuGroup {
  name: string;
  title: string;
  trigger: boolean;
  active: boolean;
  entries: [id: number, label: string][];
  error: string | null;
}

export interface LogLine {
  extension: string;
  level: "debug" | "info" | "warning" | "error";
  text: string;
}

/** Mirrors `WidgetView` in src-tauri/src/extensions/dialog.rs. */
export interface Widget {
  id: number;
  kind: "label" | "button" | "html" | "text" | "password" | "checkbox" | "dropdown" | "list" | "image" | "spin";
  text: string;
  col: number;
  row: number;
  colSpan: number;
  rowSpan: number;
  checked: boolean;
  values: [id: number, text: string][];
  selected: number[];
  animating: boolean;
  /** Changes whenever the extension changes the widget; never reused. */
  rev: number;
}

export interface DialogView {
  id: number;
  title: string;
  visible: boolean;
  widgets: Widget[];
}

/** A dialog an extension shows, and the window it shows in. */
export interface ShownDialog {
  window: string;
  extension: string;
  dialog: DialogView;
}

/** What a field holds, as the backend's `WidgetValue`. */
export type WidgetValue = { kind: "text"; value: string } | { kind: "checked"; value: boolean } | { kind: "selected"; value: number[] };

const key = (d: { extension: string; dialog: { id: number } }) => `${d.extension}:${d.dialog.id}`;

class Extensions {
  /** This window's extension dialogs, by extension and id. */
  dialogs = $state<Record<string, ShownDialog>>({});
  /** Number of currently active add-ons, shown as a badge in the sidebar. */
  activeCount = $state(0);
  #started = false;

  /** Starts showing this window's extension dialogs. */
  start(): Promise<() => void> {
    if (this.#started) return Promise.resolve(() => {});
    this.#started = true;
    const label = getCurrentWebview().label;
    const show = (d: ShownDialog) => {
      const k = key(d);
      if (d.window === label && d.dialog.visible) this.dialogs[k] = d;
      else delete this.dialogs[k];
    };
    const shown = listen<ShownDialog>("extensions://dialog", (e) => show(e.payload));
    const deleted = listen<{ extension: string; id: number }>("extensions://dialog-deleted", (e) => {
      delete this.dialogs[`${e.payload.extension}:${e.payload.id}`];
    });
    // Dialogs from before this page loaded.
    invoke<ShownDialog[]>("extensions_dialogs").then((list) => list.forEach(show), () => {});
    return Promise.all([shown, deleted]).then((offs) => () => {
      this.#started = false;
      offs.forEach((off) => off());
    });
  }

  press(d: ShownDialog, button: number, values: [number, WidgetValue][]) {
    return invoke("extension_dialog_event", { extension: d.extension, dialog: d.dialog.id, input: { kind: "pressed", button, values } });
  }

  close(d: ShownDialog) {
    delete this.dialogs[key(d)];
    return invoke("extension_dialog_event", { extension: d.extension, dialog: d.dialog.id, input: { kind: "closed" } });
  }

  list = async () => {
    const listing = await invoke<Listing>("extensions_list");
    this.activeCount = listing.extensions.filter((x) => x.active).length;
    return listing;
  };
  catalog = () => invoke<CatalogItem[]>("extensions_catalog");
  menus = () => invoke<MenuGroup[]>("extensions_menus");
  log = () => invoke<LogLine[]>("extensions_log");
  /** Allows the extension as listed (`hash`), or takes that back. */
  allow = (name: string, allowed: boolean, hash?: string) => invoke("extension_allow", { name, allowed, hash: hash ?? null });
  setActive = (name: string, active: boolean) => invoke("extension_set_active", { name, active });
  trigger = (name: string) => invoke("extension_trigger", { name });
  menuItem = (name: string, id: number) => invoke("extension_menu_item", { name, id });
  openFolder = () => invoke("extensions_open_folder");
  /** Installs an official add-on. Offline it can be another version than the one offered: its hash says which. */
  installBundled = (id: string) => invoke<ExtensionInfo>("extension_install_bundled", { id });
  installUrl = (url: string) => invoke<ExtensionInfo>("extension_install_url", { url });
  installFile = (path: string) => invoke<ExtensionInfo>("extension_install_file", { path });
  /** `data`: deletes what it saved too. */
  uninstall = (name: string, data: boolean) => invoke("extension_uninstall", { name, data });
  refreshActiveCount = () => {
    this.list().catch(() => {});
  };
  /** Opens the Add-ons page. What plays would cover it, so then it's the
   *  panel instead, which turns them on and off. */
  openAddons = () => {
    ui.settingsOpen = false;
    ui.dialog = player.showing ? "extensions" : null;
    if (!player.showing) ui.homeView = "addons";
  };
  /** The same in the player window, for Settings in a window of its own. */
  openAddonsThere = () => invoke("open_addons");
  /** Calls `changed` whenever extensions are turned on or off, or allowed. */
  onChanged = (changed: () => void) => listen("extensions://changed", changed);
}

export const extensions = new Extensions();

/** Only these tags are kept from an extension's HTML, with no attributes: its text is not trusted. */
const ALLOWED_TAGS = new Set(["B", "STRONG", "I", "EM", "U", "S", "BR", "P", "DIV", "SPAN", "UL", "OL", "LI", "H1", "H2", "H3", "H4", "H5", "H6", "TABLE", "THEAD", "TBODY", "TR", "TD", "TH", "PRE", "CODE", "SMALL", "BIG", "CENTER", "HR", "FONT", "A", "BLOCKQUOTE"]);

/**
 * Copies `source` into `target`, keeping text and the allowed tags and
 * dropping every attribute, script and style. Links keep their text only.
 */
function copySafe(source: Node, target: Node) {
  for (const node of source.childNodes) {
    if (node.nodeType === Node.TEXT_NODE) {
      target.appendChild(document.createTextNode(node.textContent ?? ""));
    } else if (node.nodeType === Node.ELEMENT_NODE) {
      const tag = (node as Element).tagName;
      if (ALLOWED_TAGS.has(tag)) {
        const copy = document.createElement(tag === "A" || tag === "FONT" || tag === "CENTER" ? "span" : tag.toLowerCase());
        copySafe(node, copy);
        target.appendChild(copy);
      } else if (tag !== "SCRIPT" && tag !== "STYLE" && tag !== "TEMPLATE") {
        copySafe(node, target);
      }
    }
  }
}

/** Shows an extension's HTML in `element`, sanitised (see {@link copySafe}). */
export function safeHtml(element: HTMLElement, html: string) {
  const render = (html: string) => {
    // A document that is never shown: nothing in it loads or runs.
    const parsed = new DOMParser().parseFromString(html, "text/html");
    element.replaceChildren();
    copySafe(parsed.body, element);
  };
  render(html);
  return { update: render };
}
