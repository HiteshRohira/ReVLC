<script lang="ts">
  import Dialog from "./Dialog.svelte";
  import { player } from "./player.svelte";
  import { ui } from "./ui.svelte";

  let url = $state("");
  let input: HTMLInputElement;

  $effect(() => {
    input?.focus();
  });

  /**
   * What to open, or null if it can't be a stream address: one with a
   * scheme (`udp://@:1234` is fine), or a host name with a dot in it (or
   * localhost), taken as https.
   */
  function address(text: string): string | null {
    const value = text.trim();
    if (/\s/.test(value)) return null;
    if (/^[a-z][a-z0-9+.-]*:\/\/\S+$/i.test(value)) return value;
    const host = value.split(/[/?#]/, 1)[0].replace(/:\d+$/, "");
    return /^[^.:]+(\.[^.:]+)+$|^localhost$|^\[[0-9a-f:]+\]$/i.test(host) ? `https://${value}` : null;
  }
  const target = $derived(address(url));

  function submit() {
    if (!target) return;
    player.open([target]);
    ui.dialog = null;
  }
</script>

<Dialog title="Open network stream" text="HTTP(S), HLS, DASH, RTSP, RTMP or UDP." canSubmit={target !== null} onsubmit={submit}>
  <input bind:this={input} bind:value={url} type="text" aria-label="Stream address" placeholder="https://example.com/video.m3u8" spellcheck="false" autocomplete="off" />
</Dialog>
