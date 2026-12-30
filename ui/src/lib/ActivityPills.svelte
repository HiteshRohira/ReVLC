<script lang="ts">
  import { Cast, Check, RefreshCw, TriangleAlert } from "@lucide/svelte";
  import { jobs } from "./jobs.svelte";
  import { ui } from "./ui.svelte";

  // What ReVLC is doing besides playing, in the window's corner. Each opens
  // the dialog about it. Streams stay while the controls hide: others can
  // watch, and nothing else says so once playback stops.
  let { controlsHidden }: { controlsHidden: boolean } = $props();
  const failed = $derived(jobs.unseen.some((j) => j.state === "failed"));
  const streams = $derived(jobs.streaming.length > 1 ? `${jobs.streaming.length} streams` : "Streaming");
  const percent = $derived(jobs.running?.progress != null ? ` ${Math.floor(jobs.running.progress * 100)}%` : "");
  const more = $derived(jobs.waiting ? ` · ${jobs.waiting} waiting` : "");
</script>

{#if jobs.streaming.length}
  <button class="pill" data-tip="Show streams" aria-label={streams} onclick={() => (ui.dialog = "streams")}><Cast size={13} />{#if jobs.streaming.length > 1}{jobs.streaming.length}<span class="more">streams</span>{:else}<span class="more">Streaming</span>{/if}</button>
{/if}
{#if controlsHidden}<!-- Only streams. -->
{:else if jobs.running || jobs.waiting}
  <button class="pill tnum" data-tip="Show conversions" aria-label="Converting{percent}{more}" onclick={() => (ui.dialog = "jobs")}><RefreshCw size={13} /><span class="more">Converting</span>{percent.trim()}<span class="more">{more}</span></button>
{:else if jobs.unseen.length}
  <button class="pill" data-tip="Show conversions" aria-label={failed ? "Conversion failed" : "Converted"} onclick={() => (ui.dialog = "jobs")}>
    {#if failed}<TriangleAlert size={13} /><span class="more">Conversion failed</span>{:else}<Check size={13} /><span class="more">Converted</span>{/if}
  </button>
{/if}
