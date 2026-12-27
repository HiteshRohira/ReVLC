<script lang="ts">
  import { invoke } from "@tauri-apps/api/core";
  import { Music2 } from "@lucide/svelte";
  import { nowCard } from "./nowCard.svelte";
  import { player, thumbUrl } from "./player.svelte";

  // What the player shows for music, podcasts and radio: the cover, what it
  // is, and bars that follow what's heard: low sounds in the middle, high
  // ones at the ends, and flat when it's silent or paused.
  const card = nowCard();

  const BANDS = 16;
  const BARS = Array.from({ length: BANDS * 2 - 1 }, (_, i) => Math.abs(i - (BANDS - 1)));
  /** How often to ask for what's next. libVLC has a third of a second ready, or more. */
  const EVERY = 120;
  /** Without news for this long, it's silent. */
  const OLD = 150;

  /** False when this libVLC can't tell what's heard: then no bars. */
  let known = $state(true);
  let bars = $state<HTMLDivElement>();
  /** What's heard, and when (by the page's clock). */
  let queue: { due: number; bands: number[] }[] = [];
  const levels = new Float32Array(BANDS);
  const playing = $derived(player.playing);
  const reducedMotion = typeof window !== "undefined" && window.matchMedia?.("(prefers-reduced-motion: reduce)").matches;
  let pausedAt: number | null = null;
  let drawing = 0;

  $effect(() => {
    if (reducedMotion) return;
    if (!playing) {
      pausedAt = performance.now();
      return;
    }
    // What libVLC had ready is heard later by as long as it was paused.
    if (pausedAt !== null) {
      const paused = performance.now() - pausedAt;
      for (const q of queue) q.due += paused;
      pausedAt = null;
    }
    let gone = false;
    let asking = false;
    const ask = async () => {
      if (asking || document.hidden) return;
      asking = true;
      const next = await invoke<{ wait: number; bands: number[] }[] | null>("player_sound").catch(() => null);
      asking = false;
      if (gone) return;
      // Not there yet while it opens, so it's asked for again.
      known = next !== null || player.state.time < 3000;
      if (!next?.length) return;
      const now = performance.now();
      const first = now + next[0].wait;
      // After a seek, what was ready isn't heard any more.
      queue = queue.filter((q) => q.due < first);
      for (const n of next) queue.push({ due: now + n.wait, bands: n.bands });
      drawing ||= requestAnimationFrame(draw);
    };
    ask();
    const timer = setInterval(ask, EVERY);
    return () => {
      gone = true;
      clearInterval(timer);
    };
  });
  $effect(() => () => cancelAnimationFrame(drawing));

  let last = 0;
  let heard: { due: number; bands: number[] } | null = null;
  function draw(now: number) {
    const passed = Math.min(100, now - last);
    last = now;
    if (pausedAt === null) while (queue.length && queue[0].due <= now) heard = queue.shift()!;
    const bands = heard && pausedAt === null && now - heard.due < OLD ? heard.bands : null;
    let moving = queue.length > 0 && pausedAt === null;
    // Up at once, and down more slowly, so it's not all flicker.
    for (let k = 0; k < BANDS; k++) {
      const to = (bands?.[k] ?? 0) / 100;
      levels[k] += (to - levels[k]) * (1 - Math.exp(-passed / (to > levels[k] ? 25 : 90)));
      if (levels[k] > 0.004) moving = true;
      else levels[k] = 0;
    }
    if (bars) for (const [i, k] of BARS.entries()) (bars.children[i] as HTMLElement).style.transform = `scaleY(${0.08 + 0.92 * levels[k] * (1 - 0.35 * (k / BANDS))})`;
    drawing = moving ? requestAnimationFrame(draw) : 0;
  }
</script>

<div class="playing">
  {#if card.cover}<img class="glow" src={thumbUrl(card.cover)} alt="" draggable="false" />{/if}
  <div class="cover" class:none={!card.cover}>
    {#if card.cover}<img src={thumbUrl(card.cover)} alt="" draggable="false" onerror={card.coverFailed} />{:else}<Music2 size={64} strokeWidth={1.3} />{/if}
  </div>
  <div class="names">
    <h1>{card.title}</h1>
    {#if card.artist}<p>{card.artist}</p>{/if}
  </div>
  {#if known}<div class="bars" class:still={!playing} aria-hidden="true" bind:this={bars}>{#each BARS as _}<i></i>{/each}</div>{/if}
</div>

<style>
  .playing {
    position: absolute;
    inset: 0;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: clamp(12px, 3vh, 24px);
    padding: 56px 24px 110px;
    overflow: hidden;
  }
  .glow {
    position: absolute;
    inset: -12%;
    z-index: -1;
    width: 124%;
    height: 124%;
    object-fit: cover;
    opacity: 0.38;
    filter: blur(70px) saturate(1.3);
  }
  .cover {
    display: grid;
    place-items: center;
    width: min(320px, 42vh, 60vw);
    aspect-ratio: 1;
    flex: none;
    border-radius: 18px;
    overflow: hidden;
    box-shadow: 0 24px 60px rgb(0 0 0 / 0.5);
  }
  .cover img {
    width: 100%;
    height: 100%;
    object-fit: cover;
  }
  .cover.none {
    width: min(220px, 32vh, 50vw);
    color: var(--muted);
    background: linear-gradient(145deg, #2b2b31, #1a1a1e);
  }
  .names {
    max-width: min(640px, 86%);
    text-align: center;
  }
  h1 {
    display: -webkit-box;
    -webkit-box-orient: vertical;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    margin: 0;
    font-size: 21px;
    line-height: 1.3;
    font-weight: 700;
    color: var(--text);
    text-wrap: balance;
    overflow: hidden;
  }
  p {
    margin: 5px 0 0;
    font-size: 14px;
    color: rgb(235 235 245 / 0.65);
  }
  .bars {
    display: flex;
    align-items: center;
    gap: 4px;
    height: clamp(24px, 7vh, 48px);
    flex: none;
  }
  .bars i {
    width: 4px;
    height: 100%;
    border-radius: 2px;
    background: rgb(255 255 255 / 0.75);
    transform: scaleY(0.08);
    transition: opacity 0.3s;
  }
  .bars.still i {
    opacity: 0.45;
  }
  @media (prefers-reduced-motion: reduce) {
    .bars i {
      transform: scaleY(0.08) !important;
    }
  }
</style>
