<script lang="ts">
  import { prefersReducedMotion } from "svelte/motion";
  import { ChevronLeft, ChevronRight, RefreshCw } from "@lucide/svelte";
  import PosterTile from "./PosterTile.svelte";
  import { shown, type Tiles } from "./shown.svelte";
  import { whenNear } from "./webPictures";

  // An extension's tiles as a row that scrolls sideways.
  let { extension, row }: { extension: string; row: Tiles } = $props();

  const use = (f: number | null, ...args: unknown[]) => void shown.call(extension, f, ...args);
  const near = $derived(row.near);

  let strip = $state<HTMLElement>();
  let atStart = $state(true);
  let atEnd = $state(false);

  function measure() {
    if (!strip) return;
    atStart = strip.scrollLeft < 4;
    atEnd = strip.scrollLeft + strip.clientWidth > strip.scrollWidth - 4;
  }
  $effect(() => {
    void row.items.length;
    measure();
    if (!strip) return;
    const resized = new ResizeObserver(measure);
    resized.observe(strip);
    return () => resized.disconnect();
  });

  const page = (by: number) => strip?.scrollBy({ left: by * (strip.clientWidth - 120), behavior: prefersReducedMotion.current ? "auto" : "smooth" });
</script>

<section aria-label={row.title} {@attach near !== null && whenNear(() => use(near))}>
  <div class="head">
    {#if row.more !== null}<button class="name" onclick={() => use(row.more)}><h2>{row.title}</h2><ChevronRight size={17} /></button>
    {:else}<h2>{row.title}</h2>{/if}
    <span class="sp"></span>
    <button class="nav" aria-label="Scroll {row.title} back" disabled={atStart} onclick={() => page(-1)}><ChevronLeft size={17} /></button>
    <button class="nav" aria-label="Scroll {row.title} on" disabled={atEnd} onclick={() => page(1)}><ChevronRight size={17} /></button>
  </div>
  {#if row.error && !row.items.length}
    <div class="strip problem">
      <p>{row.error}</p>
      {#if row.retry !== null}<button class="btn" onclick={() => use(row.retry)}><RefreshCw size={13} />Try again</button>{/if}
    </div>
  {:else}
    <div class="strip" bind:this={strip} onscroll={measure}>
      {#each row.items as tile, i (i)}<div class="cell"><PosterTile {tile} onopen={() => use(row.open, i + 1)} /></div>
      {:else}{#if row.busy}{#each { length: 10 } as _}<div class="cell"><div class="blank-tile"></div></div>{/each}{/if}{/each}
    </div>
  {/if}
</section>

<style>
  section {
    --cell: 148px;
    margin-bottom: 22px;
  }
  .head {
    display: flex;
    align-items: center;
    gap: 4px;
    margin-bottom: 8px;
  }
  .name {
    display: inline-flex;
    align-items: center;
    gap: 3px;
    border-radius: 7px;
  }
  .head h2 {
    margin: 0;
  }
  .name :global(svg) {
    color: var(--faint);
    transition: transform 0.15s;
  }
  .name:hover :global(svg) {
    color: var(--text);
    transform: translateX(2px);
  }
  .sp {
    flex: 1;
  }
  .nav {
    width: 28px;
    height: 28px;
    border-radius: 50%;
    color: var(--muted);
  }
  .nav:hover:not(:disabled) {
    background: var(--hover-strong);
    color: var(--text);
  }
  .strip {
    display: flex;
    gap: 14px;
    /* As tall as its posters and their two lines, before they come too. */
    min-height: calc(var(--cell) * 1.5 + 47px);
    /* Room for the focus ring, which scrolling would cut off. */
    margin: 0 -28px;
    padding: 4px 28px;
    overflow-x: auto;
    scroll-padding: 0 28px;
    scrollbar-width: none;
  }
  .strip::-webkit-scrollbar {
    display: none;
  }
  .cell {
    flex: none;
    width: var(--cell);
  }
  .blank-tile {
    aspect-ratio: 2 / 3;
    border-radius: 10px;
    background: var(--hover);
  }
  .problem {
    flex-direction: column;
    align-items: flex-start;
    justify-content: center;
    gap: 10px;
    color: var(--muted);
    font-size: 13px;
  }
  .problem p {
    margin: 0;
  }
</style>
