import { invoke } from "@tauri-apps/api/core";
import { SvelteMap } from "svelte/reactivity";
import { shownLocation } from "./location";
import { isWindows } from "./platform";

/** The extension each address that's a link of one is from. */
const extensions = new SvelteMap<string, string>();
/** The addresses asked about, once each. */
const asked = new Set<string>();
let asking: string[] = [];

function ask(uri: string) {
  if (asked.has(uri)) return;
  asked.add(uri);
  if (!asking.length) {
    // All that are drawn at once are asked about together.
    setTimeout(async () => {
      const uris = asking;
      asking = [];
      const names = await invoke<(string | null)[]>("link_extensions", { uris }).catch(() => []);
      names.forEach((name, i) => name && extensions.set(uris[i], name));
    });
  }
  asking.push(uri);
}

/** Where a media address leads, in a few words for a hint: a link's own
 *  address is long, says little and can hold a key. Files show their path,
 *  and what's on a share its address without the password. */
export function comesFrom(uri: string): string {
  if (!/^(https?|rtmp\w*|rtsp\w*|mms\w*|rtp|udp|srt|rist):\/\//i.test(uri)) return shownLocation(uri.replace(/^(\w+:\/\/)[^/?#]*@/, "$1"), isWindows);
  ask(uri);
  const extension = extensions.get(uri);
  if (extension) return `From the ${extension} add-on`;
  // One that's forgotten: the address is one of ReVLC's own.
  if (/^http:\/\/127\.0\.0\.1:\d+\/torrent\//.test(uri)) return "From an add-on's download";
  const host = /^[^:]+:\/\/(?:[^/?#]*@)?(\[[^\]]*\]|[^/?#:]+)/.exec(uri)?.[1].replace(/^www\./, "");
  return host ? `External link · ${host}` : "External link";
}
