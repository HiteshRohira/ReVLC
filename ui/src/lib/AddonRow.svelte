<script lang="ts">
  import { ChevronRight } from "@lucide/svelte";
  import AddonMenu from "./AddonMenu.svelte";
  import AddonPower from "./AddonPower.svelte";
  import type { AddonControls } from "./addonControls.svelte";
  import ExtensionIcon from "./ExtensionIcon.svelte";
  import type { ExtensionInfo } from "./extensions.svelte";
  import { player } from "./player.svelte";
  import { pageKey, shown } from "./shown.svelte";
  import { ui } from "./ui.svelte";

  // An installed add-on: what it is, its switch, and what's left to set up.
  let { x, controls }: { x: ExtensionInfo; controls: AddonControls } = $props();

  const item = $derived(controls.itemOf(x.name));
  const about = $derived((controls.isOurs(x) && item?.description) || x.shortdesc || x.description);
  // Its page, which the player covers while something plays.
  const page = $derived(player.active ? undefined : shown.pages.find((p) => p.extension === x.name));

  function openPage() {
    if (!page) return;
    ui.settingsOpen = false;
    ui.homeView = pageKey(page);
  }
</script>

<div class="ext">
  <div class="icon"><ExtensionIcon name={controls.iconOf(x.name)} size={20} /></div>
  <div class="info">
    <div class="name">
      {x.title}
      {#if x.changed}<span class="changed">Changed since you allowed it</span>{/if}
    </div>
    {#if about}<p>{about}</p>{/if}
    {#if x.error}<p class="error">{x.error}</p>{/if}
  </div>
  <div class="ctl">
    {#if item?.updateAvailable && item.available}
      <button class="btn small pri" aria-label="Update {x.title}" disabled={controls.isBusy(x.name)} onclick={() => controls.askToGet(item)}>Update</button>
    {/if}
    <AddonPower {x} {controls} />
    <AddonMenu {x} {controls} />
  </div>
  {#if x.setup && x.active}
    <div class="next">
      <ChevronRight size={15} />
      <span>One more step: {x.setup.replace(/\.$/, "")}.</span>
      {#if page}<button class="btn small" aria-label="Set up {x.title}" onclick={openPage}>Set up</button>{/if}
    </div>
  {/if}
</div>

<style>
  .ext {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 10px 14px;
    padding: 12px 14px;
  }
  :global(.ext) + .ext {
    border-top: 1px solid var(--border);
  }
  .icon {
    flex: none;
    display: grid;
    place-items: center;
    width: 40px;
    height: 40px;
    border-radius: 10px;
    background: var(--acc-soft);
    color: var(--acc);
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
    gap: 10px;
  }
  .btn.small {
    height: 28px;
    padding: 0 13px;
    font-size: 12px;
  }
  .next {
    display: flex;
    align-items: center;
    gap: 10px;
    width: 100%;
    margin: 2px -14px -12px;
    padding: 9px 14px;
    border-top: 1px solid var(--border);
    font-size: 12.5px;
    line-height: 1.4;
    color: var(--muted);
  }
  .next :global(svg) {
    flex: none;
  }
  .next span {
    flex: 1;
    min-width: 0;
    overflow-wrap: anywhere;
  }
</style>
