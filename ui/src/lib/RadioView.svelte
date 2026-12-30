<script module lang="ts">
  import type { Station } from "./player.svelte";

  // Kept while the player has the window, so coming back shows the same stations.
  const at = $state({
    /** Favourites, or the directory. Null until the favourites are known. */
    tab: null as "favorites" | "directory" | null,
    query: "",
    tag: "",
    /** What the directory answered, and for which search. */
    found: null as { key: string; stations: Station[] } | null,
  });
</script>

<script lang="ts">
  import { onDestroy, onMount, untrack } from "svelte";
  import { invoke } from "@tauri-apps/api/core";
  import { Radio, RefreshCw, Search, Star, X } from "@lucide/svelte";
  import { contextMenu, playMenu } from "./menus.svelte";
  import Page from "./Page.svelte";
  import { player } from "./player.svelte";

  const GENRES = ["Pop", "Rock", "Jazz", "Classical", "News", "Talk", "Electronic", "Hip hop", "Country", "Oldies", "Chillout", "Dance"];

  let typed = $state(at.query);
  let loading = $state(false);
  /** The search that failed, and why. It's asked again only when the user says, or comes back. */
  let failed = $state<{ key: string; why: string } | null>(null);
  /** The newest request: an answer to an older one is dropped. */
  let request = 0;

  const favorite = $derived(new Set(player.stations.map((s) => s.id)));
  const key = $derived(`${at.query}\u0000${at.tag}`);
  const stations = $derived(at.tab === "favorites" ? player.stations : at.found?.key === key ? at.found.stations : []);

  onMount(async () => {
    await player.loadStations();
    // Straight to your own stations if you have some; the directory otherwise.
    at.tab ??= player.stations.length ? "favorites" : "directory";
  });
  onDestroy(() => clearTimeout(pause));

  // The directory is asked when it's on show and the search has changed.
  $effect(() => {
    if (at.tab !== "directory") return;
    if (at.found?.key === key) {
      // Back to what's here already: one still being asked for is passed over.
      request++;
      loading = false;
    } else if (untrack(() => failed?.key) !== key) search();
  });

  async function search() {
    const id = ++request;
    const asked = key;
    loading = true;
    failed = null;
    try {
      const found = await invoke<Station[]>("radio_stations", { query: at.query, tag: at.tag });
      if (id === request) at.found = { key: asked, stations: found };
    } catch (e) {
      if (id === request) failed = { key: asked, why: String(e) };
    } finally {
      if (id === request) loading = false;
    }
  }

  // Searches once typing pauses, so the directory isn't asked for every letter.
  let pause: ReturnType<typeof setTimeout> | undefined;
  function type(text: string) {
    typed = text;
    clearTimeout(pause);
    if (!text.trim()) at.query = "";
    // Not again for a space more.
    else if (text.trim() !== at.query || at.tab !== "directory") pause = setTimeout(searchTyped, 400);
  }

  /** Shows what the directory has for the words typed, of the genre `tag`. */
  function searchTyped(tag = at.tag) {
    clearTimeout(pause);
    Object.assign(at, { query: typed.trim(), tag, tab: "directory" });
  }

  function submit(e: SubmitEvent) {
    e.preventDefault();
    searchTyped();
  }

  function favorites() {
    clearTimeout(pause);
    at.tab = "favorites";
  }

  const detail = (s: Station) =>
    [s.country, [s.codec, s.bitrate ? `${s.bitrate} kbit/s` : ""].filter(Boolean).join(" "), s.tags.join(", ")].filter(Boolean).join(" · ");
</script>

<Page title="Internet radio">
  {#snippet actions()}
    <form class="search" role="search" onsubmit={submit}>
      <Search size={15} />
      <input type="text" bind:value={() => typed, type} placeholder="Search stations" spellcheck="false" autocomplete="off" aria-label="Search stations"
        onkeydown={(e) => e.key === "Escape" && typed && (type(""), e.stopPropagation())} />
      {#if typed}<button type="button" class="clear" aria-label="Clear search" onclick={() => type("")}><X size={13} /></button>{/if}
    </form>
  {/snippet}

  <div class="scroll">
    <div class="chips" aria-label="Stations to show">
      <button class="chip" class:on={at.tab === "favorites"} aria-pressed={at.tab === "favorites"} onclick={favorites}>Favourites</button>
      <button class="chip" class:on={at.tab === "directory" && !at.tag} aria-pressed={at.tab === "directory" && !at.tag} onclick={() => searchTyped("")}>
        {at.query ? "All genres" : "Popular"}
      </button>
      {#each GENRES as genre}
        {@const on = at.tab === "directory" && at.tag === genre}
        <button class="chip" class:on aria-pressed={on} onclick={() => searchTyped(on ? "" : genre)}>{genre}</button>
      {/each}
    </div>

    {#if at.tab === "directory" && (loading || (at.found?.key !== key && failed?.key !== key))}
      <p class="note" role="status">Asking the radio directory…</p>
    {:else if at.tab === "directory" && failed?.key === key}
      <p class="note error" role="alert">{failed.why}</p>
      <button class="btn small" onclick={search}><RefreshCw size={13} />Try again</button>
    {:else if stations.length}
      <ul class="rows" aria-label={at.tab === "favorites" ? "Favourite stations" : "Stations"}>
        {#each stations as station (station.id)}
          {@const starred = favorite.has(station.id)}
          <li class="row" class:picked={contextMenu.isFor(station.id)}
            {...contextMenu.on(station.id, station.name, () => playMenu(() => player.playStation(station), () => player.queueStation(station)))}>
            <button class="main" data-tip={station.url} onclick={() => player.playStation(station)}>
              <Radio size={17} />
              <span class="t">{station.name}</span>
              <span class="d">{detail(station)}</span>
            </button>
            <button class="act" class:on={starred} aria-pressed={starred} aria-label="{starred ? 'Remove' : 'Add'} {station.name} {starred ? 'from' : 'to'} favourites"
              data-tip={starred ? "Remove from favourites" : "Add to favourites"} onclick={() => player.setFavoriteStation(station, !starred)}>
              <Star size={15} fill={starred ? "currentColor" : "none"} />
            </button>
          </li>
        {/each}
      </ul>
    {:else if at.tab === "favorites"}
      <p class="note">No favourites yet. Star a station to keep it here.</p>
    {:else if at.tab === "directory"}
      {#if at.query || at.tag}
        <p class="note">No stations match that search.</p>
      {:else}
        <p class="note">The radio directory has no stations to show right now.</p>
        <button class="btn small" onclick={search}><RefreshCw size={13} />Try again</button>
      {/if}
    {/if}

    {#if at.tab === "directory"}
      <p class="credit">Stations come from radio-browser.info, a free community directory. Your searches are sent to it; nothing else is.</p>
    {/if}
  </div>
</Page>

<style>
  .search {
    position: relative;
    display: flex;
    align-items: center;
    width: 260px;
    color: var(--muted);
  }
  .search :global(svg) {
    position: absolute;
    left: 10px;
    pointer-events: none;
  }
  .search input {
    box-sizing: border-box;
    width: 100%;
    height: 34px;
    padding: 0 30px 0 32px;
    border-radius: 9px;
    border: 1px solid var(--border);
    background: rgb(0 0 0 / 0.3);
    color: var(--text);
    font: inherit;
    font-size: 13px;
    outline: none;
    -webkit-user-select: text;
    user-select: text;
  }
  .search input:focus {
    border-color: var(--acc);
  }
  .clear {
    position: absolute;
    right: 6px;
    width: 22px;
    height: 22px;
    border-radius: 50%;
    color: var(--muted);
  }
  .clear :global(svg) {
    position: static;
  }
  .clear:hover {
    background: var(--hover-strong);
    color: var(--text);
  }
  .credit {
    margin: 18px 10px 0;
    font-size: 12px;
    color: var(--faint);
  }
</style>
