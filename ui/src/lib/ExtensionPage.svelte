<script lang="ts">
  import { onMount, tick, untrack } from "svelte";
  import { prefersReducedMotion } from "svelte/motion";
  import { ChevronLeft, Search, X } from "@lucide/svelte";
  import ExtensionBlock from "./ExtensionBlock.svelte";
  import ExtensionButton from "./ExtensionButton.svelte";
  import Page from "./Page.svelte";
  import { shown, type ShownPage } from "./shown.svelte";
  import { covered, ui } from "./ui.svelte";
  import WebPicture from "./WebPicture.svelte";

  // A page an extension has in the sidebar. It shows the last of its views.
  let { page }: { page: ShownPage } = $props();

  const extension = $derived(page.extension);
  const on = $derived(page.views.at(-1));
  const view = $derived(on?.view);
  const place = $derived(`${page.extension}:${page.page}:${on?.id}`);
  let scroller = $state<HTMLElement>();
  let typed = $state("");

  onMount(() => void shown.opened(page));

  // Each view comes back scrolled where it was left.
  $effect(() => {
    const at = shown.scrolls.get(place) ?? 0;
    void tick().then(() => scroller?.scrollTo(0, at));
  });
  const asked = $derived(view?.search?.text ?? "");
  $effect(() => {
    void place;
    typed = asked;
  });

  // Picked in the sidebar again: back to its first view.
  let picked = ui.extensionPicked;
  $effect(() => {
    if (ui.extensionPicked === picked) return;
    picked = ui.extensionPicked;
    untrack(() => {
      if (page.views.length > 1) void shown.home(page);
      else scroller?.scrollTo({ top: 0, behavior: prefersReducedMotion.current ? "auto" : "smooth" });
    });
  });

  function onKey(e: KeyboardEvent) {
    if (e.key !== "Escape" || covered(e) || ui.dialog || ui.fullscreen || ui.menu || ui.side === "messages" || page.views.length < 2) return;
    if ((e.target as HTMLElement | null)?.closest("input, [role=listbox], [role=combobox]")) return;
    e.preventDefault();
    e.stopPropagation();
    void shown.back(page);
  }

  const search = (text: string) => void shown.call(extension, view?.search?.submit ?? null, text);
  function submit(e: SubmitEvent) {
    e.preventDefault();
    const text = typed.trim();
    if (text !== asked) search(text);
  }
  function clear() {
    typed = "";
    if (asked) search("");
  }
  const empty = $derived(page.views.length < 2 && view?.blocks.length === 1 && view.blocks[0].kind === "empty");
</script>

<!-- Before App's own handler, which takes every Escape. -->
<svelte:window onkeydowncapture={onKey} />

<Page title={page.title}>
  {#snippet actions()}
    {#if view?.search}
      <form class="search" role="search" onsubmit={submit}>
        <Search size={15} />
        <input type="text" bind:value={typed} placeholder={view.search.placeholder} spellcheck="false" autocomplete="off" aria-label={view.search.placeholder || "Search"}
          onkeydown={(e) => e.key === "Escape" && typed && (clear(), e.preventDefault())} />
        {#if typed}<button type="button" class="clear" aria-label="Clear search" onclick={clear}><X size={13} /></button>{/if}
      </form>
    {/if}
    {#each view?.buttons ?? [] as button, i (i)}<ExtensionButton {extension} {button} />{/each}
  {/snippet}

  {#if view && empty}<ExtensionBlock {extension} block={view.blocks[0]} />
  {:else}
    <div class="scroll" bind:this={scroller} onscroll={() => shown.scrolls.set(place, scroller?.scrollTop ?? 0)}>
      {#key on?.id}
        {#if view?.backdrop}<div class="backdrop" aria-hidden="true"><WebPicture url={view.backdrop} now /></div>{/if}
        {#if page.views.length > 1}<div class="crumbs"><button onclick={() => shown.back(page)}><ChevronLeft size={15} />{view?.back || "Back"}</button></div>{/if}
        {#each view?.blocks ?? [] as block (block.id)}<ExtensionBlock {extension} {block} />{/each}
      {/key}
    </div>
  {/if}
</Page>

<style>
  .search {
    position: relative;
    display: flex;
    align-items: center;
    /* Gives way before the buttons and the title do in a small window: a
       title a hair too narrow already ends in "…". */
    flex: 0 99999 280px;
    min-width: 120px;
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
  .backdrop {
    --at: center 20%;
    position: absolute;
    inset: 0 0 auto;
    z-index: -1;
    height: 460px;
    opacity: 0.32;
    pointer-events: none;
    -webkit-mask-image: linear-gradient(to bottom, #000 25%, transparent);
    mask-image: linear-gradient(to bottom, #000 25%, transparent);
  }
  /* In line with the groups and fields around them, which have no rows' inset. */
  .scroll :global(.note.note),
  .scroll :global(.label.label) {
    margin-inline: 0;
  }
  .scroll :global(.after.after) {
    margin-inline: 0;
  }
  .crumbs {
    position: relative;
  }
</style>
