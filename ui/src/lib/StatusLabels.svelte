<script lang="ts">
  import { Moon } from "@lucide/svelte";
  import ActivityPills from "./ActivityPills.svelte";
  import RecordingBadge from "./RecordingBadge.svelte";
  import { jobs } from "./jobs.svelte";
  import { player } from "./player.svelte";
  import { isMac } from "./platform";
  import { ui } from "./ui.svelte";

  // What's going on besides playing: a recording, streams, conversions and
  // the sleep timer. One row at the top right of the player, which its title
  // leaves room for; at the bottom right on the home screen.
  let { player: inPlayer, controlsHidden }: { player: boolean; controlsHidden: boolean } = $props();

  // Minutes left on the sleep timer, refreshed every few seconds.
  let now = $state(Date.now());
  $effect(() => {
    if (player.state.sleepAt === null) return;
    now = Date.now();
    const timer = setInterval(() => (now = Date.now()), 5000);
    return () => clearInterval(timer);
  });
  const sleepLeft = $derived(
    player.state.sleepAt !== null ? `${Math.max(1, Math.ceil((player.state.sleepAt - now) / 60000))} min` : player.state.sleepAfterItem ? "End of item" : null,
  );
  $effect(() => () => (ui.labelsWidth = 0));
</script>

<div class="labels" class:in-player={inPlayer} class:captions={!isMac && !ui.fullscreen} bind:clientWidth={ui.labelsWidth}>
  {#if inPlayer && jobs.recording.on}<RecordingBadge since={jobs.recording.since} />{/if}
  {#if jobs.streams.length || (jobs.list.length && !controlsHidden)}<ActivityPills {controlsHidden} />{/if}
  {#if sleepLeft && inPlayer && !controlsHidden}
    <button class="pill tnum" data-tip="Sleep timer (click to turn off)" aria-label="Sleep timer: {sleepLeft}. Turn off" onclick={() => player.setSleepTimer(null)}><Moon size={13} />{sleepLeft}</button>
  {/if}
</div>

<style>
  .labels {
    position: absolute;
    right: 20px;
    bottom: 16px;
    display: flex;
    gap: 6px;
    z-index: 3;
  }
  /* In the middle of the player's top row. */
  .in-player {
    top: 0;
    right: 14px;
    bottom: auto;
    align-items: center;
    height: var(--top);
  }
  /* Left of the window buttons (120 px wide) in Windows and Linux title bars. */
  .in-player.captions {
    right: 134px;
  }
  .labels :global(.pill) {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    height: calc(24 * var(--u));
    padding: 0 calc(10 * var(--u));
    border-radius: calc(12 * var(--u));
    background: rgb(20 20 22 / 0.8);
    color: var(--muted);
    font-size: calc(12 * var(--u));
    white-space: nowrap;
  }
  .labels :global(.pill:hover) {
    color: var(--text);
  }
  /* The icon and a figure say enough where the title needs the room. */
  @media (max-width: 900px) {
    .in-player :global(.pill .more) {
      display: none;
    }
  }
</style>
