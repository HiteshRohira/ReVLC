<script lang="ts">
  import { tick } from "svelte";
  import { Ellipsis } from "@lucide/svelte";
  import type { AddonControls } from "./addonControls.svelte";
  import { extensions, type ExtensionInfo } from "./extensions.svelte";

  // What isn't needed every day: which file it is, and taking it away.
  let { x, controls }: { x: ExtensionInfo; controls: AddonControls } = $props();

  let open = $state(false);
  let up = $state(false);
  let root: HTMLElement;
  let button: HTMLButtonElement;
  let drop = $state<HTMLElement>();
  const details = $derived([x.version && `Version ${x.version}`, x.author].filter(Boolean).join(" · "));

  async function show() {
    open = true;
    up = false;
    await tick();
    if (!drop) return;
    // Above the button when it would end up below the window, if there's room there.
    const { bottom, height } = drop.getBoundingClientRect();
    up = bottom > innerHeight - 8 && button.getBoundingClientRect().top - height > 100;
    drop.querySelector("button")?.focus({ preventScroll: true });
  }

  function hide() {
    open = false;
    button.focus({ preventScroll: true });
  }

  function choose(what: () => unknown) {
    hide();
    what();
  }

  function onKey(e: KeyboardEvent) {
    if (!open) return;
    const items = [...(drop?.querySelectorAll("button") ?? [])];
    const at = items.indexOf(document.activeElement as HTMLButtonElement);
    const to = { ArrowDown: at + 1, ArrowUp: at - 1 + items.length, Home: 0, End: items.length - 1 }[e.key];
    if (to !== undefined) items[to % items.length].focus();
    else if (e.key === "Escape") hide();
    else if (e.key === "Tab") return void (open = false);
    else return;
    e.preventDefault();
    e.stopPropagation();
  }
</script>

<svelte:window onpointerdowncapture={(e) => open && !root.contains(e.target as Node) && (open = false)} onblur={() => (open = false)} />

<div class="more" role="presentation" bind:this={root} onkeydown={onKey}>
  <button class="dots" class:on={open} aria-label="More for {x.title}" data-tip={open ? undefined : "More"} aria-haspopup="menu" aria-expanded={open} bind:this={button}
    onclick={() => (open ? hide() : show())}><Ellipsis size={17} /></button>
  {#if open}
    <div class="drop" class:up bind:this={drop}>
      <div class="about">{#if details}<span>{details}</span>{/if}<span>{x.name}</span></div>
      <div role="menu" aria-label={x.title}>
        <button role="menuitem" onclick={() => choose(() => extensions.openFolder().catch(controls.fail))}>Open add-ons folder</button>
        {#if x.allowed}<button role="menuitem" onclick={() => choose(() => controls.forget(x))}>Remove permission</button>{/if}
        <button class="danger" role="menuitem" onclick={() => choose(() => controls.askToUninstall(x))}>Uninstall…</button>
      </div>
    </div>
  {/if}
</div>

<style>
  .more {
    position: relative;
    flex: none;
  }
  .dots {
    width: 28px;
    height: 28px;
    border-radius: 7px;
    color: var(--muted);
  }
  .dots:hover,
  .dots.on {
    background: var(--hover-strong);
    color: var(--text);
  }
  .drop {
    position: absolute;
    top: 32px;
    right: 0;
    z-index: 5;
    box-sizing: border-box;
    width: 210px;
    padding: 5px;
    border-radius: 10px;
    background: #1e1e21;
    border: 1px solid var(--border);
    box-shadow: 0 12px 32px rgb(0 0 0 / 0.55);
  }
  .drop.up {
    top: auto;
    bottom: 32px;
  }
  .about {
    display: flex;
    flex-direction: column;
    gap: 2px;
    margin-bottom: 5px;
    padding: 5px 9px 8px;
    border-bottom: 1px solid var(--border);
    font-size: 11.5px;
    line-height: 1.35;
    color: var(--muted);
    overflow-wrap: anywhere;
  }
  [role="menuitem"] {
    display: flex;
    align-items: center;
    width: 100%;
    height: 30px;
    padding: 0 9px;
    border-radius: 6px;
    font-size: 13px;
    text-align: left;
  }
  [role="menuitem"]:hover,
  [role="menuitem"]:focus {
    background: var(--hover-strong);
    outline: none;
  }
  .danger {
    color: #ff8f96;
  }
</style>
