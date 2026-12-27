<script lang="ts">
  import { onMount, tick, untrack } from "svelte";
  import { ChevronLeft, Compass, Info, Play, Puzzle, RefreshCw, Search, Star, X } from "@lucide/svelte";
  import AddonPicture from "./AddonPicture.svelte";
  import { addons, kindName, kindOf, matches, whenNear, type Catalog, type Title } from "./addons.svelte";
  import DiscoverRow from "./DiscoverRow.svelte";
  import DiscoverTitle from "./DiscoverTitle.svelte";
  import Page from "./Page.svelte";
  import PosterTile from "./PosterTile.svelte";
  import Select from "./Select.svelte";
  import { player } from "./player.svelte";
  import { covered, ui } from "./ui.svelte";
  import VirtualGrid from "./VirtualGrid.svelte";

  /** Titles the top of the page takes turns with. */
  const FEATURED = 6;

  const place = $derived(addons.place);
  let scroller = $state<HTMLElement>();
  let typed = $state(untrack(() => (addons.place.at === "search" ? addons.place.query : "")));
  let loadError = $state<string | null>(null);

  async function load() {
    loadError = null;
    try {
      await addons.load();
    } catch (e) {
      loadError = String(e);
    }
  }
  onMount(() => void load());

  // Each place comes back scrolled where it was left.
  $effect(() => {
    const now = place;
    void tick().then(() => scroller?.scrollTo(0, untrack(() => now.scroll)));
    if (now.at === "browse") typed = "";
    else if (now.at === "search") typed = now.query;
  });

  // Discover picked in the sidebar again: back to its first page.
  let picked = ui.discoverPicked;
  $effect(() => {
    if (ui.discoverPicked === picked) return;
    picked = ui.discoverPicked;
    untrack(() => {
      if (addons.places.length > 1) addons.home();
      else scroller?.scrollTo({ top: 0, behavior: "smooth" });
    });
  });

  function onKey(e: KeyboardEvent) {
    if (e.key !== "Escape" || covered(e) || ui.dialog || ui.fullscreen || ui.menu || ui.playlistOpen || ui.messagesOpen || ui.effectsOpen || addons.places.length < 2) return;
    if ((e.target as HTMLElement | null)?.closest("input, [role=listbox], [role=combobox]")) return;
    e.preventDefault();
    e.stopPropagation();
    addons.back();
  }

  // The rows: with both a film and a series one of a name, each says which it is.
  const names = $derived.by(() => {
    const count = new Map<string, number>();
    for (const c of addons.rows) count.set(c.name, (count.get(c.name) ?? 0) + 1);
    return new Map(addons.rows.map((c) => [c.key, count.get(c.name)! > 1 ? `${c.name} · ${kindName(c.kind)}` : c.name]));
  });

  // The top of the page: the first row's titles that have a picture for it.
  const leading = $derived(addons.rows[0]);
  const featured = $derived(leading ? (addons.listed(leading)?.titles ?? []).filter((t) => t.background).slice(0, FEATURED) : []);
  let turn = $state(0);
  const hero = $derived(featured[turn % Math.max(1, featured.length)] as Title | undefined);
  $effect(() => {
    if (leading) untrack(() => addons.open(leading));
  });

  // A catalog's own page.
  const catalog = $derived(place.at === "catalog" ? addons.allRows.find((c) => c.key === place.key) : undefined);
  const genre = $derived(place.at === "catalog" ? place.genre : "");
  const listed = $derived(catalog && addons.listed(catalog, genre));
  $effect(() => {
    const [c, g] = [catalog, genre];
    if (c) untrack(() => addons.open(c, g));
  });
  const genres = $derived<[string, string][]>(catalog ? [...(catalog.needsGenre ? [] : [["", "All"] as [string, string]]), ...catalog.genres.map((g) => [g, g] as [string, string])] : []);
  const more = (c: Catalog) => void addons.more(c, genre);

  // A search, in every catalog that can be searched. What several of them
  // find is listed once. Some catalogs always answer with something, however
  // far off: a kind with nothing by that name is left out when another has it.
  const query = $derived(place.at === "search" ? place.query : "");
  $effect(() => {
    const [q, list] = [query, addons.searches];
    if (q) untrack(() => list.forEach((c) => addons.open(c, "", q)));
  });
  const answers = $derived(query ? addons.searches.map((c) => ({ c, listed: addons.listed(c, "", query) })) : []);
  const found = $derived.by(() => {
    const seen = new Set<string>();
    const groups = new Map<string, Title[]>();
    for (const { c, listed } of answers) {
      for (const t of listed?.titles ?? []) {
        if (seen.has(t.id)) continue;
        seen.add(t.id);
        const name = kindName(c.kind);
        groups.set(name, [...(groups.get(name) ?? []), t]);
      }
    }
    const named = [...groups].filter(([, titles]) => titles.some((t) => matches(t.name, query)));
    // The kind with the very title asked for comes first.
    const exact = (titles: Title[]) => titles.some((t) => t.name.trim().toLowerCase() === query.toLowerCase());
    return named.length || searching ? named.sort((a, b) => Number(exact(b[1])) - Number(exact(a[1]))) : [...groups];
  });
  const searching = $derived(answers.some((a) => !a.listed || a.listed.loading));
  const failed = $derived([...new Set(answers.flatMap((a) => a.listed?.error ?? []))]);

  function submit(e: SubmitEvent) {
    e.preventDefault();
    const q = typed.trim();
    if (q !== query) addons.search(q);
  }
  function clear() {
    typed = "";
    if (query) addons.home();
  }

  // The first add-on, from the empty page.
  let address = $state("");
  let adding = $state(false);
  let addError = $state<string | null>(null);
  async function add(e: SubmitEvent) {
    e.preventDefault();
    if (adding || !address.trim()) return;
    adding = true;
    addError = null;
    try {
      await addons.add(address);
      address = "";
    } catch (e) {
      addError = String(e);
    } finally {
      adding = false;
    }
  }
</script>

<!-- Before App's own handler, which takes every Escape. -->
<svelte:window onkeydowncapture={onKey} />

<Page title="Discover">
  {#snippet actions()}
    {#if addons.searches.length}
      <form class="search" role="search" onsubmit={submit}>
        <Search size={15} />
        <input type="text" bind:value={typed} placeholder="Search movies and series" spellcheck="false" autocomplete="off" aria-label="Search movies and series"
          onkeydown={(e) => e.key === "Escape" && typed && (clear(), e.preventDefault())} />
        {#if typed}<button type="button" class="clear" aria-label="Clear search" onclick={clear}><X size={13} /></button>{/if}
      </form>
    {/if}
    <button class="btn manage" onclick={() => addons.manage()}><Puzzle size={16} />Add-ons</button>
  {/snippet}

  {#if loadError}
    <div class="blank">
      <h2>Your add-ons couldn't be read</h2>
      <p>{loadError}</p>
      <div class="btns"><button class="btn" onclick={load}><RefreshCw size={15} />Try again</button></div>
    </div>
  {:else if addons.list === null}
    <div class="scroll"></div>
  {:else if !addons.list.length}
    <div class="blank">
      <Compass size={44} strokeWidth={1.4} />
      <h2>Find something to watch</h2>
      <p>Experimental add-on system. Add-ons list movies and series, and where to play them from. Paste the address of a compatible add-on's manifest to add it.</p>
      <form class="first" onsubmit={add}>
        <input type="text" bind:value={address} placeholder="https://…/manifest.json" aria-label="Add-on's manifest address" spellcheck="false" autocapitalize="off" autocomplete="off" />
        <button class="btn pri" disabled={adding || !address.trim()}>{adding ? "Adding…" : "Add"}</button>
      </form>
      {#if addError}<p class="wrong" role="alert">{addError}</p>{/if}
    </div>
  {:else}
    <div class="scroll" bind:this={scroller} onscroll={() => (addons.place.scroll = scroller?.scrollTop ?? 0)}>
      {#if place.at === "title" || place.at === "episode"}
        {#key `${place.at} ${place.title.id}`}<DiscoverTitle {place} />{/key}
      {:else if place.at === "catalog"}
        <div class="crumbs"><button onclick={() => addons.back()}><ChevronLeft size={15} />Discover</button></div>
        {#if catalog}
          <div class="chead">
            <h2>{names.get(catalog.key) ?? catalog.name}</h2>
            {#if genres.length > 1}
              <Select value={genre || genres[0][0]} options={genres} label="Show" onchange={(g) => { addons.places[addons.places.length - 1] = { at: "catalog", key: catalog.key, genre: g, scroll: 0 }; }} />
            {/if}
          </div>
          {#key genre}
            <VirtualGrid items={listed?.titles ?? []} keyOf={(t) => t.id} minWidth={148} gapX={16} gapY={20} aspectRatio={2 / 3} captionHeight={43}>
              {#snippet children(title)}<PosterTile {title} />{/snippet}
            </VirtualGrid>
          {/key}
          {#if listed?.error}
            <p class="note error" role="alert">{listed.error}</p>
            <button class="btn small" onclick={() => more(catalog)}><RefreshCw size={13} />Try again</button>
          {:else if listed?.done}
            {#if !listed.titles.length}<p class="note">Nothing here{genre ? ` for ${genre}` : ""}.</p>{/if}
          {:else}
            <!-- The next page, once the end of this one is near. -->
            {#key listed?.titles.length}<p class="note" role="status" {@attach whenNear(() => more(catalog), "900px")}>Loading…</p>{/key}
          {/if}
        {:else}
          <p class="note">The add-on this list came from is off or was removed.</p>
        {/if}
      {:else if place.at === "search"}
        <div class="crumbs"><button onclick={() => addons.back()}><ChevronLeft size={15} />Discover</button></div>
        {#each found as [name, titles] (name)}
          <h2>{name}</h2>
          <VirtualGrid items={titles} keyOf={(t) => t.id} minWidth={148} gapX={16} gapY={20} aspectRatio={2 / 3} captionHeight={43}>
            {#snippet children(title)}<PosterTile {title} />{/snippet}
          </VirtualGrid>
        {/each}
        {#if searching}<p class="note" role="status">Searching…</p>
        {:else if !found.length && !failed.length}<p class="note">Nothing found for “{query}”.</p>{/if}
        {#each failed as why}<p class="note error" role="alert">{why}</p>{/each}
      {:else if !addons.rows.length}
        <div class="note none">
          <p>{!addons.on.length ? "All your add-ons are off." : addons.allRows.length ? "All the rows are hidden." : "None of your add-ons lists movies or series. Add one that does."}</p>
          <button class="btn" onclick={() => addons.manage()}><Puzzle size={15} />Manage add-ons</button>
        </div>
      {:else}
        {#if hero}
          <div class="hero">
            {#key hero.id}
              <div class="back"><AddonPicture url={hero.background} /></div>
              <div class="about">
                {#if hero.logo}
                  <h2 class="logo" aria-label={hero.name}><AddonPicture url={hero.logo}><span class="big">{hero.name}</span></AddonPicture></h2>
                {:else}<h2 class="big">{hero.name}</h2>{/if}
                <p class="facts">
                  {#if hero.rating}<span class="star"><Star size={12} fill="currentColor" />{hero.rating}</span>{/if}
                  <span>{[hero.year, kindOf(hero.kind), ...hero.genres.slice(0, 3)].filter(Boolean).join(" · ")}</span>
                </p>
                <p class="plot">{hero.description}</p>
                <div class="btns">
                  <button class="btn pri" onclick={() => addons.openTitle(hero)}>
                    {#if hero.kind === "movie"}<Play size={15} fill="currentColor" />Watch{:else}<Info size={15} />Episodes{/if}
                  </button>
                </div>
              </div>
            {/key}
            {#if featured.length > 1}
              <div class="dots" role="group" aria-label="Featured">
                {#each featured as t, i (t.id)}<button class:on={t === hero} aria-label={t.name} aria-pressed={t === hero} onclick={() => (turn = i)}></button>{/each}
              </div>
            {/if}
          </div>
        {:else if leading && !addons.listed(leading)?.error && !addons.listed(leading)?.done && !addons.listed(leading)?.titles.length}
          <div class="hero"></div>
        {/if}
        {#each addons.rows as c (c.key)}<DiscoverRow catalog={c} name={names.get(c.key) ?? c.name} />{/each}
      {/if}
    </div>
  {/if}
</Page>

<style>
  .search {
    position: relative;
    display: flex;
    align-items: center;
    width: 280px;
    min-width: 120px;
    color: var(--muted);
  }
  .manage {
    flex: none;
    white-space: nowrap;
  }
  .search :global(svg) {
    position: absolute;
    left: 10px;
    pointer-events: none;
  }
  .search input,
  .first input {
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
  .search input:focus,
  .first input:focus {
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
  .first {
    display: flex;
    gap: 8px;
    width: min(460px, calc(100% - 48px));
    margin-top: 14px;
  }
  .first input {
    padding: 0 12px;
  }
  .blank .wrong {
    color: #ff8f96;
    font-size: 13px;
  }
  .none {
    display: grid;
    justify-items: start;
    gap: 12px;
  }
  .none p {
    margin: 0;
  }
  .chead {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 16px;
    margin-bottom: 14px;
  }
  .chead h2 {
    margin: 0;
  }

  .hero {
    position: relative;
    isolation: isolate;
    height: 320px;
    margin-bottom: 24px;
    border-radius: 16px;
    background: #17171a;
    overflow: hidden;
  }
  .back {
    --at: center 25%;
    position: absolute;
    /* The picture keeps to the right, clear of most of the text. */
    inset: 0 0 0 22%;
    z-index: -1;
  }
  .back::after {
    content: "";
    position: absolute;
    inset: 0;
    background: linear-gradient(to right, #17171a, rgb(23 23 26 / 0.72) 28%, rgb(23 23 26 / 0) 62%), linear-gradient(to top, rgb(23 23 26 / 0.75), rgb(23 23 26 / 0) 45%);
  }
  .about {
    display: flex;
    flex-direction: column;
    justify-content: flex-end;
    box-sizing: border-box;
    height: 100%;
    width: min(500px, 74%);
    padding: 26px 28px;
  }
  .about h2 {
    margin: 0 0 12px;
  }
  .about .big {
    font-size: 30px;
    line-height: 1.15;
    font-weight: 750;
    text-wrap: balance;
  }
  .about .logo {
    --fit: contain;
    --at: left bottom;
    position: relative;
    width: 290px;
    max-width: 100%;
    height: 92px;
  }
  .logo .big {
    align-self: end;
    justify-self: start;
  }
  .facts {
    display: flex;
    align-items: center;
    gap: 8px;
    margin: 0 0 8px;
    font-size: 12.5px;
    color: var(--muted);
  }
  .facts span:last-child {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .star {
    display: inline-flex;
    flex: none;
    align-items: center;
    gap: 4px;
    color: var(--text);
    font-weight: 600;
  }
  .star :global(svg) {
    color: #f5c451;
  }
  .plot {
    display: -webkit-box;
    -webkit-box-orient: vertical;
    -webkit-line-clamp: 3;
    line-clamp: 3;
    margin: 0 0 16px;
    font-size: 13px;
    line-height: 1.5;
    color: rgb(235 235 245 / 0.78);
    overflow: hidden;
  }
  .dots {
    position: absolute;
    right: 20px;
    bottom: 14px;
    display: flex;
  }
  .dots button {
    width: 18px;
    height: 24px;
  }
  .dots button::after {
    content: "";
    width: 7px;
    height: 7px;
    border-radius: 50%;
    background: rgb(255 255 255 / 0.35);
  }
  .dots button:hover::after {
    background: rgb(255 255 255 / 0.7);
  }
  .dots button.on::after {
    background: #fff;
  }
</style>
