<script lang="ts">
  import { Trash2, TriangleAlert } from "@lucide/svelte";
  import type { AddonControls, Ask } from "./addonControls.svelte";

  // What an add-on needs an answer to, in its own row or card: whether to
  // trust it, or whether to delete it.
  let { ask, controls }: { ask: Ask; controls: AddonControls } = $props();

  const removing = $derived(ask.kind === "uninstall");
  const heading = $derived(removing ? `Uninstall ${ask.title}?` : `Allow ${ask.title}?`);

  /** Takes the focus while it's open, and brings itself into view. */
  function opened(panel: HTMLElement) {
    const before = document.activeElement as HTMLElement | null;
    panel.focus({ preventScroll: true });
    panel.scrollIntoView({ block: "nearest" });
    return () => {
      if (before?.isConnected && before !== document.body) before.focus({ preventScroll: true });
    };
  }

  function onKey(e: KeyboardEvent) {
    if (e.key !== "Escape") return;
    e.preventDefault();
    e.stopPropagation();
    controls.cancel();
  }
</script>

<div class="ask" class:removing role="alertdialog" aria-label={heading} aria-describedby="addon-ask" tabindex="-1" onkeydown={onKey} {@attach opened}>
  {#if removing}<Trash2 size={16} />{:else}<TriangleAlert size={16} />{/if}
  <div class="body">
    <strong>{heading}</strong>
    <p id="addon-ask">
      {#if removing}
        This turns it off, deletes {ask.name} and forgets its permission.
      {:else}
        {#if ask.changed}Its file has changed since you last allowed it.{/if}
        An add-on runs with your permissions: it can read and change your files, start programs and use the network. Only allow add-ons from people
        you trust. If the file changes, ReVLC asks again.
      {/if}
    </p>
    <div class="buttons">
      <button class="btn" onclick={controls.cancel}>Cancel</button>
      {#if removing}
        <button class="btn danger" onclick={controls.confirm}>Uninstall</button>
      {:else}
        <button class="btn pri" onclick={controls.confirm}>{ask.trigger ? "Allow & Run" : "Allow & Turn on"}</button>
      {/if}
    </div>
  </div>
</div>

<style>
  .ask {
    box-sizing: border-box;
    display: flex;
    gap: 10px;
    width: 100%;
    padding: 11px 12px;
    border-radius: 10px;
    background: rgb(255 179 107 / 0.08);
    border: 1px solid rgb(255 179 107 / 0.25);
    outline: none;
    scroll-margin: 16px;
    color: #ffcf9e;
  }
  .ask.removing {
    background: rgb(255 123 114 / 0.08);
    border-color: rgb(255 123 114 / 0.25);
    color: #ff8f96;
  }
  .ask > :global(svg) {
    flex: none;
    margin-top: 1px;
  }
  .body {
    flex: 1;
    min-width: 0;
    color: var(--text);
  }
  strong {
    font-size: 13px;
  }
  p {
    margin: 3px 0 10px;
    font-size: 12.5px;
    line-height: 1.45;
    color: var(--muted);
    overflow-wrap: anywhere;
  }
  .buttons {
    display: flex;
    justify-content: flex-end;
    flex-wrap: wrap;
    gap: 6px;
  }
  .btn {
    height: 28px;
    padding: 0 11px;
    font-size: 12px;
  }
  .btn.danger {
    background: rgb(190 40 52);
    color: #fff;
  }
  .btn.danger:hover {
    background: rgb(205 48 60);
  }
</style>
