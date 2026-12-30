<script lang="ts">
  import { RefreshCw } from "@lucide/svelte";
  import ExtensionAbout from "./ExtensionAbout.svelte";
  import ExtensionButton from "./ExtensionButton.svelte";
  import ExtensionForm from "./ExtensionForm.svelte";
  import ExtensionHero from "./ExtensionHero.svelte";
  import ExtensionIcon from "./ExtensionIcon.svelte";
  import ExtensionList from "./ExtensionList.svelte";
  import ExtensionRow from "./ExtensionRow.svelte";
  import PosterTile from "./PosterTile.svelte";
  import Select from "./Select.svelte";
  import { shown, type Block, type Choice } from "./shown.svelte";
  import VirtualGrid from "./VirtualGrid.svelte";
  import { whenNear } from "./webPictures";

  // One part of what an extension shows. `narrow`: in the player's panel.
  let { extension, block, narrow = false }: { extension: string; block: Block; narrow?: boolean } = $props();

  const use = (f: number | null, ...args: unknown[]) => void shown.call(extension, f, ...args);
  const options = (c: Choice) => c.options.map((o, i) => [i + 1, o] as [number, string]);
</script>

{#if block.kind === "hero"}<ExtensionHero {extension} hero={block} />
{:else if block.kind === "row"}<ExtensionRow {extension} row={block} />
{:else if block.kind === "grid"}
  {#if block.title}<h2>{block.title}</h2>{/if}
  <VirtualGrid items={block.items.map((tile, i) => ({ tile, i }))} keyOf={(x) => String(x.i)} minWidth={148} gapX={16} gapY={20} aspectRatio={2 / 3} captionHeight={43}>
    {#snippet children(x)}<PosterTile tile={x.tile} onopen={() => use(block.open, x.i + 1)} />{/snippet}
  </VirtualGrid>
  {#if block.error}
    <p class="note error" role="alert">{block.error}</p>
    {#if block.retry !== null}<button class="btn small" onclick={() => use(block.retry)}><RefreshCw size={13} />Try again</button>{/if}
  {:else if block.near !== null}
    <!-- More, once the end of this is near. -->
    {#key block.near}<p class="note" role="status" {@attach whenNear(() => use(block.near), "900px")}>Loading…</p>{/key}
  {:else if block.busy}<p class="note" role="status">Loading…</p>{/if}
{:else if block.kind === "about"}<ExtensionAbout about={block} />
{:else if block.kind === "heading"}
  {#if block.small && !block.button && !block.choice}<p class="label">{block.text}</p>
  {:else if block.small}
    <div class="small">
      <p class="label">{block.text}</p>
      {#if block.choice}<Select value={block.choice.picked || 1} options={options(block.choice)} label={block.choice.label} onchange={(i) => use(block.choice!.pick, i)} />{/if}
      {#if block.button}<ExtensionButton {extension} button={block.button} icon={!block.button.title} class={block.button.title ? "btn small" : "round"} />{/if}
    </div>
  {:else}
    <div class="heading">
      <h2>{block.text}</h2>
      {#if block.button}<ExtensionButton {extension} button={block.button} icon={!block.button.title} class={block.button.title ? "btn small" : "round"} />{/if}
      {#if block.choice}<span class="sp"></span><Select value={block.choice.picked || 1} options={options(block.choice)} label={block.choice.label} onchange={(i) => use(block.choice!.pick, i)} />{/if}
    </div>
  {/if}
{:else if block.kind === "choice"}
  <div class="chips" role="group" aria-label={block.label}>
    {#each block.options as option, i (i)}<button class="chip" class:on={i + 1 === block.picked} aria-pressed={i + 1 === block.picked} onclick={() => use(block.pick, i + 1)}>{option}</button>{/each}
  </div>
{:else if block.kind === "list"}<ExtensionList {extension} list={block} {narrow} />
{:else if block.kind === "note"}
  <p class="note" class:error={block.error} class:busy={block.busy} role={block.error ? "alert" : block.busy ? "status" : undefined}>{#if block.busy}<span class="spin"></span>{/if}{block.text}</p>
  {#if block.button}<div class="after"><ExtensionButton {extension} button={block.button} /></div>{/if}
{:else if block.kind === "form"}<ExtensionForm {extension} form={block} />
{:else if block.kind === "empty"}
  <div class="blank">
    {#if block.icon}<ExtensionIcon name={block.icon} size={44} />{/if}
    <h2>{block.title}</h2>
    <p>{block.text}</p>
    {#if block.form}<ExtensionForm {extension} form={block.form} centred />{/if}
    {#if block.button}<div class="btns"><ExtensionButton {extension} button={block.button} class={block.form ? "btn" : "btn pri"} /></div>{/if}
  </div>
{/if}

<style>
  .heading {
    display: flex;
    align-items: center;
    gap: 6px;
    margin-bottom: 12px;
  }
  .heading h2 {
    margin: 0;
  }
  .heading .sp {
    flex: 1;
  }
  .small {
    display: flex;
    align-items: flex-end;
    gap: 6px;
    margin: 18px 0 8px;
  }
  .small .label {
    flex: 1;
    margin: 0;
  }
  .heading :global(.round),
  .small :global(.round) {
    width: 28px;
    height: 28px;
    border-radius: 50%;
    color: var(--muted);
  }
  .heading :global(.round:hover),
  .small :global(.round:hover) {
    background: var(--hover-strong);
    color: var(--text);
  }
  .note {
    white-space: pre-line;
  }
  .busy {
    display: flex;
    align-items: center;
    gap: 10px;
  }
  .after {
    margin: 0 10px 14px;
  }
  .spin {
    flex: none;
    width: 13px;
    height: 13px;
    border-radius: 50%;
    border: 2px solid color-mix(in srgb, currentColor 25%, transparent);
    border-top-color: currentColor;
    animation: turn 0.8s linear infinite;
  }
  @keyframes turn {
    to {
      transform: rotate(1turn);
    }
  }
  @media (prefers-reduced-motion: reduce) {
    .spin {
      animation-duration: 3s;
    }
  }
</style>
