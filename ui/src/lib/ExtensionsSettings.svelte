<script lang="ts">
  import { onMount } from "svelte";
  import { FolderOpen, Puzzle, RotateCw } from "@lucide/svelte";
  import AddonRow from "./AddonRow.svelte";
  import { AddonControls } from "./addonControls.svelte";
  import { extensions, type Listing, type LogLine } from "./extensions.svelte";
  import { player } from "./player.svelte";

  let listing = $state<Listing | null>(null);
  let log = $state<LogLine[]>([]);
  const controls = new AddonControls(load);
  // An extension's own error shows with it, so isn't repeated above the list.
  const error = $derived(listing?.extensions.some((x) => x.error === controls.error) ? null : controls.error);

  async function load() {
    try {
      [listing, log] = await Promise.all([extensions.list(), extensions.log()]);
    } catch (e) {
      controls.error = String(e);
    }
  }

  onMount(() => {
    void load();
    const off = extensions.onChanged(load);
    return () => off.then((f) => f());
  });
</script>

<h3>Extensions</h3>
<p class="intro">
  Add-ons are Lua scripts written for ReVLC or VLC. You can explore, install and manage them from <strong>Add-ons</strong> in the sidebar, or put
  <code>.lua</code> files in the extensions folder and turn on the ones you trust here.
</p>
<div class="bar">
  {#if !player.active}
    <button class="btn" onclick={() => extensions.openAddons()}><Puzzle size={14} /> Open Add-ons</button>
  {/if}
  <button class="btn" onclick={() => extensions.openFolder().catch((e) => (controls.error = String(e)))}><FolderOpen size={14} /> Open extensions folder</button>
  <button class="btn" onclick={load}><RotateCw size={14} /> Reload</button>
</div>
{#if error}<p class="error" role="alert">{error}</p>{/if}

{#if !listing}
  <p class="empty">Loading…</p>
{:else}
  <h3>Installed</h3>
  {#if !listing.extensions.length}
    <div class="group"><p class="empty">No extensions yet. The folder is <span class="path">{listing.folder}</span></p></div>
  {:else}
    <div class="group">
      {#each listing.extensions as x (x.name)}<AddonRow {x} {controls} />{/each}
    </div>
  {/if}

  {#if listing.failed.length}
    <h3>Couldn't be read</h3>
    <div class="group">
      {#each listing.failed as f (f.file)}
        <div class="failed"><strong>{f.file}</strong><p>{f.error}</p></div>
      {/each}
    </div>
  {/if}

  {#if log.length}
    <h3>Messages</h3>
    <div class="group log">
      {#each log.slice(-100) as line, i (i)}
        <div class="line {line.level}"><span class="who">{line.extension}</span>{line.text}</div>
      {/each}
    </div>
  {/if}
{/if}

<style>
  .intro {
    margin: 0 4px 10px;
    font-size: 13px;
    line-height: 1.5;
    color: var(--muted);
  }
  code {
    font-size: 12px;
  }
  .bar {
    display: flex;
    gap: 8px;
    margin: 0 4px;
  }
  .btn {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    height: 28px;
    padding: 0 12px;
    font-size: 12.5px;
    white-space: nowrap;
  }
  h3 {
    margin: 20px 4px 8px;
    font-size: 12px;
    font-weight: 600;
    color: var(--muted);
  }
  .group {
    border-radius: 12px;
    background: var(--sidebar);
    border: 1px solid var(--border);
  }
  .failed {
    padding: 12px 14px;
    font-size: 13.5px;
  }
  .failed + .failed {
    border-top: 1px solid var(--border);
  }
  .failed strong {
    font-weight: 600;
  }
  .failed p {
    margin: 3px 0 0;
    font-size: 12.5px;
    color: #ff7b72;
    overflow-wrap: anywhere;
  }
  .error {
    margin: 6px 4px 0;
    font-size: 12.5px;
    color: #ff7b72;
  }
  .empty {
    margin: 0;
    padding: 12px 14px;
    font-size: 13px;
    color: var(--muted);
  }
  .path {
    user-select: text;
    word-break: break-all;
  }
  .log {
    max-height: 220px;
    overflow-y: auto;
    padding: 8px 0;
    font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
    font-size: 11.5px;
    user-select: text;
  }
  .line {
    padding: 2px 14px;
    color: var(--muted);
    word-break: break-word;
  }
  .line.warning {
    color: #ffb36b;
  }
  .line.error {
    color: #ff7b72;
  }
  .who {
    margin-right: 8px;
    color: var(--faint);
  }
</style>
