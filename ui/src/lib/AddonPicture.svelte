<script lang="ts">
  import type { Snippet } from "svelte";
  import { addons, whenNear } from "./addons.svelte";
  import { thumbUrl } from "./player.svelte";

  // A picture from an add-on, fetched once it's nearly in view. What's
  // inside shows until then, and when there isn't one.
  // `now` is for one placed outside what scrolls, which is never "in view".
  let { url, alt = "", now = false, children }: { url: string; alt?: string; now?: boolean; children?: Snippet } = $props();

  let seen = $state(false);
  const near = $derived(now || seen);
  let file = $state<string | null>(null);
  let shown = $state(false);

  $effect(() => {
    let gone = false;
    file = null;
    shown = false;
    if (url && near) addons.picture(url).then((path) => !gone && (file = path));
    return () => (gone = true);
  });
</script>

<span class="pic" {@attach whenNear(() => (seen = true), "300px")}>
  {#if !shown}{@render children?.()}{/if}
  {#if file}<img src={thumbUrl(file)} {alt} class:shown decoding="async" draggable="false" onload={() => (shown = true)} onerror={() => (file = null)} />{/if}
</span>

<style>
  .pic {
    position: absolute;
    inset: 0;
    display: grid;
    place-items: center;
  }
  img {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
    object-fit: var(--fit, cover);
    object-position: var(--at, center);
    opacity: 0;
    transition: opacity 0.2s;
  }
  img.shown {
    opacity: 1;
  }
</style>
