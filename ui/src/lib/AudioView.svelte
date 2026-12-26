<script lang="ts">
  import { Music2 } from "@lucide/svelte";
  import { nowCard } from "./nowCard.svelte";
  import { player, thumbUrl } from "./player.svelte";

  // What the player shows for music, podcasts and radio: the cover, what it
  // is, and bars that move while it plays. (They follow no sound: libVLC only
  // tells of that through its own visualisations.)
  const card = nowCard();

  /** Each bar's height at its tallest, how long it takes, and where it starts. */
  const BARS = Array.from({ length: 31 }, (_, i) => {
    const middle = 1 - Math.abs(i - 15) / 15;
    const odd = Math.abs(Math.sin(i * 12.9898) * 43758.5453) % 1;
    return { height: 0.25 + 0.5 * middle + 0.25 * odd, time: 0.9 + odd * 0.8, from: -((i * 0.37) % 1.7) };
  });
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
  <div class="bars" class:still={!player.playing} aria-hidden="true">
    {#each BARS as b}<i style="--h: {b.height}; animation-duration: {b.time}s; animation-delay: {b.from}s"></i>{/each}
  </div>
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
    height: calc(100% * var(--h));
    border-radius: 2px;
    background: rgb(255 255 255 / 0.75);
    animation: beat 1s ease-in-out infinite alternate;
    transition: opacity 0.3s;
  }
  .bars.still i {
    animation-play-state: paused;
    opacity: 0.45;
  }
  @keyframes beat {
    0% {
      transform: scaleY(0.18);
    }
    35% {
      transform: scaleY(0.75);
    }
    60% {
      transform: scaleY(0.4);
    }
    100% {
      transform: scaleY(1);
    }
  }
  @media (prefers-reduced-motion: reduce) {
    .bars i {
      animation: none;
    }
  }
</style>
