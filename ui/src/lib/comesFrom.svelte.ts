import { invoke } from "@tauri-apps/api/core";
import { SvelteMap } from "svelte/reactivity";
import { shownLocation } from "./location";
import { isWindows } from "./platform";

/** The extension each web address is a link of, or null. */
const extensions = new SvelteMap<string, string | null>();
let asking = new Set<string>();

function ask(uri: string) {
  if (!asking.size) {
    // All that are drawn at once are asked about together.
    setTimeout(async () => {
      const uris = [...asking];
      asking = new Set();
      const names = await invoke<(string | null)[]>("link_extensions", { uris }).catch(() => []);
      uris.forEach((uri, i) => extensions.set(uri, names[i] ?? null));
    });
  }
  asking.add(uri);
}

/** Where a media address leads, in a few words for a hint: a link's own
 *  address is long, says little and can hold a key. Files show their path. */
export function comesFrom(uri: string): string {
  if (!/^(https?|rtmps?|rtsp):\/\//i.test(uri)) return shownLocation(uri, isWindows);
  const extension = extensions.get(uri);
  if (extension === undefined) ask(uri);
  if (extension) return `From the ${extension} extension`;
  const host = /^\w+:\/\/(?:[^/?#]*@)?([^/?#:]+)/.exec(uri)?.[1].replace(/^www\./, "");
  return host ? `External link · ${host}` : "External link";
}
