<script lang="ts">
  import { onMount } from "svelte";
  import { ChevronDown, ChevronRight, ChevronUp, Puzzle, RotateCw, Settings2, Trash2 } from "@lucide/svelte";
  import AddonPicture from "./AddonPicture.svelte";
  import { addons, kindName, type Addon } from "./addons.svelte";

  let address = $state("");
  let adding = $state(false);
  let refreshing = $state(false);
  let error = $state<string | null>(null);
  let removing = $state<string | null>(null);

  const reach = (load: () => Promise<unknown>) => {
    refreshing = true;
    load()
      .catch((e) => (error = String(e)))
      .finally(() => (refreshing = false));
  };
  onMount(() => reach(() => addons.load()));

  async function add(e: SubmitEvent) {
    e.preventDefault();
    if (adding || !address.trim()) return;
    adding = true;
    error = null;
    try {
      await addons.add(address);
      address = "";
    } catch (e) {
      error = String(e);
    } finally {
      adding = false;
    }
  }

  const list = $derived(addons.list ?? []);
  const about = (a: Addon) => [a.offers.join(", "), a.version && `version ${a.version}`, a.host].filter(Boolean).join(" · ");
  const from = (id: string) => list.find((a) => a.id === id)?.name ?? "";
</script>

<h3>Add-ons (Experimental)</h3>
<p class="intro">Experimental add-on system, still evolving. Add-ons fill <strong>Discover</strong> with movies and series, and find where to play them from. Compatible manifest add-ons (Stremio add-on protocol) work here. An add-on sees what you search for and open; its address can hold your keys, so ReVLC never shows it.</p>
<form onsubmit={add}>
  <input type="password" bind:value={address} placeholder="Paste a manifest address: https://…/manifest.json" aria-label="Add-on's manifest address" autocomplete="off" />
  <button class="btn primary" disabled={adding || !address.trim()}>{adding ? "Adding…" : "Add"}</button>
  <button class="btn" type="button" disabled={refreshing || !list.length} onclick={() => reach(addons.refresh)}><RotateCw size={14} />{refreshing ? "Refreshing…" : "Refresh"}</button>
</form>
{#if error}<p class="error" role="alert">{error}</p>{/if}

{#if list.length}
  <div class="group">
    {#each list as a, i (a.id)}
      <div class="item" class:off={!a.enabled}>
        <div class="logo"><AddonPicture url={a.logo}><Puzzle size={18} /></AddonPicture></div>
        <div class="info">
          <div class="name">{a.name}</div>
          <small>{about(a)}</small>
          {#if a.problem && a.enabled}<small class="wrong">{a.problem}</small>{/if}
          {#if removing === a.id}
            <div class="sure" role="alertdialog" aria-label="Remove {a.name}?">
              <span>Remove it? You'd need its address to add it again.</span>
              <button class="btn" onclick={() => (removing = null)}>Cancel</button>
              <button class="btn danger" onclick={() => { removing = null; void addons.remove(a.id); }}>Remove</button>
            </div>
          {/if}
        </div>
        {#if a.configurable}<button class="ic" aria-label="Set up {a.name} on its page" data-tip="Set up on its page" onclick={() => addons.configure(a.id)}><Settings2 size={15} /></button>{/if}
        <button class="ic" aria-label="Move {a.name} up" data-tip="Move up: details come from the first that has them" disabled={i === 0} onclick={() => addons.move(a.id, true)}><ChevronUp size={16} /></button>
        <button class="ic" aria-label="Move {a.name} down" disabled={i === list.length - 1} onclick={() => addons.move(a.id, false)}><ChevronDown size={16} /></button>
        <button class="ic" aria-label="Remove {a.name}" data-tip="Remove" onclick={() => (removing = removing === a.id ? null : a.id)}><Trash2 size={15} /></button>
        <button class="switch" class:on={a.enabled} role="switch" aria-checked={a.enabled} aria-label="Use {a.name}" onclick={() => addons.enable(a.id, !a.enabled)}></button>
      </div>
    {/each}
  </div>

  {#if addons.allRows.length}
    <details>
      <summary><ChevronRight size={15} />Rows on Discover<span>{addons.rows.length} of {addons.allRows.length} shown</span></summary>
      <div class="group">
        {#each addons.allRows as c, i (c.key)}
          <div class="item slim" class:off={c.hidden}>
            <div class="info"><span class="row-name">{c.name}</span><small>{kindName(c.kind)} · {from(c.addon)}</small></div>
            <button class="ic" aria-label="Move {c.name} ({kindName(c.kind)}) up" disabled={i === 0} onclick={() => addons.moveRow(c.key, true)}><ChevronUp size={16} /></button>
            <button class="ic" aria-label="Move {c.name} ({kindName(c.kind)}) down" disabled={i === addons.allRows.length - 1} onclick={() => addons.moveRow(c.key, false)}><ChevronDown size={16} /></button>
            <button class="switch" class:on={!c.hidden} role="switch" aria-checked={!c.hidden} aria-label="Show {c.name} ({kindName(c.kind)})" onclick={() => addons.showRow(c.key, c.hidden)}></button>
          </div>
        {/each}
      </div>
    </details>
  {/if}
{/if}

<style>
  h3 {
    margin: 18px 4px 6px;
    font-size: 12px;
    font-weight: 600;
    color: var(--muted);
  }
  .intro {
    margin: 0 4px 10px;
    font-size: 13px;
    line-height: 1.5;
    color: var(--muted);
  }
  form {
    display: flex;
    gap: 8px;
    margin: 0 4px 12px;
  }
  input {
    flex: 1;
    min-width: 0;
    box-sizing: border-box;
    height: 30px;
    padding: 0 11px;
    border-radius: 8px;
    border: 1px solid var(--border);
    background: rgb(0 0 0 / 0.3);
    color: var(--text);
    font: inherit;
    font-size: 12.5px;
    outline: none;
  }
  input:focus {
    border-color: var(--acc);
  }
  .btn {
    height: 30px;
    padding: 0 12px;
    font-size: 12.5px;
    white-space: nowrap;
  }
  .error {
    margin: 0 4px 12px;
    font-size: 12.5px;
    color: #ff7b72;
  }
  .group {
    border-radius: 12px;
    background: var(--sidebar);
    border: 1px solid var(--border);
  }
  .item {
    display: flex;
    align-items: center;
    gap: 4px;
    padding: 11px 14px;
  }
  .item.slim {
    padding: 7px 14px;
  }
  .item + .item {
    border-top: 1px solid var(--border);
  }
  .logo {
    --fit: contain;
    position: relative;
    flex: none;
    width: 34px;
    height: 34px;
    margin-right: 8px;
    border-radius: 9px;
    background: var(--hover);
    color: var(--muted);
    overflow: hidden;
  }
  .info {
    flex: 1;
    min-width: 0;
  }
  .name {
    font-size: 13.5px;
    font-weight: 600;
  }
  .row-name {
    font-size: 13px;
  }
  small {
    display: block;
    margin-top: 2px;
    font-size: 11.5px;
    color: var(--faint);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  small.wrong {
    color: #ff8f96;
  }
  .off .logo,
  .off .name,
  .off .row-name {
    opacity: 0.55;
  }
  .ic {
    flex: none;
    width: 28px;
    height: 28px;
    border-radius: 7px;
    color: var(--muted);
  }
  .ic:hover:not(:disabled) {
    background: var(--hover-strong);
    color: var(--text);
  }
  .sure {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 8px;
    margin-top: 8px;
    font-size: 12.5px;
    color: var(--muted);
  }
  .sure span {
    margin-right: auto;
  }
  .sure .btn {
    height: 26px;
  }
  .btn.danger {
    background: rgb(190 40 52);
    color: #fff;
  }
  .switch {
    position: relative;
    flex: none;
    width: 38px;
    height: 22px;
    margin-left: 8px;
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
  details {
    margin-top: 12px;
  }
  summary {
    display: flex;
    align-items: center;
    margin: 0 4px 8px;
    padding: 4px 0;
    font-size: 13px;
    font-weight: 600;
    cursor: default;
  }
  summary :global(svg) {
    flex: none;
    margin-right: 6px;
    color: var(--muted);
    transition: transform 0.15s;
  }
  details[open] summary :global(svg) {
    transform: rotate(90deg);
  }
  summary span {
    margin-left: auto;
    font-size: 12px;
    font-weight: 400;
    color: var(--muted);
  }
</style>
