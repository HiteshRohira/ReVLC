<script lang="ts">
  import { getCurrentWindow } from "@tauri-apps/api/window";
  import { Puzzle } from "@lucide/svelte";
  import { extensions } from "./extensions.svelte";
  import { player } from "./player.svelte";

  // Add-ons have a page of their own: this only leads there. `modal`: it's
  // over the player window, not in one of its own.
  let { modal = false }: { modal?: boolean } = $props();
  let error = $state<string | null>(null);

  async function open() {
    if (modal) return extensions.openAddons();
    try {
      await extensions.openAddonsThere();
      await getCurrentWindow().close();
    } catch (e) {
      error = String(e);
    }
  }
</script>

<div class="lead">
  <Puzzle size={34} strokeWidth={1.4} />
  <p>Get add-ons, turn them on or off, set them up and uninstall them on the Add-ons page.</p>
  <button class="btn pri" onclick={open}>Open Add-ons</button>
  {#if modal && player.showing}<p class="now">While something plays, this shows a short list to turn them on and off.</p>{/if}
  {#if error}<p class="error" role="alert">{error}</p>{/if}
</div>

<style>
  .lead {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 14px;
    padding: 56px 24px;
    text-align: center;
    color: var(--muted);
  }
  p {
    margin: 0;
    max-width: 360px;
    font-size: 13.5px;
    line-height: 1.5;
  }
  .now {
    font-size: 12.5px;
  }
  .error {
    color: #ff7b72;
  }
</style>
