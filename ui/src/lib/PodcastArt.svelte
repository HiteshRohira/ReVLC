<script lang="ts">
  import { Podcast } from "@lucide/svelte";
  import { thumbUrl } from "./player.svelte";
  import { artworkFile } from "./podcasts.svelte";

  let { url, size = 40 }: { url: string; size?: number } = $props();

  let file = $state<string | null>(null);

  $effect(() => {
    let gone = false;
    file = null;
    if (url) artworkFile(url).then((path) => !gone && (file = path));
    return () => (gone = true);
  });
</script>

{#if file}<img src={thumbUrl(file)} alt="" decoding="async" draggable="false" />{:else}<Podcast {size} strokeWidth={1.4} />{/if}
