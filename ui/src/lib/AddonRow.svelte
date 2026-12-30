<script lang="ts">
  import { Trash2 } from "@lucide/svelte";
  import AddonAsk from "./AddonAsk.svelte";
  import AddonPower from "./AddonPower.svelte";
  import ExtensionIcon from "./ExtensionIcon.svelte";
  import type { AddonControls } from "./addonControls.svelte";
  import type { ExtensionInfo } from "./extensions.svelte";

  // An installed add-on in a list: the Add-ons page's has an icon and can be
  // uninstalled, the one in Settings can have its permission taken back.
  let { x, controls, icon }: { x: ExtensionInfo; controls: AddonControls; icon?: string } = $props();
  const about = $derived(x.description || x.shortdesc);
</script>

<div class="ext">
  {#if icon}<div class="icon"><ExtensionIcon name={icon} size={18} /></div>{/if}
  <div class="info">
    <div class="name">
      {x.title}
      {#if x.changed}<span class="changed">Changed since you allowed it</span>{/if}
    </div>
    {#if about}<p>{about}</p>{/if}
    <div class="meta">
      {#if x.version}<span>Version {x.version}</span>{/if}
      {#if x.author}<span>{x.author}</span>{/if}
      <span class="file">{x.name}</span>
      {#if !icon && x.allowed}
        <button aria-label="Remove permission from {x.title}" data-tip="ReVLC asks again before it runs" onclick={() => controls.forget(x)}>Remove permission</button>
      {/if}
    </div>
    {#if x.error}<p class="error">{x.error}</p>{/if}
  </div>
  <div class="ctl">
    <AddonPower {x} {controls} />
    {#if icon}
      <button class="trash" aria-label="Uninstall {x.title}" data-tip="Uninstall" onclick={() => controls.question(x, "uninstall")}><Trash2 size={15} /></button>
    {/if}
  </div>
  {#if controls.ask?.name === x.name}{#key controls.ask}<AddonAsk ask={controls.ask} {controls} />{/key}{/if}
</div>

<style>
  .ext {
    display: flex;
    flex-wrap: wrap;
    align-items: flex-start;
    gap: 12px 14px;
    padding: 12px 14px;
  }
  :global(.ext) + .ext {
    border-top: 1px solid var(--border);
  }
  .icon {
    flex: none;
    display: grid;
    place-items: center;
    width: 34px;
    height: 34px;
    border-radius: 9px;
    background: rgb(255 255 255 / 0.06);
    color: var(--muted);
  }
  .info {
    flex: 1;
    min-width: 0;
  }
  .name {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 3px 8px;
    font-size: 13.5px;
    font-weight: 600;
  }
  .changed {
    padding: 1px 7px;
    border-radius: 999px;
    font-size: 11px;
    white-space: nowrap;
    color: #ffb36b;
    background: rgb(255 179 107 / 0.12);
  }
  p {
    margin: 3px 0 0;
    font-size: 12.5px;
    line-height: 1.45;
    color: var(--muted);
  }
  .meta {
    display: flex;
    flex-wrap: wrap;
    margin-top: 4px;
    font-size: 11.5px;
    color: var(--faint);
  }
  .meta > * + *::before {
    content: "·";
    display: inline-block;
    padding: 0 5px;
  }
  .file {
    overflow-wrap: anywhere;
  }
  .meta button {
    display: inline;
    text-align: left;
  }
  .meta button:hover {
    color: var(--text);
  }
  .error {
    color: #ff7b72;
    overflow-wrap: anywhere;
    -webkit-user-select: text;
    user-select: text;
  }
  .ctl {
    flex: none;
    display: flex;
    align-items: center;
    gap: 8px;
    min-height: 34px;
  }
  .trash {
    width: 30px;
    height: 30px;
    border-radius: 7px;
    color: var(--muted);
  }
  .trash:hover {
    background: var(--hover-strong);
    color: #ff8f96;
  }
</style>
