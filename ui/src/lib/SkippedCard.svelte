<script lang="ts">
  import { X } from "@lucide/svelte";
  import { player } from "./player.svelte";

  // What the queue went on without, and why. It stays until it's dismissed,
  // since the next item is already playing, but goes with the controls.
  let { hidden }: { hidden: boolean } = $props();
  const count = $derived(player.skippedToShow.length);
</script>

<!-- Only out of sight, so screen readers don't hear it again each time. -->
<div class="card" class:hidden inert={hidden}>
  <div class="head">
    <strong>{count === 1 ? "Skipped 1 item that didn't play" : `Skipped ${count} items that didn't play`}</strong>
    <button aria-label="Dismiss" data-tip="Dismiss" onclick={() => (player.skipped = [])}><X size={15} /></button>
  </div>
  <ul>
    {#each player.skippedToShow as item (`${item.title}\n${item.text}`)}
      <li><span class="title">{item.title}</span><span class="why">{item.text}</span></li>
    {/each}
  </ul>
</div>

<style>
  .card {
    box-sizing: border-box;
    width: min(340px, 100%);
    padding: 8px 8px 10px 14px;
    border: 1px solid var(--border);
    border-radius: 12px;
    background: var(--panel);
    box-shadow: 0 10px 30px rgb(0 0 0 / 0.5);
    font-size: 13px;
    pointer-events: auto;
    transition: opacity 0.25s;
  }
  .hidden {
    opacity: 0;
    pointer-events: none;
  }
  .head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }
  .head button {
    display: grid;
    place-items: center;
    flex: none;
    width: 26px;
    height: 26px;
    border-radius: 7px;
    color: var(--muted);
  }
  .head button:hover {
    background: var(--hover);
    color: var(--text);
  }
  ul {
    max-height: min(240px, 40vh);
    margin: 4px 0 0;
    padding: 0 6px 0 0;
    overflow-y: auto;
    list-style: none;
  }
  li + li {
    margin-top: 8px;
  }
  .title,
  .why {
    display: block;
    line-height: 1.4;
  }
  .title {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .why {
    color: var(--muted);
    font-size: 12.5px;
    overflow-wrap: anywhere;
  }
</style>
