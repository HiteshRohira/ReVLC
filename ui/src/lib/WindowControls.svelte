<script lang="ts">
  import { getCurrentWindow } from "@tauri-apps/api/window";
  import { onMount } from "svelte";
  import { setFullscreen } from "./fullscreen";
  import { ui } from "./ui.svelte";

  // Minimise, maximise and close, drawn by the UI on Windows (the window has no title bar).
  // Fixed to the top right, over the title strip or the player. On Home in
  // fullscreen too, where the middle one leaves that.
  let { hidden = false }: { hidden?: boolean } = $props();

  const win = getCurrentWindow();
  let maximized = $state(false);
  const middle = $derived(ui.fullscreen ? "Exit fullscreen" : maximized ? "Restore" : "Maximise");

  onMount(() => {
    win.isMaximized().then((m) => (maximized = m));
    const off = win.onResized(async () => (maximized = await win.isMaximized()));
    return () => off.then((f) => f());
  });
</script>

<div class="caption" class:hidden>
  <button aria-label="Minimise" data-tip="Minimise" onclick={() => win.minimize()}>
    <i><svg viewBox="0 0 12 12"><path d="M1 6h10" /></svg></i>
  </button>
  <button aria-label={middle} data-tip={middle} onclick={() => (ui.fullscreen ? setFullscreen(false) : win.toggleMaximize())}>
    <i>
      <svg viewBox="0 0 12 12">
        {#if maximized || ui.fullscreen}
          <rect x="0.8" y="3.4" width="7.8" height="7.8" rx="2.2" /><path d="M4 .9h4.6a2.6 2.6 0 0 1 2.6 2.6v4.6" />
        {:else}
          <rect x="1" y="1" width="10" height="10" rx="2.6" />
        {/if}
      </svg>
    </i>
  </button>
  <button class="close" aria-label="Close" data-tip="Close" onclick={() => win.close()}>
    <i><svg viewBox="0 0 12 12"><path d="M1.4 1.4l9.2 9.2M10.6 1.4l-9.2 9.2" /></svg></i>
  </button>
</div>

<style>
  .caption {
    position: fixed;
    top: 0;
    right: 0;
    z-index: 100;
    display: flex;
    transition: opacity 0.25s;
  }
  .caption.hidden {
    opacity: 0;
    pointer-events: none;
  }
  /* The buttons meet and reach the window's edges, so the corner closes it;
     what's drawn of them is the tile inside. */
  button {
    display: grid;
    place-items: center;
    width: 40px;
    height: 36px;
    border-radius: 0;
    color: var(--text, #fff);
  }
  i {
    display: grid;
    place-items: center;
    width: 32px;
    height: 28px;
    border-radius: 8px;
    transition: background 0.13s;
  }
  button:hover i {
    background: rgb(255 255 255 / 0.13);
  }
  button:active i {
    background: rgb(255 255 255 / 0.08);
  }
  button:focus-visible {
    outline: none;
  }
  button:focus-visible i {
    outline: 2px solid var(--acc);
    outline-offset: -2px;
  }
  .close:hover i {
    background: #e5484d;
    color: #fff;
  }
  .close:active i {
    background: #c93d42;
  }
  svg {
    width: 12px;
    height: 12px;
    fill: none;
    stroke: currentColor;
    stroke-width: 1.5;
    stroke-linecap: round;
    stroke-linejoin: round;
    overflow: visible;
  }
</style>
