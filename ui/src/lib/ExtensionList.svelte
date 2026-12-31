<script lang="ts">
  import { Clapperboard, Play } from "@lucide/svelte";
  import ExtensionButton from "./ExtensionButton.svelte";
  import ExtensionIcon from "./ExtensionIcon.svelte";
  import { shown, type Item, type List } from "./shown.svelte";
  import WebPicture from "./WebPicture.svelte";

  // An extension's list: cards with a line or more each, small rows for
  // settings, or things with a picture. `narrow`: in the player's panel.
  let { extension, list, narrow = false }: { extension: string; list: List; narrow?: boolean } = $props();

  const open = (i: number) => void shown.call(extension, list.open, i + 1);
  const labelled = $derived(list.items.some((x) => x.label));
  /** The item and button that ask to be sure. */
  let asking = $state<{ item: number; button: number } | null>(null);
  $effect(() => {
    void list;
    asking = null;
  });
</script>

{#snippet card(x: Item)}
  {#if list.open !== null || x.busy || x.icon}
    <span class="go">{#if x.busy}<span class="spin"></span>{:else if list.open !== null}<Play size={15} fill="currentColor" />{:else}<ExtensionIcon name={x.icon} size={16} />{/if}</span>
  {/if}
  {#if labelled}<span class="n">{x.label}</span>{/if}
  <span class="text">
    {#if x.text}<span class="d">{x.text}</span>{:else}
      {#if x.title}<span class="name">{x.title}</span>{/if}
      {#if x.sub}<span class="d">{x.sub}</span>{/if}
    {/if}
    {#if x.small}<span class="f">{x.small}</span>{/if}
    {#if x.status}<span class="s" class:bad={x.bad} role={x.bad ? "alert" : x.busy ? "status" : undefined}>{x.status}</span>{/if}
  </span>
  {#if x.end}<span class="size tnum">{x.end}</span>{/if}
{/snippet}

{#snippet buttons(x: Item, i: number, cls: string)}
  {#each x.buttons as b, j (j)}
    <ExtensionButton {extension} button={b} icon={!!b.icon} class={b.icon ? cls : "btn small"} confirm={() => (asking = asking?.item === i && asking.button === j ? null : { item: i, button: j })} />
  {/each}
  {#if x.switch}
    <button class="switch" class:on={x.switch.on} role="switch" aria-checked={x.switch.on} aria-label={x.switch.tip} onclick={() => shown.call(extension, x.switch!.changed, !x.switch!.on)}></button>
  {/if}
{/snippet}

{#snippet sure(x: Item, i: number)}
  {#if asking?.item === i && x.buttons[asking.button]}
    {@const b = x.buttons[asking.button]}
    <div class="sure" role="alertdialog" aria-label={b.tip || b.title}>
      <span>{b.confirm}</span>
      <button class="btn" onclick={() => (asking = null)}>Cancel</button>
      <button class="btn danger" onclick={() => { void shown.call(extension, b.pressed); asking = null; }}>{b.title || "OK"}</button>
    </div>
  {/if}
{/snippet}

{#if list.look === "cards"}
  <ul class="cards" class:panel={narrow} aria-label={list.label || undefined}>
    {#each list.items as x, i (i)}
      <li class="card" class:opening={x.busy || x.current}>
        {#if list.open !== null}
          <button class="main" onclick={() => open(i)} aria-label={x.title || undefined} aria-current={x.current || undefined}>{@render card(x)}</button>
        {:else}<div class="main">{@render card(x)}</div>{/if}
        {@render buttons(x, i, "ic")}
        {@render sure(x, i)}
      </li>
    {/each}
  </ul>
{:else if list.look === "rows"}
  <ul class="group" aria-label={list.label || undefined}>
    {#each list.items as x, i (i)}
      <li class="item" class:slim={!x.picture && !x.icon} class:dim={x.dim}>
        {#if x.picture || x.icon}<div class="logo"><WebPicture url={x.picture}><ExtensionIcon name={x.icon} size={18} /></WebPicture></div>{/if}
        <div class="info">
          {#if list.open !== null}<button class="name" onclick={() => open(i)}>{x.title}</button>{:else}<div class="name">{x.title}</div>{/if}
          {#if x.sub}<small class:whole={x.switch}>{x.sub}</small>{/if}
          {#if x.text}<p class="said">{x.text}</p>{/if}
          {#if x.status}<small class="whole" class:bad={x.bad}>{x.status}</small>{/if}
          {@render sure(x, i)}
        </div>
        {#if x.busy}<span class="spin"></span>{/if}
        {#if x.end}<span class="size tnum">{x.end}</span>{/if}
        {@render buttons(x, i, "ic")}
      </li>
    {/each}
  </ul>
{:else}
  <ul class="episodes" aria-label={list.label || undefined}>
    {#each list.items as x, i (i)}
      <li>
        <button class="ep" class:dim={x.dim} onclick={() => open(i)}>
          <span class="still"><WebPicture url={x.picture}><Clapperboard size={22} strokeWidth={1.4} /></WebPicture></span>
          <span class="text">
            <span class="t">{x.title}</span>
            {#if x.sub}<span class="date">{x.sub}</span>{/if}
            {#if x.text}<span class="o">{x.text}</span>{/if}
          </span>
        </button>
      </li>
    {/each}
  </ul>
{/if}

<style>
  .spin {
    flex: none;
    width: 13px;
    height: 13px;
    border-radius: 50%;
    border: 2px solid color-mix(in srgb, currentColor 25%, transparent);
    border-top-color: currentColor;
    animation: turn 0.8s linear infinite;
  }
  .cards {
    display: grid;
    gap: 8px;
    margin: 0 0 12px;
    padding: 0;
    list-style: none;
  }
  .card {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    padding-right: 8px;
    border-radius: 12px;
    border: 1px solid var(--border);
    background: rgb(255 255 255 / 0.035);
  }
  .card .sure {
    flex-basis: 100%;
    margin: 0 4px 10px 14px;
  }
  .card:hover,
  .card:focus-within {
    background: var(--hover);
  }
  .card.opening {
    border-color: var(--acc);
  }
  .main {
    display: flex;
    align-items: center;
    justify-content: flex-start;
    gap: 14px;
    flex: 1;
    min-width: 0;
    padding: 12px 10px 12px 14px;
    border-radius: 12px;
    text-align: left;
  }
  .go {
    flex: none;
    display: grid;
    place-items: center;
    width: 34px;
    height: 34px;
    border-radius: 50%;
    background: var(--hover-strong);
  }
  .card:hover .go {
    background: var(--acc);
    color: var(--on-acc);
  }
  .n {
    flex: none;
    width: 92px;
    font-size: 12.5px;
    line-height: 1.45;
    font-weight: 600;
    white-space: pre-line;
    overflow-wrap: anywhere;
  }
  .text {
    display: flex;
    flex-direction: column;
    gap: 4px;
    flex: 1;
    min-width: 0;
  }
  .d {
    font-size: 12.5px;
    line-height: 1.5;
    color: rgb(235 235 245 / 0.78);
    white-space: pre-line;
    overflow-wrap: anywhere;
  }
  .f {
    font-size: 11.5px;
    color: var(--faint);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .s {
    font-size: 12px;
    font-weight: 600;
    color: var(--muted);
  }
  .s.bad {
    color: #ff8f96;
    overflow-wrap: anywhere;
  }
  /* The player's panel is narrow: the name goes above the rest. */
  .panel .main {
    display: grid;
    grid-template: "go name size" auto "go text text" auto / auto 1fr auto;
    align-items: start;
    justify-content: stretch;
    justify-items: start;
    gap: 3px 12px;
    padding: 11px 4px 11px 12px;
  }
  .panel .go {
    grid-area: go;
  }
  .panel .n {
    grid-area: name;
    width: auto;
    white-space: normal;
  }
  .panel .text {
    grid-area: text;
    max-width: 100%;
  }
  .panel .size {
    grid-area: size;
  }
  .size {
    flex: none;
    font-size: 12.5px;
    color: var(--muted);
  }
  @keyframes turn {
    to {
      transform: rotate(1turn);
    }
  }
  .still {
    position: relative;
    flex: none;
    width: 168px;
    aspect-ratio: 16 / 9;
    border-radius: 9px;
    background: #1f1f23;
    color: var(--faint);
    overflow: hidden;
  }
  .episodes {
    margin: 0 -10px;
    padding: 0;
    list-style: none;
  }
  .ep {
    display: flex;
    align-items: center;
    justify-content: flex-start;
    gap: 16px;
    width: 100%;
    padding: 8px 10px;
    border-radius: 12px;
    text-align: left;
  }
  .ep:hover {
    background: var(--hover);
  }
  .t {
    font-size: 14px;
    font-weight: 600;
  }
  .ep .date {
    font-size: 12px;
    color: var(--muted);
  }
  .o {
    display: -webkit-box;
    -webkit-box-orient: vertical;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    font-size: 12.5px;
    line-height: 1.45;
    color: var(--muted);
    overflow: hidden;
  }
  .dim .t,
  .dim .still {
    opacity: 0.6;
  }
  .group {
    border-radius: 12px;
    background: var(--sidebar);
    border: 1px solid var(--border);
  }
  .item {
    display: flex;
    align-items: center;
    gap: 4px;
    padding: 11px 14px;
  }
  .item.slim {
    padding: 7px 14px;
  }
  .item + .item {
    border-top: 1px solid var(--border);
  }
  .logo {
    --fit: contain;
    position: relative;
    flex: none;
    width: 34px;
    height: 34px;
    margin-right: 8px;
    border-radius: 9px;
    background: var(--hover);
    color: var(--muted);
    overflow: hidden;
  }
  .info {
    flex: 1;
    min-width: 0;
  }
  .name {
    /* A name opens its row as text does, however long: not a wide button. */
    display: block;
    max-width: 100%;
    font-size: 13.5px;
    font-weight: 600;
    text-align: left;
    overflow-wrap: anywhere;
  }
  small {
    display: block;
    margin-top: 2px;
    font-size: 11.5px;
    color: var(--faint);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .said {
    margin: 2px 0 0;
    font-size: 13px;
    line-height: 1.45;
    white-space: pre-line;
    overflow-wrap: anywhere;
    -webkit-user-select: text;
    user-select: text;
  }
  /* A sentence, such as what a setting does or what went wrong: not cut off. */
  small.whole {
    white-space: normal;
    text-wrap: pretty;
    overflow-wrap: anywhere;
  }
  small.bad {
    color: #ff8f96;
  }
  .item.dim .logo,
  .item.dim .name {
    opacity: 0.55;
  }
  li :global(.ic) {
    flex: none;
    width: 28px;
    height: 28px;
    border-radius: 7px;
    color: var(--muted);
  }
  li :global(.ic:hover:not(:disabled)) {
    background: var(--hover-strong);
    color: var(--text);
  }
  .sure {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 8px;
    margin-top: 8px;
    font-size: 12.5px;
    color: var(--muted);
  }
  .sure span {
    margin-right: auto;
    overflow-wrap: anywhere;
  }
  .sure .btn {
    height: 26px;
  }
  .switch {
    position: relative;
    flex: none;
    width: 38px;
    height: 22px;
    margin-left: 8px;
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
  .group {
    margin: 0 0 14px;
    padding: 0;
    list-style: none;
  }
  @media (max-width: 900px) {
    .still {
      width: 132px;
    }
  }
</style>
