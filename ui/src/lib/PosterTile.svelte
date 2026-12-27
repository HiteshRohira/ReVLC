<script lang="ts">
  import { Clapperboard, Star } from "@lucide/svelte";
  import { addons, type Title } from "./addons.svelte";
  import AddonPicture from "./AddonPicture.svelte";

  let { title }: { title: Title } = $props();
</script>

<div class="tile">
  <button class="poster" aria-label="{title.name}{title.year ? `, ${title.year}` : ''}" onclick={() => addons.openTitle(title)}>
    <AddonPicture url={title.poster}><span class="none"><Clapperboard size={26} strokeWidth={1.4} />{title.name}</span></AddonPicture>
  </button>
  <div class="n" data-tip={title.name}>{title.name}</div>
  <div class="m">{title.year}{#if title.rating}<span class="r"><Star size={11} fill="currentColor" />{title.rating}</span>{/if}</div>
</div>

<style>
  .tile {
    min-width: 0;
  }
  .poster {
    position: relative;
    isolation: isolate;
    display: block;
    width: 100%;
    aspect-ratio: 2 / 3;
    border-radius: 10px;
    background: #1f1f23;
    overflow: hidden;
    scroll-margin-block: 12px;
  }
  .poster::after {
    content: "";
    position: absolute;
    inset: 0;
    border-radius: inherit;
    box-shadow: inset 0 0 0 1px rgb(255 255 255 / 0.08);
    transition: background 0.15s;
  }
  .poster:hover::after {
    background: rgb(255 255 255 / 0.1);
  }
  .none {
    display: grid;
    justify-items: center;
    gap: 8px;
    padding: 10px;
    color: var(--faint);
    font-size: 12px;
    text-align: center;
    overflow-wrap: anywhere;
  }
  /* A line each, always as tall: the grid counts on it. */
  .n {
    margin-top: 8px;
    font-size: 13px;
    line-height: 18px;
    font-weight: 600;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .m {
    display: flex;
    align-items: center;
    gap: 8px;
    height: 16px;
    margin-top: 1px;
    font-size: 12px;
    line-height: 16px;
    color: var(--muted);
    white-space: nowrap;
  }
  .r {
    display: inline-flex;
    align-items: center;
    gap: 3px;
  }
  .r :global(svg) {
    color: #f5c451;
  }
</style>
