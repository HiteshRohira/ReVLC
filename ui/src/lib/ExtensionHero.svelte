<script lang="ts">
  import { Star } from "@lucide/svelte";
  import ExtensionIcon from "./ExtensionIcon.svelte";
  import { shown, type Hero } from "./shown.svelte";
  import WebPicture from "./WebPicture.svelte";

  // Titles that take turns at the top of a page.
  let { extension, hero }: { extension: string; hero: Hero } = $props();

  let turn = $state(0);
  const at = $derived(turn % Math.max(1, hero.items.length));
  const item = $derived(hero.items[at]);
</script>

{#if item || hero.busy}
<div class="hero">
  {#if item}
    {#key item}
      <div class="back"><WebPicture url={item.picture} /></div>
      <div class="about">
        {#if item.logo}
          <h2 class="logo" aria-label={item.title}><WebPicture url={item.logo}><span class="big">{item.title}</span></WebPicture></h2>
        {:else}<h2 class="big">{item.title}</h2>{/if}
        <p class="facts">
          {#if item.rating}<span class="star"><Star size={12} fill="currentColor" />{item.rating}</span>{/if}
          <span>{item.facts}</span>
        </p>
        <p class="plot">{item.text}</p>
        {#if item.button}
          <div class="btns"><button class="btn pri" onclick={() => shown.call(extension, hero.open, at + 1)}>{#if item.icon}<ExtensionIcon name={item.icon} size={15} />{/if}{item.button}</button></div>
        {/if}
      </div>
    {/key}
    {#if hero.items.length > 1}
      <div class="dots" role="group" aria-label="Featured">
        {#each hero.items as t, i (i)}<button class:on={i === at} aria-label={t.title} aria-pressed={i === at} onclick={() => (turn = i)}></button>{/each}
      </div>
    {/if}
  {/if}
</div>
{/if}

<style>
  .hero {
    position: relative;
    isolation: isolate;
    height: 320px;
    margin-bottom: 24px;
    border-radius: 16px;
    background: #17171a;
    overflow: hidden;
  }
  .back {
    --at: center 25%;
    position: absolute;
    /* The picture keeps to the right, clear of most of the text. */
    inset: 0 0 0 22%;
    z-index: -1;
  }
  .back::after {
    content: "";
    position: absolute;
    inset: 0;
    background: linear-gradient(to right, #17171a, rgb(23 23 26 / 0.72) 28%, rgb(23 23 26 / 0) 62%), linear-gradient(to top, rgb(23 23 26 / 0.75), rgb(23 23 26 / 0) 45%);
  }
  .about {
    display: flex;
    flex-direction: column;
    justify-content: flex-end;
    box-sizing: border-box;
    height: 100%;
    width: min(500px, 74%);
    padding: 26px 28px;
  }
  .about h2 {
    margin: 0 0 12px;
  }
  .about .big {
    font-size: 30px;
    line-height: 1.15;
    font-weight: 750;
    text-wrap: balance;
  }
  .about .logo {
    --fit: contain;
    --at: left bottom;
    position: relative;
    width: 290px;
    max-width: 100%;
    height: 92px;
  }
  .logo .big {
    align-self: end;
    justify-self: start;
  }
  .facts {
    display: flex;
    align-items: center;
    gap: 8px;
    margin: 0 0 8px;
    font-size: 12.5px;
    color: var(--muted);
  }
  .facts span:last-child {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .star {
    display: inline-flex;
    flex: none;
    align-items: center;
    gap: 4px;
    color: var(--text);
    font-weight: 600;
  }
  .star :global(svg) {
    color: #f5c451;
  }
  .plot {
    display: -webkit-box;
    -webkit-box-orient: vertical;
    -webkit-line-clamp: 3;
    line-clamp: 3;
    margin: 0 0 16px;
    font-size: 13px;
    line-height: 1.5;
    color: rgb(235 235 245 / 0.78);
    overflow: hidden;
  }
  .dots {
    position: absolute;
    right: 20px;
    bottom: 14px;
    display: flex;
  }
  .dots button {
    width: 18px;
    height: 24px;
  }
  .dots button::after {
    content: "";
    width: 7px;
    height: 7px;
    border-radius: 50%;
    background: rgb(255 255 255 / 0.35);
  }
  .dots button:hover::after {
    background: rgb(255 255 255 / 0.7);
  }
  .dots button.on::after {
    background: #fff;
  }
</style>
