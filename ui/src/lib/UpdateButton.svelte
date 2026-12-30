<script lang="ts">
  import { Download, RefreshCw, RotateCw } from "@lucide/svelte";
  import { updater } from "./updater.svelte";

  // One button for every update state: check, download, progress, restart.
  // With something to say it grows into a pill where it is, if the sidebar
  // has room for that. Otherwise its dot and its hint say it.
  const R = 13;
  const C = 2 * Math.PI * R;

  const status = $derived(updater.state.status);
  const busy = $derived(status === "checking" || status === "downloading");
  const pill = $derived(updater.pill);
  const tone = $derived(pill?.tone ?? (status === "error" ? "warn" : status === "available" || status === "downloading" ? "new" : "good"));
  // The spin finishes its turn rather than snapping back when a check ends.
  let spinning = $state(false);
  $effect(() => {
    if (status === "checking") spinning = true;
  });
  const progress = $derived(updater.state.progress);
</script>

{#snippet ring()}
  <svg class="ring" class:indeterminate={progress === null} viewBox="0 0 30 30" aria-hidden="true">
    <circle cx="15" cy="15" r={R} class="track" />
    <circle cx="15" cy="15" r={R} class="bar" stroke-dasharray={C} stroke-dashoffset={C * (1 - (progress ?? 0.25))} />
  </svg>
{/snippet}

<button
  class="upd {tone}"
  class:open={pill}
  class:active={status === "available" || status === "downloading" || status === "ready"}
  aria-disabled={busy || undefined}
  aria-label={pill ? `${pill.label}. ${updater.tip}` : updater.tip}
  data-tip={updater.tip}
  onclick={() => {
    if (status === "idle" || status === "error") spinning = true;
    updater.act();
  }}
>
  <span class="round">
    {#if status === "available"}
      <span class="glyph"><Download size={17} /></span>
    {:else if status === "downloading"}
      {@render ring()}
      <Download size={15} />
    {:else if status === "ready"}
      <span class="glyph"><RotateCw size={17} /></span>
    {:else}
      <span class="glyph" class:spin={spinning} onanimationiteration={() => (spinning = status === "checking")}>
        <RefreshCw size={17} />
      </span>
    {/if}
    {#if status === "available" || status === "ready" || status === "error"}<span class="dot"></span>{/if}
  </span>
  {#if pill}
    <span class="text">
      {#if status === "downloading"}<span class="small">{@render ring()}</span>{:else}<span class="dot"></span>{/if}
      <span class="label">{pill.label}</span>
      {#if pill.action}<span class="do tnum">{pill.action}</span>{/if}
    </span>
  {/if}
</button>
<span class="said" role="status">{pill ? pill.label : ""}</span>

<style>
  .upd {
    --tone: #30d158;
    position: relative;
    flex: none;
    width: 32px;
    height: 32px;
    margin-left: auto;
    border-radius: 16px;
    overflow: hidden;
    color: var(--muted);
    transition:
      width 0.2s ease-out,
      background 0.15s,
      color 0.15s;
  }
  .upd.new {
    --tone: #4aa3ff;
  }
  .upd.warn {
    --tone: #ff9f0a;
  }
  .upd:hover:not([aria-disabled]) {
    background: var(--hover);
    color: var(--text);
  }
  .upd.active,
  .upd.open {
    background: var(--hover);
    color: var(--text);
  }
  .upd.active:hover:not([aria-disabled]),
  .upd.open:hover:not([aria-disabled]) {
    background: var(--hover-strong);
  }
  .upd[aria-disabled] {
    cursor: default;
  }
  .round {
    position: absolute;
    top: 0;
    right: 0;
    display: grid;
    place-items: center;
    width: 32px;
    height: 32px;
  }
  .glyph {
    display: grid;
    place-items: center;
  }
  .dot {
    flex: none;
    width: 7px;
    height: 7px;
    border-radius: 50%;
    background: var(--tone);
  }
  .round .dot {
    position: absolute;
    top: 5px;
    right: 5px;
    box-shadow: 0 0 0 2px var(--sidebar);
  }
  .text {
    display: none;
    position: absolute;
    inset: 0;
    align-items: center;
    gap: 6px;
    padding: 0 10px;
    font-size: 11.5px;
    line-height: 1.5;
    white-space: nowrap;
    animation: appear 0.2s ease-out 0.06s backwards;
  }
  /* Room for the words beside Settings' icon (see Home). */
  @container sidebar-foot (min-width: 180px) {
    .upd.open {
      width: calc(100cqw - 39px);
    }
    .upd.open .text {
      display: flex;
    }
    .upd.open .round {
      display: none;
    }
  }
  .label {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .do {
    margin-left: auto;
    font-weight: 600;
    color: var(--tone);
  }
  .small {
    position: relative;
    flex: none;
    width: 14px;
    height: 14px;
  }
  .small .ring {
    inset: 0;
    width: 14px;
    height: 14px;
  }
  .small .ring circle {
    stroke-width: 3.5;
  }
  .said {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip-path: inset(50%);
    white-space: nowrap;
  }
  .spin {
    animation: spin 0.9s cubic-bezier(0.45, 0, 0.55, 1) infinite;
  }
  .ring {
    position: absolute;
    inset: 1px;
    width: 30px;
    height: 30px;
    transform: rotate(-90deg);
    pointer-events: none;
  }
  .ring circle {
    fill: none;
    stroke-width: 1.5;
  }
  .track {
    stroke: color-mix(in srgb, var(--tone) 28%, transparent);
  }
  .bar {
    stroke: var(--tone);
    stroke-linecap: round;
    transition: stroke-dashoffset 0.3s ease-out;
  }
  /* Size unknown: a quarter arc goes round instead. */
  .ring.indeterminate {
    animation: ring 1.1s linear infinite;
  }
  @keyframes appear {
    from {
      opacity: 0;
    }
  }
  @keyframes spin {
    to {
      transform: rotate(360deg);
    }
  }
  @keyframes ring {
    from {
      transform: rotate(-90deg);
    }
    to {
      transform: rotate(270deg);
    }
  }
  @media (prefers-reduced-motion: reduce) {
    .upd,
    .bar {
      transition: none;
    }
    .text,
    .spin,
    .ring.indeterminate {
      animation: none;
    }
  }
</style>
