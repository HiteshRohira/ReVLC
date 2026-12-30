<script lang="ts">
  import ExtensionIcon from "./ExtensionIcon.svelte";
  import { player } from "./player.svelte";
  import { shown, type Button } from "./shown.svelte";

  // A button of an extension's. `icon`: only its icon shows.
  let { extension, button, icon = false, class: cls = "btn", confirm }: { extension: string; button: Button; icon?: boolean; class?: string; confirm?: () => void } = $props();

  async function press() {
    if (button.confirm && confirm) return confirm();
    if (!button.copy) return shown.call(extension, button.pressed);
    try {
      await navigator.clipboard.writeText(button.copy);
      player.notify("info", "Copied");
    } catch {
      player.notify("error", "Couldn't copy it");
    }
  }
</script>

<button class={cls} disabled={button.disabled} aria-label={icon ? button.tip || button.title : undefined} data-tip={button.tip || (icon && button.title) || undefined} onclick={press}>
  {#if button.icon}<ExtensionIcon name={button.icon} size={icon ? 16 : 15} />{/if}{#if !icon}{button.title}{/if}
</button>
