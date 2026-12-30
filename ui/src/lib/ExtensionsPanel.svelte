<script lang="ts">
  import { onMount } from "svelte";
  import { Play, Puzzle } from "@lucide/svelte";
  import { extensions, type MenuGroup } from "./extensions.svelte";
  import { focusFirst, focusTrap } from "./focusTrap";
  import { player } from "./player.svelte";
  import { covered, ui } from "./ui.svelte";

  let groups = $state<MenuGroup[] | null>(null);
  // The extension being turned on or off, or run.
  let busy = $state<string | null>(null);

  const close = () => (ui.dialog = null);

  /** Where they're got, set up and uninstalled. The player would cover it. */
  async function openPage() {
    close();
    if (player.showing) await player.stop();
    ui.homeView = "addons";
  }

  async function load() {
    try {
      groups = await extensions.menus();
    } catch (e) {
      groups = [];
      player.notify("error", String(e));
    }
  }

  async function act(name: string, work: () => Promise<unknown>, closeAfter = false) {
    busy = name;
    try {
      await work();
      if (closeAfter) close();
    } catch (e) {
      player.notify("error", String(e));
    } finally {
      busy = null;
      if (!closeAfter) load();
    }
  }

  function onKey(e: KeyboardEvent) {
    if (e.key === "Escape" && !covered(e)) close();
  }

  onMount(() => {
    load();
    const off = extensions.onChanged(load);
    return () => off.then((f) => f());
  });
</script>

<svelte:window onkeydown={onKey} />

<div class="backdrop" role="presentation" onpointerdown={(e) => e.target === e.currentTarget && close()}>
  <div class="panel" role="dialog" aria-modal="true" aria-label="Add-ons" {@attach focusFirst} {@attach focusTrap}>
    <h2><Puzzle size={18} />Add-ons</h2>
    {#if groups === null}
      <p class="note">Loading…</p>
    {:else if !groups.length}
      <p class="note">No add-ons to use yet. Get some on the Add-ons page, then turn on the ones you trust.</p>
    {:else}
      <div class="groups">
        {#each groups as g (g.name)}
          <div class="group">
            <div class="head">
              <span class="title">{g.title}</span>
              {#if g.trigger}
                <button class="btn run" aria-label="Run {g.title}" disabled={busy !== null} onclick={() => act(g.name, () => extensions.trigger(g.name), true)}><Play size={13} />Run</button>
              {:else}
                <button class="switch" class:on={g.active} role="switch" aria-checked={g.active} aria-label={g.title} disabled={busy !== null}
                  onclick={() => act(g.name, () => extensions.setActive(g.name, !g.active))}></button>
              {/if}
            </div>
            {#if g.active && g.entries.length}
              <div class="entries">
                {#each g.entries as [id, label] (id)}
                  <button class="entry" onclick={() => act(g.name, () => extensions.menuItem(g.name, id), true)}>{label}</button>
                {/each}
              </div>
            {:else if g.active && g.error}
              <p class="note">{g.error === "busy" ? "Busy, try again in a moment." : g.error}</p>
            {/if}
          </div>
        {/each}
      </div>
    {/if}
    <div class="buttons">
      <button class="btn" onclick={openPage}>{player.showing ? "Stop and open the Add-ons page" : "Open the Add-ons page"}</button>
      <button class="btn primary" data-not-first onclick={close}>Done</button>
    </div>
  </div>
</div>

<style>
  .backdrop {
    position: fixed;
    inset: 0;
    display: grid;
    place-items: center;
    background: rgb(0 0 0 / 0.5);
    z-index: 50;
  }
  .panel {
    width: min(502px, calc(100vw - 48px));
    box-sizing: border-box;
    max-height: 100%;
    display: flex;
    flex-direction: column;
    padding: 20px;
    border-radius: 14px;
    background: var(--panel);
    border: 1px solid var(--border);
    box-shadow: 0 20px 60px rgb(0 0 0 / 0.6);
  }
  h2 {
    display: flex;
    align-items: center;
    gap: 8px;
    margin: 0 0 12px;
    font-size: 16px;
  }
  .note {
    margin: 0 0 8px;
    color: var(--muted);
    font-size: 13px;
    line-height: 1.45;
  }
  .groups {
    overflow-y: auto;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .group {
    padding: 10px 12px;
    border-radius: 10px;
    background: rgb(255 255 255 / 0.04);
  }
  .head {
    display: flex;
    align-items: center;
    gap: 10px;
  }
  .title {
    flex: 1;
    font-weight: 600;
    font-size: 13.5px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .btn {
    display: inline-flex;
    align-items: center;
    gap: 6px;
  }
  .btn.run {
    height: 26px;
    margin: -3px 0;
    padding: 0 10px;
    font-size: 12px;
  }
  .entries {
    display: flex;
    flex-direction: column;
    margin-top: 6px;
  }
  .entry {
    justify-items: start;
    padding: 7px 10px;
    border-radius: 7px;
    text-align: left;
    font-size: 13px;
  }
  .entry:hover,
  .entry:focus-visible {
    background: var(--hover);
    outline: none;
  }
  .group .note {
    margin: 6px 0 0;
  }
  .switch {
    position: relative;
    width: 36px;
    height: 20px;
    border-radius: 10px;
    background: rgb(255 255 255 / 0.18);
    flex-shrink: 0;
  }
  .switch::after {
    content: "";
    position: absolute;
    top: 2px;
    left: 2px;
    width: 16px;
    height: 16px;
    border-radius: 50%;
    background: #fff;
    transition: transform 0.15s;
  }
  .switch.on {
    background: var(--acc);
  }
  .switch.on::after {
    transform: translateX(16px);
    background: var(--on-acc);
  }
  .buttons {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
    margin-top: 16px;
  }
</style>
