<script lang="ts">
  import { open as openDialog } from "@tauri-apps/plugin-dialog";
  import { player } from "./player.svelte";
  import { sentence } from "./sentence";
  import { panelKey, shown } from "./shown.svelte";
  import { ui } from "./ui.svelte";

  // What didn't play: why, and what can be done about it. An extension's
  // link stays open for another to be picked in its panel.
  // `beside`: such a panel is open.
  let { beside }: { beside: boolean } = $props();

  const link = $derived(player.state.linkFailed);
  const failure = $derived(player.state.failure);

  async function locate() {
    if (!failure) return;
    const { uri, title } = failure;
    const path = await openDialog({ title: `Find ${title}`, defaultPath: (await player.closestFolder(uri)) ?? undefined });
    if (typeof path === "string") await player.locate(uri, path);
  }

  async function remove() {
    if (failure) await player.forget(failure.uri);
    await player.stop();
  }
</script>

<div class="failed" class:beside={ui.side !== null && ui.side !== "messages"} data-backdrop>
  <div role="alert">
    <h2>{failure?.played ? "Playback stopped" : `This ${failure?.kind ?? "link"} didn't play`}</h2>
    <p>{failure ? (failure.why ?? "Finding out why…") : link ? sentence(link) : "It may have expired, or its server may be down."}</p>
  </div>
  <div class="acts">
    {#if failure}
      {#if failure.missing}<button class="btn pri" onclick={locate}>Locate…</button>{/if}
      <button class="btn" class:pri={!failure.missing} onclick={player.togglePause}>Try again</button>
      {#if failure.inHistory}<button class="btn" onclick={remove}>Remove from history</button>{/if}
    {:else}
      {#if !beside}{#each shown.panels as p (panelKey(p))}<button class="btn pri" onclick={() => shown.openPanel(panelKey(p))}>{p.tip || p.title}</button>{/each}{/if}
      <button class="btn" onclick={player.togglePause}>Try again</button>
    {/if}
  </div>
</div>

<style>
  .failed {
    position: absolute;
    inset: 84px 24px 110px;
    z-index: 1;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 18px;
    text-align: center;
  }
  /* In what the panel leaves of the window. */
  .failed.beside {
    right: calc(var(--side) + 36px);
  }
  h2 {
    margin: 0 0 8px;
    font-size: 20px;
  }
  p {
    max-width: 440px;
    margin: 0;
    font-size: 14px;
    line-height: 1.5;
    color: var(--muted);
    overflow-wrap: anywhere;
  }
  .acts {
    display: flex;
    flex-wrap: wrap;
    justify-content: center;
    gap: 10px;
  }
</style>
