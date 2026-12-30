import { onMount } from "svelte";
import { SvelteMap } from "svelte/reactivity";
import { extensions, type AddonUse, type CatalogItem, type ExtensionInfo, type Listing, type LogLine } from "./extensions.svelte";
import { shown } from "./shown.svelte";

/** A question to answer before something is done to an add-on (see AddonAsk.svelte). */
export interface Ask {
  /** Get and update install the file that comes with ReVLC first. */
  kind: "get" | "update" | "allow" | "uninstall";
  name: string;
  title: string;
  icon: string;
  /** The version of the file agreed to: another one isn't allowed. */
  hash: string;
  trigger: boolean;
  changed: boolean;
  /** What it does, for the file that comes with ReVLC. Null for any other, whatever it calls itself. */
  uses: AddonUse[] | null;
  /** It saved something, which can go too. */
  hasData: boolean;
  work: (deleteData: boolean) => Promise<unknown>;
}

/**
 * The add-ons there are, and what the Add-ons page does with them.
 * One switch covers both permission and power: turning on an add-on that
 * isn't allowed asks first, then allows and starts it. Turning it off keeps
 * the permission, which holds for that version of the file only.
 */
export class AddonControls {
  listing = $state<Listing | null>(null);
  catalog = $state<CatalogItem[]>([]);
  log = $state<LogLine[]>([]);
  ask = $state<Ask | null>(null);
  #error = $state<string | null>(null);
  /** The add-ons being changed, and whether each is to be on. */
  #busy = new SvelteMap<string, boolean>();

  /** Called while a component is set up: keeps the list as it is now while that's on show. */
  constructor() {
    onMount(() => {
      const load = () => void this.load();
      load();
      const off = extensions.onChanged(load);
      // Files put in the folder meanwhile.
      window.addEventListener("focus", load);
      return () => {
        void off.then((f) => f());
        window.removeEventListener("focus", load);
      };
    });
  }

  /** What went wrong. An add-on's own error shows with it, so isn't repeated here. */
  get error() {
    return this.listing?.extensions.some((x) => x.error === this.#error) ? null : this.#error;
  }

  fail = (e: unknown) => {
    this.#error = String(e);
  };

  load = async () => {
    try {
      [this.listing, this.catalog, this.log] = await Promise.all([extensions.list(), extensions.catalog(), extensions.log()]);
    } catch (e) {
      this.fail(e);
    }
  };

  itemOf = (file: string) => this.catalog.find((c) => c.file === file);
  /** The catalog's icon for an add-on, or that of the page it added. */
  iconOf = (file: string) => this.itemOf(file)?.icon ?? (shown.pages.find((p) => p.extension === file)?.icon || "puzzle");
  /** Whether it's the file that comes with ReVLC, not another by its name. */
  isOurs = (x: ExtensionInfo) => this.itemOf(x.name)?.bundledHash === x.hash;

  /** Whether the switch shows as on: what was asked for, until the list says how it went. */
  isOn = (x: ExtensionInfo) => this.#busy.get(x.name) ?? x.active;
  isBusy = (name: string) => this.#busy.has(name);

  async act(name: string, on: boolean, work: () => Promise<unknown>) {
    this.#busy.set(name, on);
    this.#error = null;
    try {
      await work();
    } catch (e) {
      this.fail(e);
    } finally {
      await this.load();
      this.#busy.delete(name);
    }
  }

  #question(kind: Ask["kind"], x: Pick<ExtensionInfo, "name" | "title" | "hash" | "trigger" | "changed" | "hasData">, uses: Ask["uses"], work: Ask["work"]) {
    this.#error = null;
    const { name, title, hash, trigger, changed, hasData } = x;
    this.ask = { kind, name, title, hash, trigger, changed, hasData, icon: this.iconOf(name), uses, work };
  }

  /** Whether to trust an add-on, before it runs for the first time or since its file changed. */
  askToAllow(x: ExtensionInfo) {
    this.#question("allow", x, this.isOurs(x) ? this.itemOf(x.name)!.uses : null, async () => {
      await extensions.allow(x.name, true, x.hash);
      await (x.trigger ? extensions.trigger(x.name) : extensions.setActive(x.name, true));
    });
  }

  askToUninstall(x: ExtensionInfo) {
    this.#question("uninstall", x, null, (deleteData) => extensions.uninstall(x.name, deleteData));
  }

  /** Installs one that comes with ReVLC, or its newer version, and turns it on. */
  askToGet(item: CatalogItem) {
    const { id, file: name, title, bundledHash: hash, url } = item;
    // Not part of this version of ReVLC: like any other file from the web.
    if (!hash) return void (url && this.install(name, () => extensions.installUrl(url)));
    const start = !item.installed || item.active;
    this.#question(item.installed ? "update" : "get", { name, title, hash, trigger: false, changed: false, hasData: false }, item.uses, async () => {
      const x = await extensions.installBundled(id);
      await extensions.allow(name, true, hash);
      if (start && !x.trigger) await extensions.setActive(name, true);
    });
  }

  /** Installs any other file, then asks whether to trust it. Whether it was installed. */
  async install(what: string, work: () => Promise<ExtensionInfo>) {
    let installed: ExtensionInfo | undefined;
    await this.act(what, false, async () => (installed = await work()));
    if (installed && !installed.allowed) this.askToAllow(installed);
    return installed !== undefined;
  }

  toggle(x: ExtensionInfo) {
    if (this.isBusy(x.name)) return;
    // One that is on stays possible to turn off, though its file changed.
    if (!x.active && !x.allowed) return this.askToAllow(x);
    void this.act(x.name, !x.active, () => extensions.setActive(x.name, !x.active));
  }

  run(x: ExtensionInfo) {
    if (this.isBusy(x.name)) return;
    if (!x.allowed) return this.askToAllow(x);
    void this.act(x.name, false, () => extensions.trigger(x.name));
  }

  /** Takes the permission back, which also turns it off. */
  forget(x: ExtensionInfo) {
    if (!this.isBusy(x.name)) void this.act(x.name, false, () => extensions.allow(x.name, false));
  }

  cancel = () => {
    this.ask = null;
  };

  /** The user agreed to what `ask` asks. */
  confirm = (deleteData = false) => {
    const asked = this.ask;
    if (!asked || this.isBusy(asked.name)) return;
    this.ask = null;
    void this.act(asked.name, asked.kind !== "uninstall" && !asked.trigger, () => asked.work(deleteData));
  };
}
