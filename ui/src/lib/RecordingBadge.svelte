<script lang="ts">
  import { jobs } from "./jobs.svelte";
  import { formatTime } from "./player.svelte";

  // Stays while the controls hide: recording is easy to forget. Its place
  // is under the title, where nothing else is.
  let { since, mini = false }: { since: number; mini?: boolean } = $props();

  let now = $state(Date.now());
  $effect(() => {
    const timer = setInterval(() => (now = Date.now()), 500);
    return () => clearInterval(timer);
  });
  const time = $derived(formatTime(Math.max(0, now - since)));
</script>

<button class="badge tnum" class:mini data-tip="Stop recording (Shift+R)" aria-label="Recording, {time}. Stop" onclick={() => jobs.record()}><span></span>REC {time}</button>

<style>
  .badge {
    position: absolute;
    top: 44px;
    left: 16px;
    display: inline-flex;
    align-items: center;
    gap: 6px;
    height: 24px;
    padding: 0 10px;
    border-radius: 12px;
    background: rgb(20 20 22 / 0.8);
    color: var(--text);
    font-size: 12px;
    font-weight: 600;
    z-index: 3;
  }
  /* In the mini player's row of them. */
  .mini {
    position: static;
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
