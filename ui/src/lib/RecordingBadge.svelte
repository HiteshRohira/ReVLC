<script lang="ts">
  import { withKey } from "./actions";
  import { jobs } from "./jobs.svelte";
  import { formatTime } from "./player.svelte";

  // Stays while the controls hide: recording is easy to forget. Most videos can only be
  // recorded from their next keyframe, some seconds on: it waits for that.
  let { since, mini = false }: { since: number | null; mini?: boolean } = $props();

  let now = $state(Date.now());
  $effect(() => {
    const timer = setInterval(() => (now = Date.now()), 500);
    return () => clearInterval(timer);
  });
  const time = $derived(since === null ? null : formatTime(Math.max(0, now - since)));
</script>

<button class="badge tnum" class:mini class:waiting={time === null} data-tip={time === null ? "Recording begins in a moment, where the video allows it. Click to stop" : withKey("Stop recording", "record")}
  aria-label={time === null ? "Waiting to record. Stop" : `Recording, ${time}. Stop`} onclick={() => jobs.record()}><span></span>{time === null ? "Waiting…" : `REC ${time}`}</button>

<style>
  .badge {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    height: calc(24 * var(--u));
    padding: 0 calc(10 * var(--u));
    border-radius: calc(12 * var(--u));
    background: rgb(20 20 22 / 0.8);
    color: var(--text);
    font-size: calc(12 * var(--u));
    font-weight: 600;
    white-space: nowrap;
  }
  /* In the mini player's row of them. */
  .mini {
    height: 22px;
    padding: 0 8px;
    font-size: 11px;
  }
  span {
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: #ff453a;
    animation: blink 1.6s ease-in-out infinite;
  }
  .waiting span {
    background: none;
    border: 2px solid #ff453a;
    animation: none;
  }
  @keyframes blink {
    50% {
      opacity: 0.3;
    }
  }
  @media (prefers-reduced-motion: reduce) {
    span {
      animation: none;
    }
  }
</style>
