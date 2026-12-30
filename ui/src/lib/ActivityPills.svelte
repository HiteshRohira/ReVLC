<script lang="ts">
  import { Cast, Check, RefreshCw, TriangleAlert } from "@lucide/svelte";
  import { jobs } from "./jobs.svelte";
  import { ui } from "./ui.svelte";

  // What ReVLC is doing besides playing, in the window's corner. Each opens
  // the dialog about it. Streams stay while the controls hide: others can
  // watch, and nothing else says so once playback stops.
  let { controlsHidden }: { controlsHidden: boolean } = $props();
  const failed = $derived(jobs.unseen.some((j) => j.state === "failed"));
  const failedStreams = $derived(jobs.streams.filter((s) => s.state === "failed").length);
  const percent = $derived(jobs.running?.progress != null ? ` ${Math.floor(jobs.running.progress * 100)}%` : "");
    const more = $derived(jobs.waiting ? ` · ${jobs.waiting} waiting` : "");
</script>

<!-- One pill for all of them: in a small window there's no room for two next to the menus. -->
{#if jobs.streaming.length || (failedStreams && !controlsHidden)}
  <button class="pill" data-tip={failedStreams ? "Show streams. Not all of them work" : "Show streams"} onclick={() => (ui.dialog = "streams")}>
    {#if failedStreams}<TriangleAlert size={13} />{:else}<Cast size={13} />{/if}{jobs.streaming.length > 1 ? `${jobs.streaming.length} streams` : jobs.streaming.length ? "Streaming" : failedStreams > 1 ? `${failedStreams} streams failed` : "Stream failed"}
  </button>
{/if}
{#if controlsHidden}<!-- Only streams. -->
{:else if jobs.running || jobs.waiting}
  <button class="pill tnum" data-tip="Show conversions" onclick={() => (ui.dialog = "jobs")}><RefreshCw size={13} />Converting{percent}{more}</button>
{:else if jobs.unseen.length}
  <button class="pill" data-tip="Show conversions" onclick={() => (ui.dialog = "jobs")}>
    {#if failed}<TriangleAlert size={13} />Conversion failed{:else}<Check size={13} />Converted{/if}
  </button>
{/if}

<style>
  .pill {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    height: 22px;
    padding: 0 9px;
    border-radius: 11px;
    background: rgb(20 20 22 / 0.8);
    color: var(--muted);
    font-size: 12px;
  }
  .pill:hover {
    color: var(--text);
  }
</style>
