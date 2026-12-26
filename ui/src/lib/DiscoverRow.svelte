<script lang="ts">
  import { ChevronLeft, ChevronRight, RefreshCw } from "@lucide/svelte";
  import { addons, whenNear, type Catalog, type Title } from "./addons.svelte";
  import PosterTile from "./PosterTile.svelte";

  // One catalog as a row of posters that scrolls sideways.
  let { catalog, name }: { catalog: Catalog; name: string } = $props();

  const listed = $derived(addons.listed(catalog));
  const titles = $derived<Title[]>(listed?.titles ?? []);

  let strip = $state<HTMLElement>();
  let atStart = $state(true);
  let atEnd = $state(false);

  function measure() {
    if (!strip) return;
    atStart = strip.scrollLeft < 4;
    atEnd = strip.scrollLeft + strip.clientWidth > strip.scrollWidth - 4;
  }
  $effect(() => {
    void titles.length;
    measure();
    if (!strip) return;
    const resized = new ResizeObserver(measure);
    resized.observe(strip);
    return () => resized.disconnect();
  });

  const page = (by: number) => strip?.scrollBy({ left: by * (strip.clientWidth - 120), behavior: "smooth" });
</script>

<!-- One that turns out empty goes away. -->
{#if !listed || listed.loading || listed.error || titles.length}
  <section aria-label={name} {@attach whenNear(() => addons.open(catalog))}>
    <div class="head">
      <button class="name" onclick={() => addons.go({ at: "catalog", key: catalog.key, genre: "", scroll: 0 })}><h2>{name}</h2><ChevronRight size={17} /></button>
      <span class="sp"></span>
      <button class="nav" aria-label="Scroll {name} back" disabled={atStart} onclick={() => page(-1)}><ChevronLeft size={17} /></button>
      <button class="nav" aria-label="Scroll {name} on" disabled={atEnd} onclick={() => page(1)}><ChevronRight size={17} /></button>
    </div>
    {#if listed?.error && !titles.length}
      <div class="strip problem">
        <p>{listed.error}</p>
        <button class="btn" onclick={() => addons.open(catalog)}><RefreshCw size={13} />Try again</button>
      </div>
    {:else}
      <div class="strip" bind:this={strip} onscroll={measure}>
        {#each titles as title (title.id)}<div class="cell"><PosterTile {title} /></div>
        {:else}{#each { length: 10 } as _}<div class="cell"><div class="blank-tile"></div></div>{/each}{/each}
      </div>
    {/if}
  </section>
{/if}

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
  .name h2 {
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
