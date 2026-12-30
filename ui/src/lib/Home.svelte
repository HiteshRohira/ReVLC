<script module lang="ts">
  import type { LibraryItem } from "./player.svelte";
  import { groupVideos, searchVideos, VIDEO_SORTS, type Group, type VideoSort } from "./videoGroups";

  let cachedRecentFor: LibraryItem[] | null = null;
  let cachedRecent: LibraryItem[] = [];
  let cachedGroupsFor: LibraryItem[] | null = null;
  let cachedGroupsSort: VideoSort = "name";
  let cachedGroups: Group[] = [];

  /** O(N) top-k selection by `modified` descending, preserving relative order on ties. */
  function topRecentlyAdded(items: LibraryItem[], limit = 8): LibraryItem[] {
    if (cachedRecentFor === items) return cachedRecent;
    const top: LibraryItem[] = [];
    for (let i = 0; i < items.length; i++) {
      const item = items[i];
      if (top.length === limit && item.modified <= top[limit - 1].modified) continue;
      let pos = top.length;
      while (pos > 0 && item.modified > top[pos - 1].modified) pos--;
      top.splice(pos, 0, item);
      if (top.length > limit) top.pop();
    }
    cachedRecentFor = items;
    cachedRecent = top;
    return top;
  }

  /** The whole library's groups, which don't change as often as they're asked for. */
  function computeGroups(items: LibraryItem[], sort: VideoSort): Group[] {
    if (cachedGroupsFor !== items || cachedGroupsSort !== sort) cachedGroups = groupVideos(items, sort);
    cachedGroupsFor = items;
    cachedGroupsSort = sort;
    return cachedGroups;
  }

  const SORT_KEY = "revlc.videoSort";
  const savedSort = localStorage.getItem(SORT_KEY);

  // Kept while the player has the window; the order between launches too.
  const at = $state({ query: "", sort: (VIDEO_SORTS.find(([v]) => v === savedSort)?.[0] ?? "name") as VideoSort });
</script>

<script lang="ts">
  import { onMount, tick, untrack } from "svelte";
  import { Clapperboard, Disc3, Film, FolderOpen, FolderPlus, HardDrive, House, Link, ListMusic, Music2, Play, Podcast, Puzzle, Radio, Search, Settings, Webcam, X } from "@lucide/svelte";
  import { player, resumable, formatTime, thumbUrl, cleanTitle, type HistoryEntry } from "./player.svelte";
  import { comesFrom } from "./comesFrom.svelte";
  import ContextMenu, { asksForMenu, type MenuSpot } from "./ContextMenu.svelte";
  import ExtensionIcon from "./ExtensionIcon.svelte";
  import { extensions } from "./extensions.svelte";
  import { pageKey, shown } from "./shown.svelte";
  import { isMac, isWindows } from "./platform";
  import Select from "./Select.svelte";
  import { ui } from "./ui.svelte";
  import UpdateButton from "./UpdateButton.svelte";
  import { jobs } from "./jobs.svelte";
  import { updater } from "./updater.svelte";
  import VirtualGrid from "./VirtualGrid.svelte";
  import VirtualGroups from "./VirtualGroups.svelte";
  import MusicView from "./MusicView.svelte";

  let { onopen, onopenfolder }: { onopen: () => void; onopenfolder: () => void } = $props();

  const view = $derived(ui.homeView);
  const TITLES: Partial<Record<string, string>> = {
    home: "Home", videos: "Videos", music: "Music", playlists: "Playlists", network: "Network shares", radio: "Internet radio", podcasts: "Podcasts", addons: "Add-ons",
  };
  const extensionPage = $derived(shown.pages.find((p) => pageKey(p) === view));
  // Its extension was turned off.
  $effect(() => {
    if (view.startsWith("extension:") && !extensionPage) ui.homeView = "home";
  });
  let seenMusic = $state(false);
  $effect(() => {
    if (view === "music") seenMusic = true;
  });

  onMount(() => {
    extensions.refreshActiveCount();
    const off = extensions.onChanged(() => extensions.refreshActiveCount());
    return () => {
      void off.then((f) => f());
    };
  });

  const continueWatching = $derived(player.history.filter(resumable).slice(0, 4));
  const recent = $derived(player.history.filter((e) => !resumable(e)).slice(0, 8));
  const recentlyAdded = $derived(topRecentlyAdded(player.library.items, 8));
  const isEmpty = $derived(player.history.length === 0 && player.library.items.length === 0);

  const query = $derived(at.query.trim());
  const found = $derived(view === "videos" && query ? searchVideos(player.library.items, query) : null);
  const groups = $derived(view !== "videos" ? [] : found ? groupVideos(found, at.sort) : computeGroups(player.library.items, at.sort));
  $effect(() => localStorage.setItem(SORT_KEY, at.sort));
  // Another search or order starts at the top.
  $effect(() => {
    void [query, at.sort];
    untrack(() => scrollEl?.scrollTo(0, 0));
  });

  // A folder just added comes into view.
  $effect(() => {
    const folder = ui.folderToShow;
    if (folder === null || view !== "videos") return;
    untrack(() => {
      ui.folderToShow = null;
      at.query = "";
      void tick().then(() => scrollEl?.querySelector(`[data-root="${CSS.escape(folder)}"]`)?.scrollIntoView());
    });
  });

  /** The video a right-click menu is open for, and where. */
  let menu = $state.raw<{ at: MenuSpot; uri: string; name: string; items: [string, () => unknown][] } | null>(null);

  function openMenu(e: Event, at: MenuSpot, item: LibraryItem, name: string) {
    e.preventDefault();
    const items: [string, () => unknown][] = [
      ["Play", () => playFromFolder(item)],
      ["Add to queue", () => player.enqueue([item.uri])],
      [isMac ? "Show in Finder" : isWindows ? "Show in Explorer" : "Show in folder", () => player.showInFolder(item.uri)],
    ];
    menu = { at, uri: item.uri, name, items };
  }

  function menuKey(e: KeyboardEvent, item: LibraryItem, name: string) {
    if (!asksForMenu(e)) return;
    e.stopPropagation();
    const r = (e.target as Element).getBoundingClientRect();
    openMenu(e, { x: r.left + 12, y: r.top + 12 }, item, name);
  }

  const base = (path: string) => path.split(/[\\/]/).filter(Boolean).pop() ?? path;
  const left = (e: HistoryEntry) => `${Math.max(1, Math.round((e.length - e.position) / 60000))} min left`;

  /** Plays a library file and the rest of its show or folder after it. */
  function playFromFolder(item: LibraryItem) {
    // All of it, also when a search shows only some.
    const uris = computeGroups(player.library.items, view === "videos" ? at.sort : "name").map((g) => g.items.map((i) => i.uri)).find((g) => g.includes(item.uri)) ?? [item.uri];
    player.playFrom(uris.slice(uris.indexOf(item.uri)));
  }

  /** One line of a folder's and a season's heading, which depends on the system's font. */
  const line = $state({ h3: 17, h4: 15 });
  let scrollEl = $state<HTMLElement>();
  $effect(() => {
    if (!groups.length) return;
    for (const tag of ["h3", "h4"] as const) {
      const heights = [...(scrollEl?.querySelectorAll(`.group > ${tag}`) ?? [])].map((el) => el.getBoundingClientRect().height);
      if (heights.length) line[tag] = Math.min(...heights);
    }
  });
  /** A show's or folder's height in the list, from the styles below. */
  function groupHeight(g: Group, width: number) {
    const cols = Math.max(1, Math.floor((width + 16) / 216));
    const row = (((width - 16 * (cols - 1)) / cols) * 9) / 16 + 65;
    let height = g.art ? 122 : g.title ? line.h3 + 12 : 0;
    for (const sec of g.sections) height += (sec.label && g.sections.length > 1 ? line.h4 + 10 : 0) + Math.ceil(sec.items.length / cols) * row + 10;
    return height;
  }

  const episodeCode = (i: LibraryItem) => (i.season !== null && i.episode !== null ? `S${i.season}·E${i.episode}` : i.episode !== null ? `E${i.episode}` : "");
  /** Tile title: the episode's number and title, or the movie's name. */
  const tileName = (i: LibraryItem, inShow: boolean) =>
    i.show && inShow ? (i.episode !== null ? `${i.episode}. ${i.name || `Episode ${i.episode}`}` : i.name || i.title) : i.name || i.title;
  /** Tile subtitle outside a show's own section: where it's from. */
  const tileFrom = (i: LibraryItem) => (i.show ? `${i.show} · ${episodeCode(i)}` : [i.year, i.folder || base(i.root)].filter(Boolean).join(" · "));
</script>

{#snippet thumb(src: string | null, length: number, progress: number | null, onclick: () => void, title: string, name: string)}
  <!-- Named for the video: otherwise a screen reader hears only the duration. -->
  <button class="th" data-tip={title} aria-label={length > 0 ? `Play ${name}, ${formatTime(length)}` : `Play ${name}`} {onclick}>
    {#if src}<img class="th-img" {src} alt="" loading="lazy" decoding="async" draggable="false" />{:else}<Clapperboard size={28} strokeWidth={1.5} />{/if}
    <span class="hover"><Play size={26} fill="currentColor" /></span>
    {#if length > 0}<span class="dur tnum">{formatTime(length)}</span>{/if}
    {#if progress !== null}<span class="pg"><b style="width: {progress * 100}%"></b></span>{/if}
  </button>
{/snippet}

{#snippet historyTile(e: HistoryEntry, withProgress: boolean)}
  <div class="tile">
    {@render thumb(thumbUrl(e.thumb, player.thumbVersionFor(e.uri)), e.length, withProgress && e.length > 0 ? e.position / e.length : null, () => player.open([e.uri]), comesFrom(e.uri), cleanTitle(e.title))}
    <button class="forget" data-tip="Remove from history" aria-label="Remove {cleanTitle(e.title)} from history" onclick={() => player.forget(e.uri)}><X size={14} /></button>
    <!-- The tip has the whole name, quality and all. -->
    <div class="n" data-tip={e.title}>{cleanTitle(e.title)}</div>
    <div class="m">{withProgress ? left(e) : e.finished ? "Watched" : /^(dvd|dvdsimple|bluray|cdda|vcd):/.test(e.uri) ? "Disc" : e.uri.includes("://") ? "Stream" : "Recently opened"}</div>
  </div>
{/snippet}

{#snippet libraryTile(item: LibraryItem, name: string, sub: string)}
  <div class="tile" class:picked={menu?.uri === item.uri} role="presentation" oncontextmenu={(e) => openMenu(e, { x: e.clientX, y: e.clientY }, item, name)} onkeydown={(e) => menuKey(e, item, name)}>
    {@render thumb(thumbUrl(item.thumb ?? item.art, player.thumbVersionFor(item.uri)), item.duration, null, () => playFromFolder(item), item.uri, name)}
    <div class="n" data-tip={name}>{name}</div>
    <div class="m">{sub}</div>
  </div>
{/snippet}

{#snippet dropZone(title: string, text: string)}
  <div class="drop">
    <Clapperboard size={44} strokeWidth={1.4} />
    <h2>{title}</h2>
    <p>{text}</p>
    <div class="row">
      <button class="btn pri" onclick={onopen}><FolderOpen size={16} />Open…</button>
      <button class="btn" onclick={onopenfolder}><FolderPlus size={16} />Add folder</button>
      <button class="btn" onclick={() => (ui.dialog = "url")}><Link size={16} />Open URL</button>
      <button class="btn" onclick={() => (ui.dialog = "disc")}><Disc3 size={16} />Open disc</button>
    </div>
    <button class="hint" onclick={() => (ui.helpOpen = true)}>Keyboard shortcuts <kbd>?</kbd></button>
  </div>
{/snippet}

<div class="home">
  <aside data-tauri-drag-region>
    <nav>
      <button class="nv" class:on={view === "home"} aria-current={view === "home" ? "page" : undefined} onclick={() => (ui.homeView = "home")}><House size={17} />Home</button>
      <button class="nv" class:on={view === "videos"} aria-current={view === "videos" ? "page" : undefined} onclick={() => (ui.homeView = "videos")}>
        <Film size={17} />Videos{#if player.library.items.length}<em>{player.library.items.length}</em>{/if}
      </button>
      <button class="nv" class:on={view === "music"} aria-current={view === "music" ? "page" : undefined} onclick={() => (ui.homeView = "music")}>
        <Music2 size={17} />Music{#if player.library.music.length}<em>{player.library.music.length}</em>{/if}
      </button>
      <button class="nv" class:on={view === "playlists"} aria-current={view === "playlists" ? "page" : undefined} onclick={() => (ui.homeView = "playlists")}>
        <ListMusic size={17} />Playlists
      </button>
      <h6>Browse</h6>
      {#each shown.pages as p (pageKey(p))}
        {@const key = pageKey(p)}
        <button class="nv" class:on={view === key} aria-current={view === key ? "page" : undefined} onclick={() => (view === key ? ui.extensionPicked++ : (ui.homeView = key))}>
          <ExtensionIcon name={p.icon} size={17} />{p.title}
        </button>
      {/each}
      <button class="nv" onclick={() => (ui.dialog = "disc")}><Disc3 size={17} />Discs…</button>
      <button class="nv" class:on={view === "network"} aria-current={view === "network" ? "page" : undefined} onclick={() => (ui.homeView = "network")}>
        <HardDrive size={17} />Network shares
      </button>
      <button class="nv" class:on={view === "radio"} aria-current={view === "radio" ? "page" : undefined} onclick={() => (ui.homeView = "radio")}>
        <Radio size={17} />Internet radio
      </button>
      <button class="nv" class:on={view === "podcasts"} aria-current={view === "podcasts" ? "page" : undefined} onclick={() => (view === "podcasts" ? ui.podcastsPicked++ : (ui.homeView = "podcasts"))}>
        <Podcast size={17} />Podcasts
      </button>
      <button class="nv" class:on={view === "addons"} aria-current={view === "addons" ? "page" : undefined} onclick={() => (ui.homeView = "addons")}>
        <Puzzle size={17} />Add-ons{#if extensions.activeCount}<em>{extensions.activeCount}</em>{/if}
      </button>
      <h6>Streams</h6>
      <button class="nv" onclick={() => (ui.dialog = "url")}><Link size={17} />Open URL…</button>
      <button class="nv" onclick={() => (ui.dialog = "capture")}><Webcam size={17} />Capture device…</button>
    </nav>
    {#if jobs.streams.length || jobs.list.length}
      {#await import("./ActivityPills.svelte") then { default: ActivityPills }}<div class="doing"><ActivityPills controlsHidden={false} /></div>{/await}
    {/if}
    <div class="appearance">
      <!-- Only its icon while the update button beside it has something to say. -->
      <button class="nv" aria-label="Settings" data-tip={updater.pill ? "Settings" : undefined} onclick={() => (ui.settingsOpen = true)}><Settings size={17} />{#if !updater.pill}Settings{/if}</button>
      <UpdateButton />
    </div>
  </aside>

  <main>
    {#if player.engineError || view === "home" || view === "videos"}
    <div class="top" data-tauri-drag-region>
      <h1 data-tauri-drag-region>{TITLES[view] ?? extensionPage?.title ?? "Add-ons"}</h1>
      <span class="sp" data-tauri-drag-region></span>
      <button class="btn" onclick={() => (ui.dialog = "url")}><Link size={16} />Open URL</button>
      <button class="btn" onclick={onopenfolder}><FolderPlus size={16} />Add folder</button>
      <button class="btn pri" onclick={onopen}><FolderOpen size={16} />Open…</button>
    </div>

    {#if player.engineError}
      {#await import("./EngineError.svelte") then { default: EngineError }}<EngineError />{/await}
    {:else if view === "home"}
      {#if isEmpty}
        {@render dropZone("Drop a video here", "or open a file, add a folder to your library, or play a network stream")}
      {:else}
        <div class="scroll">
          {#if continueWatching.length}
            <h2>Continue watching</h2>
            <div class="grid">{#each continueWatching as e (e.uri)}{@render historyTile(e, true)}{/each}</div>
          {/if}
          {#if recentlyAdded.length}
            <h2>Recently added</h2>
            <div class="grid">{#each recentlyAdded as item (item.uri)}{@render libraryTile(item, item.show ? item.show : tileName(item, false), item.show ? `${episodeCode(item)}${item.name ? ` · ${item.name}` : ""}` : tileFrom(item))}{/each}</div>
          {/if}
          {#if recent.length}
            <h2>Recent</h2>
            <div class="grid">{#each recent as e (e.uri)}{@render historyTile(e, false)}{/each}</div>
          {/if}
          <p class="foot">Drop files or folders anywhere to play them.</p>
        </div>
      {/if}
    {:else if player.library.folders.length === 0}
      {@render dropZone("Build your library", "Add a folder of videos. ReVLC finds every video inside it, including subfolders like seasons.")}
    {:else}
      {#if player.library.items.length}
        <div class="tools">
          <div class="search" role="search">
            <Search size={15} />
            <input type="text" bind:value={at.query} placeholder="Search videos" spellcheck="false" autocomplete="off" aria-label="Search videos"
              onkeydown={(e) => e.key === "Escape" && at.query && ((at.query = ""), e.stopPropagation())} />
            {#if at.query}<button class="clear" aria-label="Clear search" onclick={() => (at.query = "")}><X size={13} /></button>{/if}
          </div>
          <span class="count" role="status">{found?.length ? `${found.length.toLocaleString()} video${found.length === 1 ? "" : "s"}` : ""}</span>
          <span class="by">Sort by</span>
          <Select bind:value={at.sort} options={VIDEO_SORTS} label="Sort videos by" />
        </div>
      {/if}
      <div class="scroll" bind:this={scrollEl}>
        {#if found && !found.length}
          <div class="nothing" role="status">
            <Search size={36} strokeWidth={1.4} />
            <h2>Nothing matches “{query}”</h2>
            <p>Try another name, show, folder or year.</p>
            <button class="btn" onclick={() => (at.query = "")}>Clear search</button>
          </div>
        {/if}
        {#each player.library.folders as root (root)}
          {@const rootGroups = groups.filter((g) => g.root === root)}
          {#if rootGroups.length || !found}
            {@const cut = Math.max(0, root.search(/[\\/][^\\/]*$/))}
            <div class="root" data-root={root}>
              <div data-tip={root}>
                <h2>{base(root)}</h2>
                <!-- Too long, it's cut in the middle: the folder itself stays readable. -->
                <p><span>{root.slice(0, cut)}</span><span class="last">{root.slice(cut)}</span></p>
              </div>
              <button class="btn small" data-tip="Remove from library (files are not deleted)" aria-label="Remove {root} from library" onclick={(e) => player.removeFolder(root, e.detail === 0)}><X size={14} />Remove</button>
            </div>
            {#if rootGroups.length}
              <VirtualGroups items={rootGroups} keyOf={(g) => g.key} heightOf={groupHeight}>
              {#snippet children(g)}
                {#if g.art}
                  <div class="ghead">
                    <img class="poster" src={thumbUrl(g.art, player.thumbVersionFor(g.art))} alt="" loading="lazy" decoding="async" />
                    <div><h3>{g.title || base(g.root)}</h3>{#if g.detail}<p>{g.detail}</p>{/if}</div>
                  </div>
                {:else if g.title}
                  <h3>{g.title}{#if g.detail}<span class="detail">&nbsp;· {g.detail}</span>{/if}</h3>
                {/if}
                {#each g.sections as sec (sec.label)}
                  {#if sec.label && g.sections.length > 1}<h4>{sec.label}</h4>{/if}
                  <VirtualGrid items={sec.items} keyOf={(item) => item.uri}>
                    {#snippet children(item)}
                      {@render libraryTile(item, tileName(item, true), item.show ? "" : item.year ? String(item.year) : "")}
                    {/snippet}
                  </VirtualGrid>
                {/each}
              {/snippet}
              </VirtualGroups>
            {:else}
              <p class="empty">No videos found in this folder.</p>
            {/if}
          {/if}
        {/each}
      </div>
    {/if}
    {:else if view === "playlists"}{#await import("./PlaylistsView.svelte") then { default: PlaylistsView }}<PlaylistsView />{/await}
    {:else if view === "network"}{#await import("./NetworkView.svelte") then { default: NetworkView }}<NetworkView />{/await}
    {:else if view === "podcasts"}{#await import("./PodcastsView.svelte") then { default: PodcastsView }}<PodcastsView />{/await}
    {:else if view === "addons"}{#await import("./AddonsView.svelte") then { default: AddonsView }}<AddonsView />{/await}
    {:else if extensionPage}{#await import("./ExtensionPage.svelte") then { default: ExtensionPage }}{#key pageKey(extensionPage)}<ExtensionPage page={extensionPage} />{/key}{/await}
    {:else if view === "radio"}{#await import("./RadioView.svelte") then { default: RadioView }}<RadioView />{/await}
    {/if}
    {#if seenMusic}
      <div class="keep-pane" hidden={Boolean(player.engineError) || view !== "music"}>
        <MusicView {onopenfolder} />
      </div>
    {/if}
  </main>
</div>

{#if menu}
  {#key menu}<ContextMenu at={menu.at} label={menu.name} items={menu.items} onclose={() => (menu = null)} />{/key}
{/if}

<style>
  .keep-pane {
    display: contents;
  }
  .keep-pane[hidden] {
    display: none;
  }
  .home {
    position: absolute;
    inset: 0;
    display: grid;
    grid-template-columns: 220px 1fr;
    /* No taller than the window, whatever is in it. */
    grid-template-rows: minmax(0, 1fr);
    background: var(--bg);
  }
  aside {
    display: flex;
    flex-direction: column;
    justify-content: space-between;
    padding: 52px 12px 16px;
    background: var(--sidebar);
    border-right: 1px solid var(--border);
  }
  /* Scrolls in a small window, with Settings staying in view. The padding is
     room for the focus outline, and for the scrollbar. */
  nav {
    min-height: 0;
    margin: -4px -12px 0;
    padding: 4px 12px;
    overflow-y: auto;
  }
  /* Below the title strip, with no traffic lights to clear. */
  :global([data-platform="windows"]) .home {
    top: 36px;
  }
  :global([data-platform="windows"]) aside {
    padding-top: 16px;
  }
  .appearance {
    container: sidebar-foot / inline-size;
    flex: none;
    margin-top: 6px;
    display: flex;
    align-items: center;
    gap: 4px;
  }
  .appearance .nv {
    flex: 1;
    min-width: 0;
  }
  /* Streams and conversions under way. */
  .doing {
    flex: none;
    margin-top: auto;
    display: grid;
    gap: 2px;
    padding-top: 6px;
  }
  .doing :global(.pill) {
    display: flex;
    justify-content: flex-start;
    align-items: center;
    gap: 10px;
    padding: 6px 10px;
    border-radius: 8px;
    font-size: 12.5px;
    color: var(--muted);
    white-space: nowrap;
    overflow: hidden;
  }
  .doing :global(.pill:hover) {
    background: var(--hover);
    color: var(--text);
  }
  h6 {
    margin: 18px 10px 6px;
    font-size: 11px;
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: 0.04em;
    color: var(--faint);
  }
  .nv {
    display: flex;
    justify-content: flex-start;
    align-items: center;
    gap: 10px;
    box-sizing: border-box;
    width: 100%;
    padding: 7px 10px;
    border-radius: 8px;
    font-size: 13.5px;
    color: var(--text);
    text-align: left;
  }
  button.nv:hover {
    background: var(--hover);
  }
  .nv :global(svg) {
    flex: none;
    color: var(--muted);
  }
  .nv.on {
    background: var(--acc-soft);
  }
  .nv.on :global(svg) {
    color: var(--acc);
  }
  .nv em {
    margin-left: auto;
    font-style: normal;
    font-size: 12px;
    color: var(--muted);
  }
  main {
    position: relative;
    display: flex;
    flex-direction: column;
    min-width: 0;
    min-height: 0;
  }
  .top {
    display: flex;
    align-items: center;
    gap: 8px;
    height: 64px;
    padding: 0 24px 0 28px;
  }
  .top h1 {
    margin: 0;
    font-size: 22px;
    font-weight: 700;
  }
  .sp {
    flex: 1;
    align-self: stretch;
  }
  .btn.small {
    height: 28px;
    padding: 0 10px;
    font-size: 12px;
  }
  .drop {
    flex: 1;
    margin: 0 24px 24px;
    border: 1.5px dashed rgb(255 255 255 / 0.14);
    border-radius: 18px;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 8px;
    color: var(--faint);
    text-align: center;
  }
  .drop h2 {
    margin: 8px 0 0;
    font-size: 20px;
    color: var(--text);
  }
  .drop p {
    margin: 0;
    color: var(--muted);
    max-width: 440px;
  }
  .drop .row {
    display: flex;
    flex-wrap: wrap;
    justify-content: center;
    gap: 10px;
    margin-top: 14px;
    padding: 0 12px;
  }
  .drop .btn {
    white-space: nowrap;
  }
  /* All four on one line at the smallest size too. */
  @media (max-width: 800px) {
    .drop .row {
      gap: 6px;
    }
    .drop .btn {
      gap: 6px;
      padding: 0 10px;
      font-size: 12.5px;
    }
  }
  .hint {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    margin-top: 22px;
    font-size: 12px;
    color: var(--faint);
  }
  .scroll {
    flex: 1;
    overflow-y: auto;
    padding: 4px 28px 24px;
  }
  .scroll h2 {
    margin: 6px 0 14px;
    font-size: 18px;
    font-weight: 700;
  }
  .scroll .grid {
    margin-bottom: 30px;
  }
  .root {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 16px;
    margin: 4px 0 12px;
  }
  /* The videos above end with their own space. */
  .scroll :global(.vgroups + .root) {
    margin-top: 0;
  }
  .root > div {
    min-width: 0;
  }
  .root .btn {
    flex: none;
  }
  .root h2 {
    margin: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .root p {
    display: flex;
    margin: 2px 0 0;
    font-size: 12px;
    color: var(--faint);
    white-space: pre;
  }
  .root p span {
    flex: 0 1 auto;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .root p .last {
    flex: none;
    max-width: 100%;
  }
  .tools {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 0 28px 12px;
  }
  .search {
    position: relative;
    display: flex;
    align-items: center;
    flex: 0 1 300px;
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
  .count,
  .by {
    font-size: 12.5px;
    color: var(--muted);
    white-space: nowrap;
  }
  .by {
    margin-left: auto;
  }
  .nothing {
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 6px;
    min-height: 100%;
    box-sizing: border-box;
    padding-bottom: 40px;
    color: var(--faint);
    text-align: center;
  }
  .nothing h2 {
    max-width: 100%;
    margin: 8px 0 0;
    overflow-wrap: anywhere;
    color: var(--text);
  }
  .nothing p {
    margin: 0 0 12px;
    font-size: 13px;
    color: var(--muted);
  }
  h3 {
    margin: 0 0 12px;
    font-size: 14px;
    font-weight: 600;
    color: var(--muted);
  }
  h3 .detail {
    font-weight: 400;
    color: var(--faint);
  }
  h4 {
    margin: 2px 0 10px;
    font-size: 12.5px;
    font-weight: 600;
    color: var(--faint);
  }
  .ghead {
    display: flex;
    align-items: flex-end;
    gap: 14px;
    margin-bottom: 14px;
  }
  .ghead h3 {
    margin: 0;
    font-size: 16px;
    color: var(--text);
  }
  .ghead p {
    margin: 3px 0 0;
    font-size: 12.5px;
    color: var(--muted);
  }
  .poster {
    width: 72px;
    aspect-ratio: 2 / 3;
    object-fit: cover;
    border-radius: 7px;
    background: #1f1f23;
    box-shadow: 0 4px 14px rgb(0 0 0 / 0.4);
  }
  .empty {
    color: var(--muted);
    /* The same gap below as a folder's grid of videos. */
    margin-bottom: 30px;
  }
  .grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(200px, 1fr));
    gap: 20px 16px;
  }
  .tile {
    position: relative;
    min-width: 0;
  }
  .th {
    position: relative;
    isolation: isolate;
    display: grid;
    place-items: center;
    width: 100%;
    aspect-ratio: 16 / 9;
    border-radius: 10px;
    background: #1f1f23;
    color: var(--faint);
    overflow: hidden;
    /* Tabbing to a tile scrolls it in with room for its focus ring. */
    scroll-margin-block: 12px;
  }
  .th-img {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
    object-fit: cover;
    pointer-events: none;
  }
  .hover {
    position: absolute;
    inset: 0;
    display: grid;
    place-items: center;
    color: #fff;
    background: rgb(0 0 0 / 0.35);
    opacity: 0;
    transition: opacity 0.15s;
  }
  .th:hover .hover,
  .picked .hover {
    opacity: 1;
  }
  .dur {
    position: absolute;
    right: 7px;
    bottom: 9px;
    padding: 1px 6px;
    border-radius: 5px;
    background: rgb(0 0 0 / 0.75);
    color: #fff;
    font-size: 11px;
    font-weight: 600;
  }
  .pg {
    position: absolute;
    left: 0;
    right: 0;
    bottom: 0;
    height: 3px;
    background: rgb(255 255 255 / 0.25);
  }
  .pg b {
    display: block;
    height: 100%;
    background: var(--acc);
  }
  .forget {
    position: absolute;
    top: 6px;
    right: 6px;
    width: 24px;
    height: 24px;
    border-radius: 50%;
    background: rgb(0 0 0 / 0.65);
    color: #fff;
    opacity: 0;
  }
  .tile:hover .forget,
  .forget:focus-visible {
    opacity: 1;
  }
  /* One line each at a fixed height, so every tile and grid row is the same
     height whether or not it has a subtitle (the video grid relies on it). */
  .n {
    margin-top: 9px;
    font-size: 13.5px;
    line-height: 18px;
    font-weight: 600;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .m {
    margin-top: 2px;
    font-size: 12px;
    line-height: 16px;
    height: 16px;
    color: var(--muted);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .foot {
    margin: 0;
    font-size: 12px;
    color: var(--faint);
  }
</style>
