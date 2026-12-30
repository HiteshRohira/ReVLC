<script lang="ts">
  import { onMount } from "svelte";
  import { X } from "@lucide/svelte";
  import ExtensionBlock from "./ExtensionBlock.svelte";
  import ExtensionButton from "./ExtensionButton.svelte";
  import { shown, type ShownPanel } from "./shown.svelte";
  import { ui } from "./ui.svelte";

  // An extension's panel, beside the video.
  let { panel }: { panel: ShownPanel } = $props();
  onMount(() => void shown.panelOpened(panel));
</script>

<aside class="panel" aria-label={panel.title}>
  <header>
    <h2>{panel.title}</h2>
    {#each panel.view.buttons as button, i (i)}<ExtensionButton extension={panel.extension} {button} icon={!!button.icon} class="icon" />{/each}
    <button class="icon" data-tip="Close" aria-label="Close" onclick={() => (ui.side = null)}><X size={18} /></button>
  </header>
  {#if panel.view.subtitle}<p class="of">{panel.view.subtitle}</p>{/if}
  <!-- A region of its own: the keyboard scrolls it. -->
  <div class="scroll">
    {#each panel.view.blocks as block (block.id)}<ExtensionBlock extension={panel.extension} {block} narrow />{/each}
  </div>
</aside>

<style>
  .panel {
    position: absolute;
    top: calc(var(--top) + 8px);
    right: 12px;
    bottom: calc(var(--bar) + 4px);
    z-index: 20;
    box-sizing: border-box;
    width: var(--side);
    display: flex;
    flex-direction: column;
    background: var(--panel);
    border: 1px solid var(--border);
    border-radius: 14px;
    box-shadow: 0 12px 40px rgb(0 0 0 / 0.45);
    overflow: hidden;
  }
  header {
    display: flex;
    align-items: center;
    gap: 2px;
    padding: 10px 12px 0 18px;
  }
  h2 {
    flex: 1;
    margin: 0;
    font-size: 17px;
    font-weight: 700;
  }
  header :global(.icon) {
    width: 32px;
    height: 32px;
    border-radius: 8px;
    color: var(--text);
  }
  header :global(.icon:hover) {
    background: var(--hover-strong);
  }
  .of {
    margin: 0;
    padding: 0 18px 12px;
    border-bottom: 1px solid var(--border);
    font-size: 12.5px;
    color: var(--muted);
  }
  .scroll {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    padding: 12px;
  }
  /* As on a page. */
  .scroll :global(.note) {
    margin: 4px 6px 12px;
    font-size: 13px;
    color: var(--muted);
  }
  .scroll :global(.note.error) {
    color: #ff8f96;
  }
  .scroll :global(.label) {
    margin: 14px 6px 8px;
    font-size: 12px;
    font-weight: 600;
    color: var(--muted);
  }
  .scroll :global(.btn.small) {
    height: 28px;
    padding: 0 10px;
    font-size: 12px;
  }
  .scroll :global(.label:first-child) {
    margin-top: 0;
  }
</style>
