<script lang="ts">
  import { Play } from "@lucide/svelte";
  import type { AddonControls } from "./addonControls.svelte";
  import type { ExtensionInfo } from "./extensions.svelte";

  // An installed add-on's one control: its switch, or Run for one that runs
  // each time it's chosen. Not `disabled` while it works, which would lose
  // the focus.
  let { x, controls }: { x: ExtensionInfo; controls: AddonControls } = $props();
  const on = $derived(controls.isOn(x));
  const busy = $derived(controls.isBusy(x.name));
</script>

{#if x.trigger}
  <button class="btn run" aria-label="Run {x.title}" aria-disabled={busy} onclick={() => controls.run(x)}><Play size={13} />Run</button>
{:else}
  <button class="switch" class:on role="switch" aria-checked={on} aria-label={x.title} aria-disabled={busy} data-tip={on ? "Turn off" : "Turn on"}
    onclick={() => controls.toggle(x)}></button>
{/if}

<style>
  .run {
    flex: none;
    height: 28px;
    padding: 0 11px;
    gap: 6px;
    font-size: 12px;
  }
  .switch {
    position: relative;
    flex: none;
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
  [aria-disabled="true"] {
    opacity: 0.6;
  }
</style>
