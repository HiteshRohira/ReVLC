<script lang="ts">
  import { onMount, tick } from "svelte";
  import { SvelteSet } from "svelte/reactivity";
  import { invoke } from "@tauri-apps/api/core";
  import { open as openDialog, save as saveDialog } from "@tauri-apps/plugin-dialog";
  import { ChevronRight, Lock, RotateCcw, Search } from "@lucide/svelte";
  import { describe, entries, entryName, haystack, hex, path, rows, withEntry, type Option, type Place, type Value, type Values } from "./advanced";
  import { effectiveBindings, formatBinding } from "./actions";
  import { settings } from "./settings.svelte";
  import Select from "./Select.svelte";
  import VirtualList from "./VirtualList.svelte";

  // Every option of libVLC and its plugins, as VLC's Preferences show them
  // with "Show settings: All". Loaded when its tab is first opened.
  let { ontab }: { ontab: (tab: Exclude<Place, "effects" | "player">) => void } = $props();

  let options = $state.raw<{ option: Option; text: string }[] | null>(null);
  let now = $state.raw<Values>({ values: {}, suspended: false, restart: false, reopen: false });
  let unavailable = $state<string | null>(null);
  let error = $state<string | null>(null);
  let query = $state("");
  let onlyChanged = $state(false);
  let asking = $state(false);
  let selected = $state.raw<Option | null>(null);
  let scroller = $state<HTMLElement>();
  // Headings the user opened while browsing, and closed while searching:
  // browsing starts with them closed, a search shows everything it found.
  const opened = new SvelteSet<string>();
  const closed = new SvelteSet<string>();

  const words = $derived(query.toLowerCase().split(/\s+/).map((w) => w.replace(/^--/, "")).filter(Boolean));
  const filtering = $derived(words.length > 0 || onlyChanged);
  const changed = $derived(Object.keys(now.values).length);
  const shown = $derived(
    (options ?? []).filter(({ option, text }) => (!onlyChanged || option.name in now.values) && words.every((w) => text.includes(w))).map(({ option }) => option),
  );
  /** Tab goes straight to an option's control; one without is reached itself. */
  const bare = (o: Option) => o.rule.is === "fixed" || (o.rule.is === "elsewhere" && (o.rule.why === "effects" || o.rule.why === "player"));
  $effect(() => {
    if (!changed) asking = false;
  });
  const list = $derived(rows(shown, now.values, (id) => (filtering ? !closed.has(id) : opened.has(id))));

  $effect(() => {
    query;
    onlyChanged;
    closed.clear();
    scroller?.scrollTo(0, 0);
  });

  onMount(async () => {
    try {
      const page = await invoke<{ options: Option[] } & Values>("advanced_options");
      now = page;
      options = page.options.map((option) => ({ option, text: haystack(option) }));
    } catch (e) {
      unavailable = String(e);
    }
  });

  const valueOf = (o: Option): Value => now.values[o.name] ?? o.default;
  const title = (o: Option) => o.label || o.name;

  async function change(run: () => Promise<Values>) {
    try {
      now = await run();
      error = null;
    } catch (e) {
      error = String(e);
    }
  }
  const set = (o: Option, value: Value | null) => change(() => invoke<Values>("advanced_set", { name: o.name, value }));

  /** Saves what was typed, then shows what was kept: numbers stay in range. */
  async function typed(o: Option, input: HTMLInputElement) {
    if (o.kind === "int" || o.kind === "float") {
      const n = input.value.trim() === "" ? NaN : Number(input.value);
      if (Number.isFinite(n)) await set(o, o.kind === "int" ? Math.round(n) : n);
    } else await set(o, input.value);
    await tick();
    input.value = String(valueOf(o));
  }

  async function choose(o: Option) {
    const picked =
      o.kind === "saveFile" ? await saveDialog({ title: title(o) }) : await openDialog({ directory: o.kind === "folder", title: title(o) });
    if (typeof picked === "string") set(o, picked);
  }

  function toggleGroup(id: string) {
    const set = filtering ? closed : opened;
    if (!set.delete(id)) set.add(id);
  }

  const PLACES: Record<Place, string> = {
    general: "Settings › General",
    video: "Settings › Video",
    audio: "Settings › Audio",
    subtitles: "Settings › Subtitles",
    input: "Settings › Input & Codecs",
    shortcuts: "Settings › Shortcuts",
    effects: "Effects and filters",
    player: "Player controls",
  };
  const effectsKey = $derived(formatBinding(effectiveBindings(settings.value?.shortcuts ?? {}).effects ?? ""));

  /** What to know about an option besides its help text. */
  function notes(o: Option): string[] {
    const out = [];
    if (o.rule.is === "fixed") out.push(`${o.rule.why}, so it can't be changed.`);
    if (o.rule.is === "elsewhere") {
      if (o.rule.why === "effects") out.push(`ReVLC has its own control for this: Effects and filters, in the player${effectsKey ? ` (${effectsKey})` : ""}.`);
      else if (o.rule.why === "player") out.push("ReVLC has its own control for this, in the player.");
      else out.push(`ReVLC has its own setting for this, in ${PLACES[o.rule.why]}.`);
    }
    if (o.commandLine) out.push("ReVLC was started with this option on its command line, which wins this time.");
    if (o.kind === "password") out.push("Saved unencrypted on this computer, as VLC does.");
    if (o.name === "video-filter" || o.name === "audio-filter") out.push("These come before the ones turned on in Effects and filters.");
    return out;
  }

  function range(o: Option): string {
    if (o.min !== null && o.max !== null) return `${o.min} to ${o.max}`;
    return o.min !== null ? `${o.min} or more` : o.max !== null ? `${o.max} or less` : "";
  }
</script>

{#snippet control(o: Option)}
  {@const value = valueOf(o)}
  {#if o.kind === "bool"}
    <button class="switch" class:on={value} role="switch" aria-checked={!!value} aria-label={title(o)} aria-describedby="adv-about" onclick={() => set(o, !value)}></button>
  {:else if o.choices.length && o.kind !== "modules"}
    <Select class="adv" value={value as string | number} options={o.choices as [string | number, string][]} label={title(o)} onchange={(v) => set(o, v)} />
  {:else if o.kind === "font" && settings.info?.fonts.length}
    <Select class="adv" value={value as string | number} options={settings.info.fonts.map((f) => [f, f])} label={title(o)} onchange={(v) => set(o, v)} />
  {:else if o.kind === "colour"}
    <input class="colour" type="color" value={hex(value as number)} aria-label={title(o)} aria-describedby="adv-about"
      onchange={(e) => set(o, parseInt(e.currentTarget.value.slice(1), 16))} />
  {:else if o.kind === "int" || o.kind === "float"}
    <input class="num" type="number" min={o.min} max={o.max} step={o.kind === "int" ? 1 : "any"} {value} aria-label={title(o)} aria-describedby="adv-about"
      onchange={(e) => typed(o, e.currentTarget)} />
  {:else}
    <input class="text" type={o.kind === "password" ? "password" : "text"} {value} spellcheck="false" autocomplete="off" aria-label={title(o)} aria-describedby="adv-about"
      onchange={(e) => typed(o, e.currentTarget)} />
    {#if o.kind === "openFile" || o.kind === "saveFile" || o.kind === "folder"}
      <button class="btn" aria-label="Choose {title(o)}" onclick={() => choose(o)}>Choose…</button>
    {/if}
  {/if}
{/snippet}

{#if unavailable}
  <p class="state" role="alert">Advanced settings aren't available: {unavailable}</p>
{:else if !options}
  <p class="state">Loading…</p>
{:else}
  <div class="top">
    <div class="bar">
      <label class="search"><Search size={15} /><input type="search" placeholder="Search all of libVLC's settings" aria-label="Search advanced settings" bind:value={query} spellcheck="false" /></label>
      <button class="chip" class:on={onlyChanged} aria-pressed={onlyChanged} onclick={() => (onlyChanged = !onlyChanged)}>Only changed{changed ? ` (${changed})` : ""}</button>
      {#if asking}
        <button class="btn pri" onclick={() => { asking = false; change(() => invoke("advanced_reset")); }}>Reset {changed === 1 ? "1 setting" : `all ${changed}`}</button>
        <button class="btn" onclick={() => (asking = false)}>Cancel</button>
      {:else}
        <button class="btn" disabled={!changed} onclick={() => (asking = true)}><RotateCcw size={14} />Reset all…</button>
      {/if}
    </div>
    {#if error}<p class="error" role="alert">{error}</p>{/if}
    {#if now.suspended}
      <div class="note" role="status">
        <span>ReVLC didn't start properly with these settings, so they're turned off. Reset the one you changed last, or turn them back on.</span>
        <button class="btn" onclick={() => change(() => invoke("advanced_resume"))}>Turn back on</button>
      </div>
    {:else if now.restart || now.reopen}
      <div class="note" role="status">
        <span>Changes apply to the next video you open.{now.restart ? " A few need ReVLC to restart." : ""}</span>
        {#if now.reopen}<button class="btn" onclick={() => change(() => invoke("advanced_reopen"))}>Reopen video</button>{/if}
        {#if now.restart}<button class="btn" onclick={() => invoke("advanced_restart")}>Restart ReVLC</button>{/if}
      </div>
    {/if}
  </div>

  <div class="scroll" bind:this={scroller}>
    {#if !list.length}
      <p class="state">{words.length ? "No settings match." : "Nothing is changed from VLC's defaults."}</p>
    {/if}
    <VirtualList items={list} keyOf={(row) => row.id} rowHeight={46} ariaLabel="Advanced settings">
      {#snippet children(row)}
        {#if row.type === "group"}
          <li class="group" style="--depth: {row.depth}">
            <button aria-expanded={row.open} onclick={() => toggleGroup(row.id)}>
              <ChevronRight size={15} /><span class="name">{row.label}</span>
              {#if row.changed}<span class="count changed">{row.changed} changed</span>{/if}
              <span class="count">{row.count}</span>
            </button>
          </li>
        {:else}
          {@const o = row.option}
          <li class="option" class:selected={selected?.name === o.name} style="--depth: {row.depth}" onfocusin={() => (selected = o)}>
            <button class="lab" tabindex={bare(o) ? 0 : -1} onclick={() => (selected = o)}>
              <span class="name">{title(o)}{#if o.name in now.values}<i class="dot" role="img" aria-label="Changed"></i>{/if}</span>
              <small>{o.name}</small>
            </button>
            <div class="ctl">
              {#if o.rule.is === "editable"}
                {#if o.name in now.values}
                  <button class="undo" aria-label="Reset {title(o)}" data-tip="Reset to {describe(o, o.default)}" onclick={() => set(o, null)}><RotateCcw size={14} /></button>
                {/if}
                {@render control(o)}
              {:else if o.rule.is === "elsewhere"}
                {@const place = o.rule.why}
                {#if place === "effects" || place === "player"}<span class="fixed">{PLACES[place]}</span>
                {:else}<button class="btn" onclick={() => ontab(place)}>{PLACES[place]}</button>{/if}
              {:else}
                <span class="fixed"><Lock size={13} />Fixed</span>
              {/if}
            </div>
          </li>
        {/if}
      {/snippet}
    </VirtualList>
  </div>

  <section class="about" id="adv-about" aria-label="About this setting">
    {#if selected}
      {@const o = selected}
      <h4>{title(o)}</h4>
      <p class="path">{path(o).join(" › ")}</p>
      {#if o.help && o.help !== o.label}<p>{o.help}</p>{/if}
      {#each notes(o) as note}<p>{note}</p>{/each}
      {#if o.kind === "modules" && o.rule.is === "editable"}
        {@const on = entries(String(valueOf(o))).map(entryName)}
        <div class="modules" role="group" aria-label={title(o)}>
          {#each o.choices as [name, label]}
            <label><input type="checkbox" checked={on.includes(String(name))}
              onchange={(e) => set(o, withEntry(String(valueOf(o)), String(name), e.currentTarget.checked))} />{label}</label>
          {/each}
        </div>
      {/if}
      <p class="facts">
        <span>Default: {describe(o, o.default)}</span>
        {#if range(o)}<span>Range: {range(o)}</span>{/if}
        <span><code>--{o.name}</code></span>
      </p>
    {:else}
      <p class="hint">These are VLC's own settings, for when you know what you need. Choose one to read about it.</p>
    {/if}
  </section>
{/if}

<style>
  .state {
    margin: 24px 28px;
    color: var(--muted);
  }
  .top {
    flex-shrink: 0;
    padding: 14px 20px 10px;
    border-bottom: 1px solid var(--border);
  }
  .bar {
    display: flex;
    gap: 8px;
  }
  .search {
    display: flex;
    flex: 1;
    align-items: center;
    gap: 8px;
    min-width: 0;
    height: 30px;
    padding: 0 10px;
    border: 1px solid var(--border);
    border-radius: 8px;
    background: rgb(255 255 255 / 0.06);
    color: var(--muted);
  }
  .search:focus-within {
    outline: 2px solid var(--acc);
  }
  .search input {
    flex: 1;
    min-width: 0;
    border: 0;
    outline: none;
    background: none;
    color: var(--text);
    font: inherit;
    font-size: 13px;
  }
  .chip,
  .top .btn {
    height: 30px;
    padding: 0 12px;
    border-radius: 8px;
    font-size: 12.5px;
    white-space: nowrap;
  }
  .chip {
    border: 1px solid var(--border);
    color: var(--muted);
  }
  .chip.on {
    border-color: transparent;
    background: var(--acc-soft);
    color: var(--acc);
  }
  .error {
    margin: 10px 2px 0;
    font-size: 12.5px;
    color: #ff7b72;
  }
  .note {
    display: flex;
    align-items: center;
    gap: 8px;
    margin-top: 10px;
    font-size: 12.5px;
    color: var(--muted);
  }
  .note span {
    flex: 1;
  }
  .scroll {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    padding: 6px 12px;
  }
  .scroll :global(ol) {
    margin: 0;
    padding: 0;
    list-style: none;
  }
  li {
    box-sizing: border-box;
    height: 46px;
    padding-left: calc(var(--depth) * 18px);
  }
  .group button {
    display: flex;
    align-items: center;
    gap: 8px;
    width: 100%;
    height: 100%;
    padding: 0 10px;
    border-radius: 8px;
    font-size: 13.5px;
    font-weight: 600;
    text-align: left;
  }
  .group button:hover,
  .option:hover {
    background: var(--hover);
  }
  .group :global(svg) {
    flex-shrink: 0;
    color: var(--muted);
    transition: transform 0.12s;
  }
  .group button[aria-expanded="true"] :global(svg) {
    transform: rotate(90deg);
  }
  .group .name {
    flex: 1;
  }
  .count {
    font-size: 12px;
    font-weight: 400;
    font-variant-numeric: tabular-nums;
    color: var(--muted);
  }
  .count.changed {
    color: var(--acc);
  }
  .option {
    display: flex;
    align-items: center;
    gap: 14px;
    padding-right: 10px;
    border-radius: 8px;
  }
  .option.selected {
    background: var(--hover);
  }
  .lab {
    display: block;
    flex: 1;
    min-width: 0;
    height: 100%;
    padding-left: 33px;
    text-align: left;
    /* Chromium centres a block's children too when its button is a centred grid. */
    justify-items: normal;
  }
  .lab .name,
  .lab small {
    display: block;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .lab .name {
    font-size: 13px;
  }
  .lab small {
    margin-top: 1px;
    font-size: 11px;
    color: var(--faint);
  }
  .dot {
    display: inline-block;
    width: 7px;
    height: 7px;
    margin-left: 7px;
    border-radius: 50%;
    background: var(--acc);
    vertical-align: 1px;
  }
  .ctl {
    display: flex;
    flex-shrink: 0;
    align-items: center;
    gap: 8px;
  }
  .ctl :global(.select.adv) {
    width: 200px;
  }
  .ctl .btn {
    height: 28px;
    padding: 0 12px;
    font-size: 12px;
    font-weight: 500;
  }
  .undo {
    width: 26px;
    height: 26px;
    border-radius: 7px;
    color: var(--muted);
  }
  .undo:hover {
    background: var(--hover-strong);
    color: var(--text);
  }
  .fixed {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-size: 12px;
    color: var(--muted);
  }
  .text,
  .num {
    box-sizing: border-box;
    width: 200px;
    height: 28px;
    padding: 0 10px;
    border: 1px solid var(--border);
    border-radius: 7px;
    background: rgb(255 255 255 / 0.06);
    color: var(--text);
    font: inherit;
    font-size: 13px;
  }
  .num {
    width: 110px;
    text-align: right;
  }
  .text:focus,
  .num:focus {
    outline: 2px solid var(--acc);
    outline-offset: 0;
  }
  .num::-webkit-inner-spin-button,
  .num::-webkit-outer-spin-button {
    -webkit-appearance: none;
    margin: 0;
  }
  .colour {
    width: 44px;
    height: 26px;
    padding: 0;
    border: 0;
    background: none;
  }
  .switch {
    position: relative;
    width: 38px;
    height: 22px;
    border-radius: 11px;
    background: rgb(255 255 255 / 0.18);
    transition: background 0.15s;
  }
  .switch::after {
    content: "";
    position: absolute;
    left: 2px;
    top: 2px;
    width: 18px;
    height: 18px;
    border-radius: 50%;
    background: #fff;
    box-shadow: 0 1px 2px rgb(0 0 0 / 0.4);
    transition: transform 0.15s;
  }
  .switch.on {
    background: var(--acc);
  }
  .switch.on::after {
    transform: translateX(16px);
    background: var(--on-acc);
  }
  .about {
    flex-shrink: 0;
    box-sizing: border-box;
    height: 148px;
    overflow-y: auto;
    padding: 12px 20px;
    border-top: 1px solid var(--border);
    background: var(--sidebar);
    font-size: 12.5px;
    line-height: 1.45;
    color: var(--muted);
  }
  .about h4 {
    margin: 0;
    font-size: 13px;
    font-weight: 600;
    color: var(--text);
  }
  .about p {
    margin: 4px 0 0;
    white-space: pre-line;
    -webkit-user-select: text;
    user-select: text;
  }
  .about .path {
    margin-top: 1px;
    font-size: 11.5px;
    color: var(--faint);
  }
  .facts {
    display: flex;
    flex-wrap: wrap;
    gap: 4px 18px;
  }
  .modules {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 4px 16px;
    margin: 8px 0;
    color: var(--text);
  }
  .modules label {
    display: flex;
    align-items: center;
    gap: 7px;
  }
  .modules input {
    accent-color: var(--acc);
  }
  /* In a short window the list gets the room, and the text scrolls. */
  @media (max-height: 560px) {
    .top {
      padding: 8px 20px;
    }
    .note {
      margin-top: 6px;
    }
    .about {
      height: 76px;
      padding: 8px 20px;
    }
  }
  @media (prefers-reduced-motion: reduce) {
    .group :global(svg),
    .switch,
    .switch::after {
      transition: none;
    }
  }
</style>
