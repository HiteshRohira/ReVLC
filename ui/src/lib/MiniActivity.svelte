<script lang="ts">
  import { Cast } from "@lucide/svelte";
  import { jobs } from "./jobs.svelte";
  import { leaveMini } from "./mini.svelte";
  import RecordingBadge from "./RecordingBadge.svelte";
  import { ui } from "./ui.svelte";

  // What must not go unnoticed, in the mini player too: a recording and
  // streams others can watch. Between its two top buttons, at any size.
  // Conversions wait for the full window.
  async function showStreams() {
    await leaveMini();
    ui.dialog = "streams";
  }
  const label = $derived(jobs.streaming.length > 1 ? `${jobs.streaming.length} streams` : "Streaming");
</script>

<div class="activity">
  {#if jobs.recordingSince !== null}<RecordingBadge since={jobs.recordingSince} mini />{/if}
  {#if jobs.streaming.length}
    <button class="streams" aria-label={label} data-tip={label} onclick={showStreams}><Cast size={13} /></button>
  {/if}
</div>

<style>
  .activity {
    position: absolute;
    top: 9px;
    left: 50%;
    display: flex;
    gap: 5px;
    transform: translateX(-50%);
    z-index: 3;
  }
  .streams {
    display: grid;
    place-items: center;
    width: 28px;
    height: 22px;
    border-radius: 11px;
    background: rgb(20 20 22 / 0.8);
    color: var(--text);
  }
</style>
