<script lang="ts">
  import { Search, X } from "@lucide/svelte";
  import { ACTIONS, FIXED_SHORTCUTS, eventBinding, formatBinding } from "./actions";
  import { focusFirst, focusTrap } from "./focusTrap";
  import { settings } from "./settings.svelte";
  import { ui } from "./ui.svelte";
  import { gestureList } from "./videoInput";

  // The shortcut list, in the groups Settings has them in. App.svelte draws
  // what's behind it, and closes it on Escape when the focus isn't in here.
  let { bindings }: { bindings: Record<string, string> } = $props();

  let query = $state("");
  let list: HTMLElement;

  const GROUPS = $derived<[string, [string, string][]][]>([
    ...(["Playback", "Audio", "Video", "Subtitles", "App"] as const).map((group): [string, [string, string][]] => [
      group,
      ACTIONS.filter((a) => a.group === group && bindings[a.id]).map((a) => [formatBinding(bindings[a.id]), a.label]),
    ]),
    ["Fixed", FIXED_SHORTCUTS.map(([k, label]) => [formatBinding(k), label])],
    ["Mouse gestures", settings.value?.gestures ? gestureList() : []],
  ]);
  const shown = $derived.by(() => {
    const words = query.toLowerCase().split(/\s+/).filter(Boolean);
    return GROUPS.map(([group, rows]): [string, [string, string][]] => [
      group,
      rows.filter((row) => words.every((w) => `${group} ${row.join(" ")}`.toLowerCase().includes(w))),
    ]).filter(([, rows]) => rows.length);
  });

  const close = () => (ui.helpOpen = false);

  const PAGE = 0.85;
  function onKeyDown(e: KeyboardEvent) {
    const binding = eventBinding(e);
    // The key that opened it closes it too, unless it's being typed.
    if (e.key === "Escape" || (binding && binding === bindings.help && ((binding === "?" && !query) || binding.includes("Cmd")))) close();
    // From the search box too, the list is what these scroll.
    else if (e.key === "ArrowDown" || e.key === "ArrowUp") list.scrollBy({ top: e.key === "ArrowDown" ? 48 : -48 });
    else if (e.key === "PageDown" || e.key === "PageUp") list.scrollBy({ top: list.clientHeight * (e.key === "PageDown" ? PAGE : -PAGE) });
    else return;
    e.preventDefault();
    // Not for the player or a dialog underneath.
    e.stopPropagation();
  }
</script>

<!-- svelte-ignore a11y_no_noninteractive_element_interactions (the keys are for the list inside) -->
<div class="help" role="dialog" aria-modal="true" aria-label="Keyboard shortcuts" tabindex="-1" onkeydown={onKeyDown} {@attach focusFirst} {@attach focusTrap}>
  <header>
    <h2>Keyboard shortcuts</h2>
    <label class="search">
      <Search size={14} />
      <input type="search" bind:value={query} placeholder="Search" aria-label="Search shortcuts" spellcheck="false" autocomplete="off" />
    </label>
    <button class="icon" data-tip="Close" aria-label="Close" data-not-first onclick={close}><X size={18} /></button>
  </header>
  <!-- svelte-ignore a11y_no_noninteractive_tabindex (it scrolls with the keyboard) -->
  <div class="list" role="region" aria-label="Shortcuts" tabindex="0" bind:this={list}>
    <div class="columns">
      {#each shown as [group, rows] (group)}
        <section>
          <h3>{group}</h3>
          <dl>
            {#each rows as [keys, label] (label + keys)}<div><dt>{label}</dt><dd>{keys}</dd></div>{/each}
          </dl>
        </section>
      {:else}
        <p role="status">No shortcuts match “{query.trim()}”.</p>
      {/each}
    </div>
  </div>
</div>

<style>
  .help {
    display: flex;
    flex-direction: column;
    box-sizing: border-box;
    width: min(800px, calc(100vw - 48px));
    height: min(720px, 100%);
    border-radius: 16px;
    background: var(--panel);
    border: 1px solid var(--border);
    box-shadow: 0 24px 64px rgb(0 0 0 / 0.65);
    outline: none;
  }
  header {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 14px 12px 12px 24px;
    border-bottom: 1px solid var(--border);
  }
  h2 {
    flex: 1;
    margin: 0;
    font-size: 16px;
  }
  .search {
    display: flex;
    align-items: center;
    gap: 7px;
    width: 220px;
    height: 32px;
    padding: 0 10px;
    box-sizing: border-box;
    border-radius: 8px;
    border: 1px solid var(--border);
    background: rgb(0 0 0 / 0.3);
    color: var(--muted);
  }
  .search:focus-within {
    border-color: var(--acc);
  }
  .search input {
    flex: 1;
    min-width: 0;
    padding: 0;
    -webkit-appearance: none;
    appearance: none;
    border: 0;
    background: none;
    color: var(--text);
    font: inherit;
    font-size: 13px;
    outline: none;
  }
  .icon {
    width: 30px;
    height: 30px;
    border-radius: 8px;
  }
  .icon:hover {
    background: var(--hover-strong);
  }
  .list {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    padding: 4px 24px 20px;
  }
  /* Two when there's room for them. Inside what scrolls: columns of a set
     height would go on to the side instead. */
  .columns {
    columns: 300px 2;
    column-gap: 40px;
  }
  .list:focus-visible {
    outline-offset: -2px;
  }
  section {
    break-inside: avoid;
  }
  h3 {
    margin: 0;
    padding: 16px 0 6px;
    font-size: 12px;
    font-weight: 600;
    color: var(--muted);
  }
  dl {
    margin: 0;
    font-size: 13px;
  }
  dl div {
    display: flex;
    align-items: baseline;
    justify-content: space-between;
    gap: 16px;
    padding: 6px 0;
  }
  dl div + div {
    border-top: 1px solid var(--border);
  }
  dd {
    flex: none;
    margin: 0;
    font-weight: 600;
    font-variant-numeric: tabular-nums;
  }
  p {
    margin: 16px 0;
    font-size: 13px;
    color: var(--muted);
  }
</style>
