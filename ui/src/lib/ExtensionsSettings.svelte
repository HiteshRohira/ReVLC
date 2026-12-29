<script lang="ts">
  import { onMount } from "svelte";
  import { FolderOpen, Puzzle, RotateCw, TriangleAlert } from "@lucide/svelte";
  import { extensions, type ExtensionInfo, type Listing, type LogLine } from "./extensions.svelte";
  import { player } from "./player.svelte";

  let listing = $state<Listing | null>(null);
  let log = $state<LogLine[]>([]);
  let error = $state<string | null>(null);
  // The extension waiting for the user to confirm allowing it, as the user
  // was shown it: if the file changes meanwhile, that version isn't allowed.
  let confirming = $state<{ name: string; hash: string } | null>(null);
  let busy = $state(false);

  async function load() {
    try {
      [listing, log] = await Promise.all([extensions.list(), extensions.log()]);
    } catch (e) {
      error = String(e);
    }
  }

  async function act(work: () => Promise<unknown>) {
    busy = true;
    error = null;
    try {
      await work();
    } catch (e) {
      error = String(e);
    } finally {
      busy = false;
      load();
    }
  }

  function toggleAllowed(x: ExtensionInfo) {
    if (x.allowed) act(() => extensions.allow(x.name, false));
    else confirming = { name: x.name, hash: x.hash };
  }

  function allow(name: string, hash: string) {
    confirming = null;
    act(() => extensions.allow(name, true, hash));
  }

  const byline = (x: ExtensionInfo) => [x.version && `Version ${x.version}`, x.author].filter(Boolean).join(" · ");

  onMount(() => {
    load();
    const off = extensions.onChanged(load);
    return () => off.then((f) => f());
  });
</script>

<h3>Extensions</h3>
<p class="intro">
  Add-ons are Lua scripts written for ReVLC or VLC. You can explore, install and manage them from <strong>Add-ons</strong> in the sidebar, or put
  <code>.lua</code> files in the extensions folder and allow the ones you trust here.
</p>
<div class="bar">
  {#if !player.active}
    <button class="btn" onclick={() => extensions.openAddons()}><Puzzle size={14} /> Open Add-ons</button>
  {/if}
  <button class="btn" onclick={() => extensions.openFolder().catch((e) => (error = String(e)))}><FolderOpen size={14} /> Open extensions folder</button>
  <button class="btn" disabled={busy} onclick={load}><RotateCw size={14} /> Reload</button>
</div>
{#if error}<p class="error" role="alert">{error}</p>{/if}

{#if !listing}
  <p class="muted">Loading…</p>
{:else}
  <h3>Installed</h3>
  {#if !listing.extensions.length}
    <div class="group"><p class="empty">No extensions yet. The folder is <span class="path">{listing.folder}</span></p></div>
  {:else}
    <div class="group">
      {#each listing.extensions as x (x.name)}
        <div class="ext">
          <div class="info">
            <div class="name">
              {x.title}
              {#if x.active}<span class="badge on">On</span>{/if}
              {#if x.changed}<span class="badge warn">Changed since you allowed it</span>{/if}
            </div>
            {#if byline(x)}<small>{byline(x)}</small>{/if}
            {#if x.description || x.shortdesc}<p class="desc">{x.description || x.shortdesc}</p>{/if}
            <small class="file">{x.name}{x.trigger ? " · runs each time you choose it" : ""}</small>
            {#if x.error}<p class="error">{x.error}</p>{/if}
            {#if confirming?.name === x.name}
              {@const shown = confirming}
              <div class="confirm" role="alertdialog" aria-label="Allow {x.title}?">
                <TriangleAlert size={16} />
                <div>
                  <p>
                    An extension runs with your permissions: it can read and change your files, start programs and use the network. Only allow
                    extensions from people you trust. If the file changes, ReVLC asks again.
                  </p>
                  <div class="buttons">
                    <button class="btn" onclick={() => (confirming = null)}>Cancel</button>
                    <button class="btn primary" onclick={() => allow(shown.name, shown.hash)}>Allow {x.title}</button>
                  </div>
                </div>
              </div>
            {/if}
          </div>
          <div class="ctl">
            <!-- One that is on stays possible to turn off, though its file changed. -->
            {#if (x.allowed || x.active) && !x.trigger}
              <button class="btn" disabled={busy} onclick={() => act(() => extensions.setActive(x.name, !x.active))}>{x.active ? "Turn off" : "Turn on"}</button>
            {/if}
            <button class="switch" class:on={x.allowed} role="switch" aria-checked={x.allowed} aria-label="Allow {x.title}" disabled={busy}
              onclick={() => toggleAllowed(x)}></button>
          </div>
        </div>
      {/each}
    </div>
  {/if}

  {#if listing.failed.length}
    <h3>Couldn't be read</h3>
    <div class="group">
      {#each listing.failed as f (f.file)}
        <div class="ext"><div class="info"><div class="name">{f.file}</div><p class="error">{f.error}</p></div></div>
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
  .ext {
    display: flex;
    align-items: flex-start;
    gap: 16px;
    padding: 12px 14px;
  }
  .ext + .ext {
    border-top: 1px solid var(--border);
  }
  .info {
    flex: 1;
    min-width: 0;
  }
  .name {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
    font-size: 13.5px;
    font-weight: 600;
  }
  small {
    display: block;
    margin-top: 2px;
    font-size: 11.5px;
    color: var(--faint);
  }
  .desc {
    margin: 6px 0 0;
    font-size: 12.5px;
    color: var(--muted);
    line-height: 1.45;
  }
  .badge {
    padding: 1px 7px;
    border-radius: 999px;
    font-size: 11px;
    font-weight: 600;
  }
  .badge.on {
    background: var(--acc-soft);
  }
  .badge.warn {
    color: #ffb36b;
    background: rgb(255 179 107 / 0.12);
  }
  .ctl {
    display: flex;
    align-items: center;
    gap: 10px;
    flex-shrink: 0;
  }
  .switch {
    position: relative;
    width: 38px;
    height: 22px;
    border-radius: 11px;
    background: rgb(255 255 255 / 0.18);
    transition: background 0.15s;
  }
  .switch::after {
    content: "";
    position: absolute;
    left: 2px;
    top: 2px;
    width: 18px;
    height: 18px;
    border-radius: 50%;
    background: #fff;
    box-shadow: 0 1px 2px rgb(0 0 0 / 0.4);
    transition: transform 0.15s;
  }
  .switch.on {
    background: var(--acc);
  }
  .switch.on::after {
    transform: translateX(16px);
    background: var(--on-acc);
  }
  .confirm {
    display: flex;
    gap: 10px;
    margin-top: 10px;
    padding: 10px 12px;
    border-radius: 10px;
    background: rgb(255 179 107 / 0.08);
    border: 1px solid rgb(255 179 107 / 0.25);
    color: #ffcf9e;
  }
  .confirm p {
    margin: 0 0 10px;
    font-size: 12.5px;
    line-height: 1.45;
    color: var(--text);
  }
  .buttons {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
  }
  .error {
    margin: 6px 4px 0;
    font-size: 12.5px;
    color: #ff7b72;
  }
  .empty,
  .muted {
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
