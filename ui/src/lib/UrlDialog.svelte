<script lang="ts">
  import { open as openDialog } from "@tauri-apps/plugin-dialog";
  import { ChevronRight } from "@lucide/svelte";
  import Dialog from "./Dialog.svelte";
  import { player } from "./player.svelte";
  import { settings } from "./settings.svelte";
  import { ui } from "./ui.svelte";

  let url = $state("");
  let input: HTMLInputElement;
  // A file picked with "Choose file…", to open with options.
  let file = $state<string | null>(null);

  // VLC's "Show more options".
  let more = $state(false);
  let caching = $state("");
  let start = $state("");
  let stop = $state("");
  let slave = $state("");
  let extra = $state("");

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
    if (value && value === file) return value;
    // A path, which Windows copies with quotes around it.
    const path = value.replace(/^"(.*)"$/, "$1");
    if (more && /^(\/|[a-z]:[\\/]|\\\\)./i.test(path)) return path;
    if (/\s/.test(value)) return null;
    if (/^[a-z][a-z0-9+.-]*:\/\/\S+$/i.test(value)) return value;
    const host = value.split(/[/?#]/, 1)[0].replace(/:\d+$/, "");
    return /^[^.:]+(\.[^.:]+)+$|^localhost$|^\[[0-9a-f:]+\]$/i.test(host) ? `https://${value}` : null;
  }
  const target = $derived(address(url));

  /** Seconds in "90", "1:30" or "1:02:03.5"; NaN for anything else. */
  function seconds(text: string): number {
    if (!/^\d+(:\d{1,2}){0,2}(\.\d+)?$/.test(text.trim())) return NaN;
    return text.trim().split(":").reduce((total, part) => total * 60 + Number(part), 0);
  }
  const badTime = (text: string) => text.trim() !== "" && Number.isNaN(seconds(text));
  const problem = $derived(
    !more ? "" :
    badTime(start) || badTime(stop) ? "Write times like 1:30 or 90." :
    start.trim() && stop.trim() && seconds(stop) <= seconds(start) ? "The stop time has to be after the start time." :
    caching.trim() && !/^\d{1,5}$/.test(caching.trim()) ? "Write caching in milliseconds, up to 60000." :
    extra.trim() && !/^(:|--)/.test(extra.trim()) ? "Options start with a colon, like :network-caching=3000." : "",
  );
  const options = $derived.by(() => {
    if (!more) return "";
    const out: string[] = [];
    // One value for whatever it's read from, as VLC's own Caching box sets.
    if (caching.trim()) for (const kind of ["file", "live", "disc", "network"]) out.push(`:${kind}-caching=${Math.min(60000, Number(caching))}`);
    if (start.trim()) out.push(`:start-time=${seconds(start)}`);
    if (stop.trim()) out.push(`:stop-time=${seconds(stop)}`);
    return [...out, extra.trim()].filter(Boolean).join(" ");
  });

  // Apart from the options: a path can hold anything.
  const along = $derived(more ? slave.trim().replace(/^"(.*)"$/, "$1") : "");

  async function choose() {
    const picked = await openDialog({ multiple: false, title: "Open file" });
    if (typeof picked === "string") url = file = picked;
  }
  async function chooseSlave() {
    const picked = await openDialog({ multiple: false, title: "Play another file along" });
    if (typeof picked === "string") slave = picked;
  }

  async function submit() {
    if (!target || problem) return;
    // Stays open if the options are refused, to correct them.
    if (options || along ? await player.openWithOptions([target], options, along || null) : (player.open([target]), true)) ui.dialog = null;
  }
</script>

<Dialog title={more ? "Open with options" : "Open network stream"} text="HTTP(S), HLS, DASH, RTSP, RTMP or UDP{more ? ", or a file" : ""}." canSubmit={target !== null && !problem} onsubmit={submit}>
  <div class="with">
    <input bind:this={input} bind:value={url} type="text" aria-label={more ? "Address or file" : "Stream address"} placeholder="https://example.com/video.m3u8" spellcheck="false" autocomplete="off" />
    {#if more}<button type="button" class="btn" onclick={choose}>Choose file…</button>{/if}
  </div>
  <button type="button" class="more" aria-expanded={more} onclick={() => (more = !more)}><ChevronRight size={15} />More options</button>
  {#if more}
    <div class="grid">
      <div><label for="open-start">Start at</label><input id="open-start" type="text" placeholder="0:00" bind:value={start} autocomplete="off" /></div>
      <div><label for="open-stop">Stop at</label><input id="open-stop" type="text" placeholder="End" bind:value={stop} autocomplete="off" /></div>
      <div><label for="open-caching">Caching (ms)</label><input id="open-caching" type="text" inputmode="numeric" placeholder={String(settings.value?.networkCaching ?? 1000)} bind:value={caching} autocomplete="off" /></div>
    </div>
    <label for="open-slave">Play another file along, such as a separate sound track</label>
    <div class="with">
      <input id="open-slave" type="text" placeholder="File or address" bind:value={slave} spellcheck="false" autocomplete="off" />
      <button type="button" class="btn" aria-label="Choose the file to play along" onclick={chooseSlave}>Choose…</button>
    </div>
    <label for="open-extra">Advanced options</label>
    <input id="open-extra" type="text" placeholder=":network-caching=3000 :no-audio" bind:value={extra} spellcheck="false" autocomplete="off" />
    {#if problem}<p class="problem" role="alert">{problem}</p>{/if}
  {/if}
</Dialog>

<style>
  .with {
    display: flex;
    gap: 8px;
  }
  .with input {
    flex: 1;
    min-width: 0;
  }
  .with .btn {
    height: auto;
    flex-shrink: 0;
  }
  .more {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    margin-top: 12px;
    font-size: 13px;
    color: var(--muted);
  }
  .more:hover {
    color: var(--text);
  }
  .more[aria-expanded="true"] :global(svg) {
    transform: rotate(90deg);
  }
  .grid {
    display: grid;
    grid-template-columns: repeat(3, 1fr);
    gap: 12px;
  }
  .problem {
    margin: 12px 0 0;
    font-size: 12.5px;
    color: #ff7b72;
  }
</style>
