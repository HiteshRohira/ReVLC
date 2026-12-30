<script module lang="ts">
  import type { Feed, FoundShow } from "./podcasts.svelte";

  // Kept while the player has the window, so coming back lands on the same show.
  const at = $state({
    /** The show that's open, by its feed's address. */
    show: null as string | null,
    /** Which of its episodes to list. */
    filter: "",
    /** Null until picked: serial shows start with their first episode. */
    oldest: null as boolean | null,
    scroll: 0,
    /** The search of Apple's directory. */
    query: "",
  });
  // Raw: a feed can have thousands of episodes, and changes as a whole.
  let feed = $state.raw<{ url: string; feed: Feed } | null>(null);
  let found = $state.raw<{ query: string; shows: FoundShow[] } | null>(null);
  // The newest search and load: an older one no longer says how things stand,
  // even one that was under way when the page was last left.
  let searches = 0;
  let loads = 0;
</script>

<script lang="ts">
  import { onMount, tick, untrack } from "svelte";
  import { invoke } from "@tauri-apps/api/core";
  import { open as openDialog, save as saveDialog } from "@tauri-apps/plugin-dialog";
  import { Check, ChevronLeft, FileDown, FileUp, Link, ListPlus, Play, Plus, Podcast, RefreshCw, Search, Video, Volume2, X } from "@lucide/svelte";
  import Dialog from "./Dialog.svelte";
  import Page from "./Page.svelte";
  import PodcastArt from "./PodcastArt.svelte";
  import VirtualGrid from "./VirtualGrid.svelte";
  import VirtualList from "./VirtualList.svelte";
  import { player, formatTime, resumable } from "./player.svelte";
  import { artworkFile, podcasts, type Episode } from "./podcasts.svelte";
  import { ui } from "./ui.svelte";

  const OPML = [{ name: "Podcast lists (OPML)", extensions: ["opml", "xml"] }];

  let typed = $state(at.query);
  let searching = $state(false);
  let searchError = $state<string | null>(null);
  let loading = $state(false);
  let showError = $state<string | null>(null);
  let wholeText = $state(false);
  let address = $state("");
  let adding = $state(false);
  let addError = $state<string | null>(null);
  let input = $state<HTMLInputElement>();
  let scroller = $state<HTMLElement>();

  const open = $derived(at.show && feed?.url === at.show ? feed.feed : null);
  /** What's known of the open show before its feed has loaded. */
  const known = $derived(podcasts.shows?.find((s) => s.url === at.show) ?? found?.shows.find((s) => s.url === at.show) ?? null);
  const subscribed = $derived(at.show !== null && podcasts.has(at.show));
  const shows = $derived(found?.query === at.query ? found.shows : []);

  const oldest = $derived(at.oldest ?? open?.serial ?? false);
  const episodeHaystacks = $derived.by(() => {
    const list = open?.episodes ?? [];
    return list.map((e) => `${e.title}\u0000${e.summary}`.toLowerCase());
  });
  const episodes = $derived.by(() => {
    const all = open?.episodes ?? [];
    const words = at.filter.toLowerCase().split(/\s+/).filter(Boolean);
    let list: Episode[];
    if (!words.length) {
      list = oldest ? [...all].reverse() : all;
    } else {
      const hay = episodeHaystacks;
      list = [];
      for (let i = 0; i < all.length; i++) {
        const text = hay[i];
        let ok = true;
        for (let w = 0; w < words.length; w++) {
          if (!text.includes(words[w])) {
            ok = false;
            break;
          }
        }
        if (ok) list.push(all[i]);
      }
      if (oldest) list.reverse();
    }
    return list;
  });
  const history = $derived(new Map(player.history.map((e) => [e.uri, e])));
  const queued = $derived(new Set(podcasts.queue.map((e) => e.url)));

  const dates = new Intl.DateTimeFormat(undefined, { dateStyle: "medium" });
  const count = (n: number) => `${n.toLocaleString()} episode${n === 1 ? "" : "s"}`;
  const latest = (ms: number | null) => (ms === null ? "" : dates.format(ms));

  onMount(() => {
    let gone = false;
    void podcasts.load().then(() => {
      if (!gone) void podcasts.refresh();
    });
    // Asked again if the page was left before the answer came.
    void search();
    if (at.show) {
      void tick().then(() => scroller?.scrollTo(0, at.scroll));
      void load(at.show);
    }
    return () => {
      gone = true;
      clearTimeout(pause);
      podcasts.stop();
    };
  });

  $effect(() => {
    if (ui.dialog === "podcast") input?.focus();
  });

  // Podcasts picked in the sidebar again: from a show or a search, to the list.
  let picked = ui.podcastsPicked;
  $effect(() => {
    if (ui.podcastsPicked === picked) return;
    picked = ui.podcastsPicked;
    untrack(() => {
      back();
      clearSearch();
    });
  });

  /** Opens a show: what was fetched last time at once, then what's new. */
  function openShow(url: string) {
    clearTimeout(pause);
    Object.assign(at, { show: url, filter: "", oldest: null, scroll: 0 });
    wholeText = false;
    void load(url);
  }

  async function load(url: string, force = false) {
    const id = ++loads;
    loading = true;
    showError = null;
    // Whichever load asks, the cache has the newest there is.
    const read = async () => {
      const cached = await invoke<Feed | null>("podcast_open", { url });
      if (cached && at.show === url) feed = { url, feed: cached };
      // A show found by searching has Apple's copy here. What shows the
      // episode while it plays looks for the feed's own.
      if (cached?.image) void artworkFile(cached.image);
      return cached;
    };
    try {
      const cached = feed?.url === url ? feed.feed : await read();
      const changed = await invoke<boolean>("podcast_refresh", { url, force: force || !cached });
      if (changed || !cached) {
        await read();
        if (podcasts.has(url)) await podcasts.load();
      }
    } catch (e) {
      if (id === loads) showError = String(e);
    } finally {
      if (id === loads) loading = false;
    }
  }

  function back() {
    loads++;
    at.show = null;
    loading = false;
    showError = null;
  }

  async function search() {
    const id = ++searches;
    const query = at.query;
    searching = false;
    searchError = null;
    if (!query || found?.query === query) return;
    searching = true;
    try {
      const answer = await invoke<FoundShow[]>("podcasts_search", { query });
      if (id === searches) found = { query, shows: answer };
    } catch (e) {
      if (id === searches) searchError = String(e);
    } finally {
      if (id === searches) searching = false;
    }
  }

  // Searches once typing pauses, so Apple isn't asked for every letter.
  let pause: ReturnType<typeof setTimeout> | undefined;
  function type(text: string) {
    typed = text;
    clearTimeout(pause);
    if (!text.trim()) clearResults();
    // Not again for a space more.
    else if (text.trim() !== at.query) pause = setTimeout(searchTyped, 400);
  }

  function searchTyped() {
    clearTimeout(pause);
    at.query = typed.trim();
    void search();
  }

  function submitSearch(e: SubmitEvent) {
    e.preventDefault();
    searchTyped();
  }

  function clearSearch() {
    typed = "";
    clearResults();
  }

  function clearResults() {
    clearTimeout(pause);
    searches++;
    at.query = "";
    searching = false;
    searchError = null;
  }

  async function subscribe(on: boolean) {
    try {
      await podcasts.subscribe(at.show!, on);
    } catch (e) {
      player.notify("error", String(e));
    }
  }

  function askAddress() {
    address = "";
    addError = null;
    ui.dialog = "podcast";
  }

  async function add() {
    if (adding) return;
    adding = true;
    addError = null;
    try {
      const url = await invoke<string>("podcast_add", { address });
      await podcasts.load();
      // Closed while it was being looked at: subscribed, but not in the way.
      if (ui.dialog === "podcast") {
        ui.dialog = null;
        openShow(url);
      }
    } catch (e) {
      // The address stays in the box to be changed.
      addError = String(e);
    } finally {
      adding = false;
    }
  }

  async function importList() {
    const file = await openDialog({ multiple: false, title: "Import podcasts", filters: OPML });
    if (typeof file !== "string") return;
    const before = podcasts.shows?.length ?? 0;
    try {
      await podcasts.import(file);
      const added = (podcasts.shows?.length ?? 0) - before;
      player.notify("info", added ? `Added ${added} podcast${added === 1 ? "" : "s"}` : "You already have every podcast in that file");
    } catch (e) {
      player.notify("error", String(e));
    }
  }

  async function exportList() {
    const path = await saveDialog({ title: "Export podcasts", defaultPath: "podcasts.opml", filters: OPML });
    if (!path) return;
    try {
      await invoke("podcasts_export", { path });
      player.notify("info", "Podcasts exported");
    } catch (e) {
      player.notify("error", String(e));
    }
  }

  async function play(list: Episode[]) {
    try {
      await invoke("podcast_play", { episodes: list.map(({ url, title }) => ({ url, title })) });
      return true;
    } catch (e) {
      player.notify("error", String(e));
      return false;
    }
  }

  async function playQueue() {
    if (await play(podcasts.queue)) podcasts.queue = [];
  }
</script>

{#snippet searchBox(label: string, value: string, oninput: (text: string) => void, onclear: () => void)}
  <Search size={15} />
  <input type="text" {value} oninput={(e) => oninput(e.currentTarget.value)} placeholder={label} spellcheck="false" autocomplete="off" aria-label={label}
    onkeydown={(e) => e.key === "Escape" && value && (onclear(), e.stopPropagation())} />
  {#if value}<button type="button" class="clear" aria-label="Clear search" onclick={onclear}><X size={13} /></button>{/if}
{/snippet}

{#snippet tile(show: { url: string; title: string; image: string }, detail: string)}
  <div class="tile">
    <button class="art" aria-label={show.title} onclick={() => openShow(show.url)}><PodcastArt url={show.image} /></button>
    <div class="n" data-tip={show.title}>{show.title}</div>
    <div class="m" data-tip={detail}>{detail}</div>
  </div>
{/snippet}

{#snippet episodeRow(e: Episode)}
  {@const past = history.get(e.url)}
  {@const left = past && resumable(past) ? past : null}
  {@const picked = queued.has(e.url)}
  <li class="row ep" class:played={past?.finished}>
    <button class="main" onclick={() => play([e])}>
      {#if e.video}<Video size={16} />{:else}<Volume2 size={16} />{/if}
      <span class="text">
        <span class="t" data-tip={e.title}>{e.title}</span>
        <span class="d">{[latest(e.published), e.summary].filter(Boolean).join(" · ")}</span>
      </span>
      {#if past?.finished}
        <span class="end state"><Check size={14} />Played</span>
      {:else if left}
        <span class="end state">
          <span class="bar"><b style="width: {(left.position / left.length) * 100}%"></b></span>{Math.max(1, Math.round((left.length - left.position) / 60_000))} min left
        </span>
      {:else if e.duration || past?.length}
        <span class="end tnum">{formatTime(e.duration || past!.length)}</span>
      {/if}
    </button>
    <button class="act" class:on={picked} aria-pressed={picked} aria-label="Queue {e.title}" data-tip={picked ? "Remove from the queue" : "Add to the queue"} onclick={() => podcasts.toggleQueued(e)}>
      {#if picked}<Check size={16} />{:else}<ListPlus size={16} />{/if}
    </button>
  </li>
{/snippet}

<Page title="Podcasts">
  {#snippet actions()}
    {#if at.show}
      <div class="search" role="search">{@render searchBox("Search episodes", at.filter, (text) => (at.filter = text), () => (at.filter = ""))}</div>
    {:else}
      <form class="search" role="search" onsubmit={submitSearch}>{@render searchBox("Search podcasts", typed, type, clearSearch)}</form>
      <button class="btn add" onclick={askAddress}><Link size={16} />Add by URL</button>
    {/if}
  {/snippet}

  {#if at.show}
    <div class="scroll" bind:this={scroller} onscroll={() => (at.scroll = scroller?.scrollTop ?? 0)}>
      <div class="crumbs"><button onclick={back}><ChevronLeft size={15} />{at.query ? "Search results" : "Podcasts"}</button></div>
      <div class="head">
        <div class="art big"><PodcastArt url={known?.image || open?.image || ""} size={56} /></div>
        <div class="about">
          <h2>{open?.title || known?.title || "Podcast"}</h2>
          <p>{open?.author || known?.author || ""}</p>
          {#if open}<p class="sub">{count(open.episodes.length)}{#if open.episodes.some((e) => e.published)}&nbsp;· Latest {latest(Math.max(...open.episodes.map((e) => e.published ?? 0)))}{/if}</p>{/if}
          <div class="tools">
            <button class="btn" class:pri={!subscribed} disabled={!open && !subscribed} aria-pressed={subscribed} onclick={() => subscribe(!subscribed)}>
              {#if subscribed}<Check size={16} />Subscribed{:else}<Plus size={16} />Subscribe{/if}
            </button>
            <button class="btn" disabled={!episodes.length} onclick={() => play(episodes)}><Play size={15} fill="currentColor" />{at.filter.trim() ? "Play these" : "Play all"}</button>
            <button class="btn" disabled={loading} onclick={() => load(at.show!, true)}><RefreshCw size={15} class={loading ? "spin" : ""} />Refresh</button>
          </div>
        </div>
      </div>
      {#if open?.description}
        <p class="blurb" class:whole={wholeText}>{wholeText ? open.description : open.description.replace(/\n+/g, "\n")}</p>
        {#if open.description.length > 240 || open.description.split("\n").length > 3}
          <button class="more" aria-expanded={wholeText} onclick={() => (wholeText = !wholeText)}>{wholeText ? "Show less" : "Show more"}</button>
        {/if}
      {/if}

      {#if showError}
        <p class="note error" role="alert">{showError}{#if open}. These are the episodes from last time.{/if}</p>
        {#if !open}<button class="btn small" onclick={() => load(at.show!)}><RefreshCw size={13} />Try again</button>{/if}
      {/if}
      {#if open}
        <div class="chips" aria-label="Order">
          <button class="chip" class:on={!oldest} aria-pressed={!oldest} onclick={() => (at.oldest = false)}>Newest first</button>
          <button class="chip" class:on={oldest} aria-pressed={oldest} onclick={() => (at.oldest = true)}>Oldest first</button>
        </div>
        {#if episodes.length}
          <VirtualList items={episodes} keyOf={(e) => e.url} rowHeight={57} ariaLabel="Episodes of {open.title}">
            {#snippet children(e)}{@render episodeRow(e)}{/snippet}
          </VirtualList>
        {:else}
          <p class="note">No episodes match that search.</p>
        {/if}
      {:else if loading}
        <p class="note" role="status">Loading episodes…</p>
      {/if}
    </div>
  {:else if at.query}
    <div class="scroll">
      <div class="crumbs"><button onclick={clearSearch}><ChevronLeft size={15} />Podcasts</button></div>
      {#if searching}
        <p class="note" role="status">Searching…</p>
      {:else if searchError}
        <p class="note error" role="alert">{searchError}</p>
        <button class="btn small" onclick={search}><RefreshCw size={13} />Try again</button>
      {:else if shows.length}
        <VirtualGrid items={shows} keyOf={(s) => s.url} minWidth={150} gapY={22} aspectRatio={1}>
          {#snippet children(s)}{@render tile(s, [podcasts.has(s.url) ? "Subscribed" : "", s.author || s.genre].filter(Boolean).join(" · "))}{/snippet}
        </VirtualGrid>
      {:else}
        <p class="note">No podcasts match that search. If you know the show's feed address, add it by URL.</p>
      {/if}
      <p class="credit">Results come from Apple's podcast directory. Your searches are sent to it; nothing else is.</p>
    </div>
  {:else if podcasts.shows?.length}
    <div class="scroll">
      {#if podcasts.failed.length}
        <p class="note error" role="alert">
          {podcasts.failed.length === podcasts.shows.length ? "Couldn't refresh your podcasts. Check your internet connection" : `Couldn't refresh ${podcasts.failed.slice(0, 3).join(", ")}${podcasts.failed.length > 3 ? ` and ${podcasts.failed.length - 3} more` : ""}`}.
        </p>
      {/if}
      <VirtualGrid items={podcasts.shows} keyOf={(s) => s.url} minWidth={150} gapY={22} aspectRatio={1}>
        {#snippet children(s)}{@render tile(s, latest(s.latest) || s.author)}{/snippet}
      </VirtualGrid>
      <div class="foot">
        <button class="btn small" disabled={podcasts.refreshing} onclick={() => podcasts.refresh(true)}><RefreshCw size={13} class={podcasts.refreshing ? "spin" : ""} />{podcasts.refreshing ? "Refreshing…" : "Refresh"}</button>
        <button class="btn small" data-tip="Add the podcasts from another app's OPML file" onclick={importList}><FileDown size={13} />Import…</button>
        <button class="btn small" data-tip="Save your podcasts as an OPML file for another app" onclick={exportList}><FileUp size={13} />Export…</button>
      </div>
    </div>
  {:else if podcasts.shows}
    <div class="blank">
      <Podcast size={44} strokeWidth={1.4} />
      <h2>Follow the podcasts you like</h2>
      <p>Search for a show above, add a feed by its address, or import your podcasts from another app as an OPML file.</p>
      <div class="btns">
        <button class="btn pri" onclick={askAddress}><Link size={16} />Add by URL</button>
        <button class="btn" onclick={importList}><FileDown size={16} />Import…</button>
      </div>
    </div>
  {/if}

  {#if podcasts.queue.length}
    <div class="queue" role="region" aria-label="Queue">
      <span>{count(podcasts.queue.length)} queued</span>
      <button class="btn small" onclick={() => (podcasts.queue = [])}>Clear</button>
      <button class="btn small pri" onclick={playQueue}><Play size={13} fill="currentColor" />Play queue</button>
    </div>
  {/if}
</Page>

{#if ui.dialog === "podcast"}
  <Dialog title="Add a podcast by URL" text="Paste the address of its feed (RSS or Atom), or of its page on Apple Podcasts." submitLabel={adding ? "Checking…" : "Subscribe"} canSubmit={!!address.trim() && !adding} onsubmit={add}>
    <input bind:this={input} bind:value={address} type="text" aria-label="Feed address" placeholder="https://example.com/feed.xml" spellcheck="false" autocomplete="off" />
    {#if addError}<p class="bad" role="alert">{addError}</p>{/if}
  </Dialog>
{/if}

<style>
  .search {
    position: relative;
    display: flex;
    align-items: center;
    width: 260px;
    min-width: 120px;
    color: var(--muted);
  }
  .search > :global(svg) {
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
  .clear:hover {
    background: var(--hover-strong);
    color: var(--text);
  }
  .add {
    flex: none;
  }
  /* In line with what's around it, and clear of the artwork below. */
  p.note.error {
    margin: 10px 0 14px;
  }
  .tile {
    min-width: 0;
  }
  .art {
    display: grid;
    place-items: center;
    width: 100%;
    aspect-ratio: 1;
    border-radius: 10px;
    background: #1f1f23;
    color: var(--faint);
    overflow: hidden;
  }
  .art :global(img) {
    width: 100%;
    height: 100%;
    object-fit: cover;
  }
  button.art:hover {
    filter: brightness(1.12);
  }
  .art.big {
    flex: none;
    width: 168px;
    box-shadow: 0 8px 24px rgb(0 0 0 / 0.4);
  }
  .n {
    margin-top: 9px;
    font-size: 13.5px;
    font-weight: 600;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  /* The same height with nothing in it, so the grid's rows line up. */
  .m {
    margin-top: 2px;
    min-height: 17px;
    font-size: 12px;
    color: var(--muted);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .head {
    display: flex;
    align-items: flex-end;
    gap: 20px;
    margin-bottom: 18px;
  }
  .about {
    min-width: 0;
  }
  .head h2 {
    margin: 0 0 4px;
    font-size: 24px;
    overflow-wrap: anywhere;
  }
  .head p {
    margin: 0;
    color: var(--muted);
  }
  .head .sub {
    margin-top: 2px;
    font-size: 12.5px;
    color: var(--faint);
  }
  .tools {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    margin-top: 14px;
  }
  .blurb {
    display: -webkit-box;
    -webkit-box-orient: vertical;
    -webkit-line-clamp: 3;
    line-clamp: 3;
    max-width: 760px;
    margin: 0;
    overflow: hidden;
    overflow-wrap: anywhere;
    white-space: pre-line;
    font-size: 13px;
    line-height: 1.5;
    color: var(--muted);
    -webkit-user-select: text;
    user-select: text;
  }
  .blurb.whole {
    display: block;
  }
  .more {
    margin-top: 4px;
    font-size: 12.5px;
    font-weight: 600;
    color: var(--text);
  }
  .more:hover {
    text-decoration: underline;
  }
  .chips {
    margin-top: 18px !important;
  }
  /* Every row the same height, which the virtual list counts on. */
  .ep .main {
    box-sizing: border-box;
    height: 56px;
  }
  .text {
    display: flex;
    flex: 1;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
  }
  .ep .text .t,
  .ep .text .d {
    flex: none;
    max-width: 100%;
  }
  .ep .text .t {
    align-self: flex-start;
  }
  .ep.played .t {
    color: var(--muted);
  }
  .state {
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .bar {
    width: 44px;
    height: 3px;
    border-radius: 2px;
    background: rgb(255 255 255 / 0.25);
    overflow: hidden;
  }
  .bar b {
    display: block;
    height: 100%;
    background: var(--acc);
  }
  .foot {
    display: flex;
    gap: 8px;
  }
  .credit {
    margin: 18px 10px 0;
    font-size: 12px;
    color: var(--faint);
  }
  .queue {
    display: flex;
    flex: none;
    align-items: center;
    gap: 8px;
    padding: 10px 24px 10px 28px;
    border-top: 1px solid var(--border);
    font-size: 13px;
  }
  .queue span {
    flex: 1;
  }
  .bad {
    margin: 10px 0 0 !important;
    color: #ff8f96 !important;
  }
  .tools :global(.spin),
  .foot :global(.spin) {
    animation: spin 1s linear infinite;
  }
  @keyframes spin {
    to {
      transform: rotate(360deg);
    }
  }
  @media (prefers-reduced-motion: reduce) {
    .tools :global(.spin),
    .foot :global(.spin) {
      animation: none;
    }
  }
</style>
