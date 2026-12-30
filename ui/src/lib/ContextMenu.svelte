<script module lang="ts">
  export interface MenuSpot {
    x: number;
    y: number;
  }

  /** Whether a key asks for the menu of what has the focus. Macs have no key for it, but Control-Return does it there. */
  export const asksForMenu = (e: KeyboardEvent) => e.key === "ContextMenu" || (e.key === "F10" && e.shiftKey) || (e.key === "Enter" && e.ctrlKey);
</script>

<script lang="ts">
  import { onMount } from "svelte";

  // A right-click menu, drawn like the app's other ones.
  let { at, label, items, onclose }: { at: MenuSpot; label: string; items: [string, () => unknown][]; onclose: () => void } = $props();

  let menu: HTMLElement;
  let pos = $state("");

  onMount(() => {
    const before = document.activeElement as HTMLElement | null;
    const self = menu;
    const { offsetWidth: w, offsetHeight: h } = menu;
    // To the left of the pointer, or above it, where there's no room.
    const left = at.x + w > innerWidth - 8 ? Math.max(8, at.x - w) : at.x;
    const top = at.y + h > innerHeight - 8 ? Math.max(8, at.y - h) : at.y;
    pos = `left: ${left}px; top: ${top}px`;
    menu.querySelector("button")?.focus({ preventScroll: true });
    return () => {
      const now = document.activeElement;
      if (before?.isConnected && (!now || now === document.body || self.contains(now))) before.focus({ preventScroll: true });
    };
  });

  function choose(run: () => unknown) {
    onclose();
    run();
  }

  function onKey(e: KeyboardEvent) {
    const all = [...menu.querySelectorAll("button")];
    const i = all.indexOf(document.activeElement as HTMLButtonElement);
    const to = { ArrowDown: i + 1, ArrowUp: i - 1 + all.length, Home: 0, End: all.length - 1 }[e.key];
    e.stopPropagation();
    if (to !== undefined) all[to % all.length].focus();
    else if (e.key === "Escape" || e.key === "Tab") onclose();
    // Return and Space press the button.
    else return;
    e.preventDefault();
  }
</script>

<svelte:window onpointerdowncapture={(e) => !menu.contains(e.target as Node) && onclose()} onscrollcapture={onclose} onresize={onclose} onblur={onclose} />

<div class="menu" role="menu" tabindex="-1" aria-label={label} style={pos} bind:this={menu} onkeydown={onKey}>
  {#each items as [text, run] (text)}<button role="menuitem" onpointermove={(e) => e.currentTarget.focus({ preventScroll: true })} onclick={() => choose(run)}>{text}</button>{/each}
</div>

<style>
  .menu {
    position: fixed;
    left: 0;
    top: 0;
    z-index: 200;
    box-sizing: border-box;
    min-width: 170px;
    padding: 5px;
    border-radius: 10px;
    background: #1e1e21;
    border: 1px solid var(--border);
    box-shadow: 0 12px 32px rgb(0 0 0 / 0.55);
  }
  button {
    display: flex;
    align-items: center;
    width: 100%;
    height: 30px;
    padding: 0 10px;
    border-radius: 6px;
    font-size: 13px;
    text-align: left;
    white-space: nowrap;
  }
  button:focus {
    background: var(--hover-strong);
    outline: none;
  }
</style>
