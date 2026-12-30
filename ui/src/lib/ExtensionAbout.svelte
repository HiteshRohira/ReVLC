<script lang="ts">
  import { Clapperboard, Star } from "@lucide/svelte";
  import type { About } from "./shown.svelte";
  import WebPicture from "./WebPicture.svelte";

  // What a page is about: a film or a series, or with a wide picture, an episode.
  let { about }: { about: About } = $props();
</script>

<div class="head" class:wide={about.wide}>
  {#if !about.wide}<div class="poster"><WebPicture url={about.picture}><Clapperboard size={34} strokeWidth={1.4} /></WebPicture></div>
  {:else if about.picture}<div class="still"><WebPicture url={about.picture}><Clapperboard size={24} strokeWidth={1.4} /></WebPicture></div>{/if}
  <div class="about">
    {#if about.logo}
      <h2 class="logo" aria-label={about.title}><WebPicture url={about.logo}><span class="big">{about.title}</span></WebPicture></h2>
    {:else}<h2 class="big">{about.title}</h2>{/if}
    {#if about.rating || about.facts}
      <p class="facts">
        {#if about.rating}<span class="star"><Star size={13} fill="currentColor" />{about.rating}</span>{/if}
        <span>{about.facts}</span>
      </p>
    {/if}
    {#if about.tags.length}<p class="tags">{#each about.tags as tag}<span>{tag}</span>{/each}</p>{/if}
    {#if about.text}<p class="plot">{about.text}</p>{/if}
    {#each about.lines as line}<p class="who"><b>{line.label}</b> {line.text}</p>{/each}
  </div>
</div>

<style>
  .head {
    display: flex;
    gap: 28px;
    margin-bottom: 28px;
  }
  .poster {
    position: relative;
    flex: none;
    width: 196px;
    aspect-ratio: 2 / 3;
    align-self: flex-start;
    border-radius: 12px;
    background: #1f1f23;
    color: var(--faint);
    box-shadow: 0 12px 34px rgb(0 0 0 / 0.5);
    overflow: hidden;
  }
  .about {
    display: flex;
    flex-direction: column;
    justify-content: center;
    min-width: 0;
    max-width: 720px;
  }
  .about h2 {
    margin: 0 0 12px;
    overflow-wrap: anywhere;
  }
  .big {
    font-size: 30px;
    line-height: 1.15;
    font-weight: 750;
  }
  .about .logo {
    --fit: contain;
    --at: left center;
    position: relative;
    width: 320px;
    max-width: 100%;
    height: 96px;
  }
  .logo .big {
    justify-self: start;
  }
  .facts {
    display: flex;
    align-items: center;
    gap: 10px;
    margin: 0 0 10px;
    font-size: 13px;
    color: var(--muted);
  }
  .star {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    font-weight: 600;
    color: var(--text);
  }
  .star :global(svg) {
    color: #f5c451;
  }
  .tags {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    margin: 0 0 12px;
  }
  .tags span {
    padding: 3px 9px;
    border-radius: 7px;
    background: var(--hover);
    font-size: 12px;
    color: var(--muted);
  }
  .plot {
    margin: 0 0 12px;
    font-size: 13.5px;
    line-height: 1.55;
    color: rgb(235 235 245 / 0.8);
    -webkit-user-select: text;
    user-select: text;
  }
  .who {
    margin: 0 0 4px;
    font-size: 12.5px;
    line-height: 1.5;
    color: var(--muted);
  }
  .who b {
    font-weight: 600;
    color: var(--text);
  }
  .still {
    position: relative;
    flex: none;
    width: 168px;
    aspect-ratio: 16 / 9;
    border-radius: 9px;
    background: #1f1f23;
    color: var(--faint);
    overflow: hidden;
  }
  .wide {
    gap: 22px;
    margin-bottom: 24px;
  }
  .wide .still {
    width: 260px;
    align-self: flex-start;
  }
  .wide h2 {
    margin: 0 0 6px;
    font-size: 22px;
  }
  @media (max-width: 900px) {
    .head {
      gap: 20px;
    }
    .poster {
      width: 140px;
    }
    .wide .still {
      width: 180px;
    }
  }
</style>
