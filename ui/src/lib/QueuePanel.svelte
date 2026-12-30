<script lang="ts">
  import { onMount } from "svelte";
  import { ArrowUpDown, Plus, Repeat, Repeat1, Save, Search, Shuffle, Trash2, X } from "@lucide/svelte";
  import { savePlaylist, withKey } from "./actions";
  import { comesFrom } from "./comesFrom.svelte";
  import { player, cleanTitle, type Playlist, type Repeat as RepeatMode, type SortKey } from "./player.svelte";
  import { ui } from "./ui.svelte";

  type PlaylistItem = Playlist["items"][number];

  let { onadd }: { onadd: () => void } = $props();

  let dragFrom = $state<number | null>(null);
  let dropAt = $state<number | null>(null);

  const NEXT: Record<RepeatMode, RepeatMode> = { off: "all", all: "one", one: "off" };
  const LABEL: Record<RepeatMode, string> = { off: "Repeat off", all: "Repeat all", one: "Repeat one" };

  const SORTS: [SortKey, string][] = [["title", "Title"], ["path", "File path"], ["reverse", "Reverse order"]];

  const VIRTUAL_THRESHOLD = 40;
  const ROW_HEIGHT = 38; // px, set on the rows too, so every font gives the same
  const PADDING = 8; // px above and below the rows
  const OVERSCAN = 8;

  let query = $state("");
  let sortOpen = $state(false);
  let sortEl = $state<HTMLDivElement>();
  let scrollTop = $state(0);
  let viewportHeight = $state(600);

  // Precompute lowercase search text once per playlist items array so typing doesn't re-lowercase N items.
  let indexedFor: PlaylistItem[] | null = null;
  let indexedHaystacks: string[] = [];
  function getHaystacks(items: PlaylistItem[]): string[] {
    if (indexedFor === items) return indexedHaystacks;
    const out = new Array<string>(items.length);
    for (let i = 0; i < items.length; i++) {
      out[i] = `${items[i].title}\u0000${items[i].uri}`.toLowerCase();
    }
    indexedFor = items;
    indexedHaystacks = out;
    return out;
  }

  // Items matching the search, with their real queue positions.
  const visible = $derived.by(() => {
    const items = player.playlist.items;
    const q = query.trim().toLowerCase();
    if (!q) return null; // Fast path: use `items` directly without allocating wrapper objects for every track.
    const haystacks = getHaystacks(items);
    const out: { item: PlaylistItem; i: number }[] = [];
    for (let i = 0; i < items.length; i++) {
      if (haystacks[i].includes(q)) out.push({ item: items[i], i });
    }
    return out;
  });

  const totalCount = $derived(visible ? visible.length : player.playlist.items.length);
  const virtual = $derived(totalCount > VIRTUAL_THRESHOLD);
  // A shorter list (a search) scrolls up only once it's laid out, after this.
  const top = $derived(Math.min(scrollTop, Math.max(0, totalCount * ROW_HEIGHT + 2 * PADDING - viewportHeight)));
  const startRow = $derived(virtual ? Math.min(totalCount, Math.max(0, Math.floor(top / ROW_HEIGHT) - OVERSCAN)) : 0);
  const endRow = $derived(
    virtual ? Math.min(totalCount, Math.max(startRow, Math.ceil((top + viewportHeight) / ROW_HEIGHT) + OVERSCAN)) : totalCount,
  );
  const padTop = $derived(virtual ? startRow * ROW_HEIGHT : 0);
  const padBottom = $derived(virtual ? Math.max(0, (totalCount - endRow) * ROW_HEIGHT) : 0);
  const windowItems = $derived.by(() => {
    if (visible) return virtual ? visible.slice(startRow, endRow) : visible;
    const items = player.playlist.items;
    const end = Math.min(items.length, endRow);
    const out: { item: PlaylistItem; i: number }[] = [];
    for (let i = startRow; i < end; i++) out.push({ item: items[i], i });
    return out;
  });

  let scrollEl: HTMLDivElement;
  let listEl: HTMLOListElement;
  // Opens at what's playing. After that the scrolling is the user's.
  onMount(() => {
    viewportHeight = scrollEl.clientHeight || 600;
    const cur = player.playlist.current;
    if (virtual && cur !== null && !query) {
      const target = Math.max(0, PADDING + cur * ROW_HEIGHT - (viewportHeight - ROW_HEIGHT) / 2);
      scrollEl.scrollTop = target;
      scrollTop = target;
    } else {
      const row = listEl.querySelector("li.current")?.getBoundingClientRect();
      if (row) scrollEl.scrollTop += row.top - scrollEl.getBoundingClientRect().top - (scrollEl.clientHeight - row.height) / 2;
    }
    let raf = 0;
    const sync = () => {
      raf = 0;
      scrollTop = scrollEl.scrollTop;
      if (scrollEl.clientHeight > 0) viewportHeight = scrollEl.clientHeight;
    };
    const onScroll = () => {
      if (!raf) raf = requestAnimationFrame(sync);
    };
    const ro = new ResizeObserver(onScroll);
    ro.observe(scrollEl);
    scrollEl.addEventListener("scroll", onScroll, { passive: true });
    return () => {
      if (raf) cancelAnimationFrame(raf);
      ro.disconnect();
      scrollEl.removeEventListener("scroll", onScroll);
    };
  });

  function sort(by: SortKey) {
    player.sort(by);
    sortOpen = false;
  }

  // Reordering follows the pointer rather than using HTML drag and drop,
  // which Windows turns off so files can be dropped in from Explorer.
  let press: { index: number; y: number } | null = null;

  function onPress(e: PointerEvent, index: number) {
    if (query || e.button !== 0 || (e.target as Element).closest(".rm")) return;
    press = { index, y: e.clientY };
  }

  function onPointerMove(e: PointerEvent) {
    if (!press) return;
    // A small movement is still a click.
    if (dragFrom === null && Math.abs(e.clientY - press.y) < 5) return;
    dragFrom = press.index;
    const li = document.elementFromPoint(e.clientX, e.clientY)?.closest<HTMLElement>("li[data-index]");
    if (li) dropAt = Number(li.dataset.index);
  }

  function onRelease() {
    if (dragFrom !== null && dropAt !== null && dragFrom !== dropAt) player.move(dragFrom, dropAt);
    press = null;
    dragFrom = dropAt = null;
  }
</script>

<svelte:window onpointerdown={(e) => sortOpen && !sortEl?.contains(e.target as Node) && (sortOpen = false)}
  onpointermove={onPointerMove} onpointerup={onRelease} onpointercancel={onRelease} />

<aside class="queue" aria-label="Up next">
  <header>
    <h2>Up next <span>{player.playlist.items.length}</span></h2>
    <button class="icon" data-tip={withKey("Close", "queue")} aria-label="Close" onclick={() => (ui.side = null)}><X size={18} /></button>
  </header>
  <div class="tools">
    <button class="tool" onclick={onadd}><Plus size={15} /> Add</button>
    <span class="sp"></span>
    <div class="sort" bind:this={sortEl}>
      <button class="icon sm" class:on={sortOpen} data-tip="Sort" aria-label="Sort" aria-expanded={sortOpen} disabled={player.playlist.items.length < 2}
        onclick={() => (sortOpen = !sortOpen)}><ArrowUpDown size={16} /></button>
      {#if sortOpen}
        <div class="drop" role="menu">
          {#each SORTS as [key, label]}<button role="menuitem" onclick={() => sort(key)}>{key === "reverse" ? label : `Sort by ${label.toLowerCase()}`}</button>{/each}
        </div>
      {/if}
    </div>
    <button class="icon sm" data-tip={withKey("Save playlist", "savePlaylist")} aria-label="Save playlist" disabled={!player.playlist.items.length}
      onclick={savePlaylist}><Save size={16} /></button>
    <button class="icon sm" class:on={player.playlist.shuffle} data-tip={player.playlist.shuffle ? "Shuffle on" : "Shuffle off"}
      aria-label="Shuffle" aria-pressed={player.playlist.shuffle} onclick={() => player.setShuffle(!player.playlist.shuffle)}><Shuffle size={16} /></button>
    <button class="icon sm" class:on={player.playlist.repeat !== "off"} data-tip={LABEL[player.playlist.repeat]} aria-label={LABEL[player.playlist.repeat]}
      aria-pressed={player.playlist.repeat !== "off"}
      onclick={() => player.setRepeat(NEXT[player.playlist.repeat])}>
      {#if player.playlist.repeat === "one"}<Repeat1 size={16} />{:else}<Repeat size={16} />{/if}
    </button>
    <button class="icon sm" data-tip="Clear" aria-label="Clear queue" disabled={player.playlist.items.length <= (player.playlist.current === null ? 0 : 1)}
      onclick={(e) => player.clear(e.detail === 0)}><Trash2 size={16} /></button>
  </div>
  {#if player.playlist.items.length > 1}
    <div class="search">
      <Search size={14} />
      <input type="text" bind:value={query} placeholder="Search" spellcheck="false" aria-label="Search the queue"
        onkeydown={(e) => e.key === "Escape" && (query ? (query = "", e.stopPropagation()) : e.currentTarget.blur())} />
      {#if query}<button class="clear" aria-label="Clear search" onclick={() => (query = "")}><X size={13} /></button>{/if}
    </div>
  {/if}
  <div class="scroller" bind:this={scrollEl}>
    <ol
      class:dragging={dragFrom !== null}
      hidden={!totalCount}
      bind:this={listEl}
      style="--digits: {String(player.playlist.items.length).length}; --row: {ROW_HEIGHT}px"
      style:padding-top="{padTop + PADDING}px"
      style:padding-bottom="{padBottom + PADDING}px"
    >
      {#each windowItems as { item, i } (i)}
        <li data-index={i} class:current={i === player.playlist.current} class:target={dropAt === i && dragFrom !== i}
          onpointerdown={(e) => onPress(e, i)}>
          <button class="entry" data-tip={comesFrom(item.uri)} ondblclick={() => player.playIndex(i)} onkeydown={(e) => e.key === "Enter" && player.playIndex(i)}>
            <span class="n tnum">{i === player.playlist.current ? "▶" : i + 1}</span>
            <span class="t">{cleanTitle(item.title)}</span>
          </button>
          <button class="rm" aria-label="Remove {item.title}" data-tip="Remove" onclick={() => player.remove(i)}><X size={14} /></button>
        </li>
      {/each}
    </ol>
    {#if !totalCount}<p class="empty">{query ? "Nothing matches your search." : "Drop files or playlists here, or click Add."}</p>{/if}
  </div>
</aside>

<style>
  .queue {
    position: absolute;
    top: calc(var(--top) + 8px);
    right: 12px;
    bottom: calc(var(--bar) + 4px);
    width: min(340px, var(--side));
    display: flex;
    flex-direction: column;
    background: var(--panel);
    border: 1px solid var(--border);
    border-radius: 14px;
    box-shadow: 0 12px 40px rgb(0 0 0 / 0.45);
    overflow: hidden;
    z-index: 20;
  }
  header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 10px 12px 4px 18px;
  }
  h2 {
    margin: 0;
    font-size: 17px;
    font-weight: 700;
  }
  h2 span {
    margin-left: 4px;
    font-weight: 400;
    color: var(--muted);
  }
  .tools {
    display: flex;
    align-items: center;
    gap: 2px;
    padding: 4px 12px 10px 14px;
    border-bottom: 1px solid var(--border);
  }
  .sp {
    flex: 1;
  }
  .tool {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    padding: 6px 10px;
    border-radius: 8px;
    background: var(--hover);
    font-size: 12.5px;
    font-weight: 600;
  }
  .icon {
    width: 32px;
    height: 32px;
    border-radius: 8px;
    color: var(--text);
  }
  .icon:hover:not(:disabled),
  .tool:hover {
    background: var(--hover-strong);
  }
  .icon.on {
    color: var(--acc);
  }
  /* The accent can be the text's own colour, so "on" has more than that. */
  .icon[aria-pressed="true"] {
    position: relative;
    background: color-mix(in srgb, currentColor 18%, transparent);
  }
  .icon[aria-pressed="true"]::after {
    content: "";
    position: absolute;
    left: 9px;
    right: 9px;
    bottom: 3px;
    height: 2px;
    border-radius: 1px;
    background: currentColor;
  }
  .sort {
    position: relative;
  }
  .drop {
    position: absolute;
    top: 36px;
    right: 0;
    z-index: 2;
    width: 170px;
    padding: 5px;
    border-radius: 10px;
    background: var(--panel);
    border: 1px solid var(--border);
    box-shadow: 0 12px 32px rgb(0 0 0 / 0.5);
  }
  .drop button {
    display: block;
    width: 100%;
    padding: 7px 10px;
    border-radius: 6px;
    text-align: left;
    font-size: 13px;
  }
  .drop button:hover {
    background: var(--hover);
  }
  .search {
    display: flex;
    align-items: center;
    gap: 8px;
    margin: 10px 12px 0;
    padding: 0 10px;
    height: 32px;
    border-radius: 8px;
    background: rgb(0 0 0 / 0.25);
    border: 1px solid var(--border);
    color: var(--muted);
  }
  .search:focus-within {
    border-color: var(--acc);
  }
  .search input {
    flex: 1;
    min-width: 0;
    border: 0;
    background: none;
    color: var(--text);
    font: inherit;
    font-size: 13px;
    outline: none;
  }
  .clear {
    width: 20px;
    height: 20px;
    border-radius: 50%;
  }
  .clear:hover {
    background: var(--hover-strong);
  }
  .scroller {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
  }
  ol {
    margin: 0;
    padding: 8px;
    list-style: none;
  }
  li {
    box-sizing: border-box;
    height: var(--row);
    display: flex;
    align-items: center;
    border-radius: 9px;
    border-top: 2px solid transparent;
    user-select: none;
  }
  ol.dragging,
  ol.dragging :global(*) {
    cursor: grabbing;
  }
  li:hover {
    background: var(--hover);
  }
  li.current {
    background: var(--acc-soft);
  }
  li.target {
    border-top-color: var(--acc);
  }
  .entry {
    display: flex;
    align-items: center;
    gap: 12px;
    flex: 1;
    min-width: 0;
    padding: 10px;
    text-align: left;
  }
  .n {
    flex: none;
    width: max(20px, var(--digits) * 1ch);
    text-align: right;
    font-size: 11.5px;
    color: var(--muted);
  }
  li.current .n {
    color: var(--acc);
  }
  .t {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: 13.5px;
  }
  li.current .t {
    font-weight: 600;
  }
  .rm {
    padding: 6px;
    margin-right: 4px;
    border-radius: 6px;
    color: var(--muted);
    opacity: 0;
  }
  li:hover .rm,
  .rm:focus-visible {
    opacity: 1;
  }
  .empty {
    padding: 36px 24px;
    text-align: center;
    color: var(--muted);
    font-size: 13px;
  }
</style>
