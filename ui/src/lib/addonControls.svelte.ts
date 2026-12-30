import { SvelteMap } from "svelte/reactivity";
import { extensions, type ExtensionInfo } from "./extensions.svelte";

/** A question shown under an add-on until it's answered. */
export type Ask = Pick<ExtensionInfo, "name" | "title" | "hash" | "trigger" | "changed"> & { kind: "allow" | "uninstall" };

/**
 * What the Add-ons page and Settings do with an installed add-on. One switch
 * covers both permission and power: turning on an add-on that isn't allowed
 * asks first, then allows and starts it. Turning it off keeps the permission,
 * which holds for that version of the file only.
 */
export class AddonControls {
  /** The add-on as the user was shown it: if its file changes meanwhile, that version isn't allowed. */
  ask = $state<Ask | null>(null);
  error = $state<string | null>(null);
  /** The add-ons being changed, and whether each is to be on. */
  #busy = new SvelteMap<string, boolean>();
  #reload: () => Promise<unknown>;

  constructor(reload: () => Promise<unknown>) {
    this.#reload = reload;
  }

  /** Whether the switch shows as on: what was asked for, until the list says how it went. */
  isOn = (x: ExtensionInfo) => this.#busy.get(x.name) ?? x.active;
  isBusy = (name: string) => this.#busy.has(name);

  async act(name: string, on: boolean, work: () => Promise<unknown>) {
    this.#busy.set(name, on);
    this.error = null;
    try {
      await work();
    } catch (e) {
      this.error = String(e);
    } finally {
      await this.#reload();
      this.#busy.delete(name);
    }
  }

  question(x: ExtensionInfo, kind: Ask["kind"] = "allow") {
    this.error = null;
    this.ask = { name: x.name, title: x.title, hash: x.hash, trigger: x.trigger, changed: x.changed, kind };
  }

  cancel = () => {
    this.ask = null;
  };

  toggle(x: ExtensionInfo) {
    if (this.isBusy(x.name)) return;
    // One that is on stays possible to turn off, though its file changed.
    if (!x.active && !x.allowed) return this.question(x);
    this.ask = null;
    void this.act(x.name, !x.active, () => extensions.setActive(x.name, !x.active));
  }

  run(x: ExtensionInfo) {
    if (this.isBusy(x.name)) return;
    if (!x.allowed) return this.question(x);
    this.ask = null;
    void this.act(x.name, false, () => extensions.trigger(x.name));
  }

  /** Takes the permission back, which also turns it off. */
  forget(x: ExtensionInfo) {
    if (this.isBusy(x.name)) return;
    this.ask = null;
    void this.act(x.name, false, () => extensions.allow(x.name, false));
  }

  /** The user agreed to what `ask` asks. */
  confirm = () => {
    const asked = this.ask;
    if (!asked || this.isBusy(asked.name)) return;
    this.ask = null;
    if (asked.kind === "uninstall") return void this.act(asked.name, false, () => extensions.uninstall(asked.name));
    void this.act(asked.name, !asked.trigger, async () => {
      await extensions.allow(asked.name, true, asked.hash);
      await (asked.trigger ? extensions.trigger(asked.name) : extensions.setActive(asked.name, true));
    });
  };
}
