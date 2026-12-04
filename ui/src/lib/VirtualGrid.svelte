<script lang="ts" generics="T">
  import { onMount, type Snippet } from "svelte";

  let {
    items,
    keyOf,
    minWidth = 200,
    gapX = 16,
    gapY = 20,
    aspectRatio = 16 / 9,
    captionHeight = 46,
    threshold = 24,
    children,
  }: {
    items: T[];
    keyOf: (item: T) => string;
    minWidth?: number;
    gapX?: number;
    gapY?: number;
    aspectRatio?: number;
    captionHeight?: number;
    threshold?: number;
    children: Snippet<[T, number]>;
  } = $props();

  let hostEl = $state<HTMLElement>();
  let width = $state(0);
  let visibleTop = $state(0);
  let visibleBottom = $state(1200);

  const virtual = $derived(items.length > threshold);
  const cols = $derived(width > 0 ? Math.max(1, Math.floor((width + gapX) / (minWidth + gapX))) : 4);
  const rowHeight = $derived.by(() => {
    const w = width > 0 ? width : cols * minWidth + (cols - 1) * gapX;
    const tileW = (w - gapX * (cols - 1)) / cols;
    return tileW / aspectRatio + captionHeight + gapY;
  });
  const totalRows = $derived(Math.ceil(items.length / cols));
  const startRow = $derived(virtual ? Math.max(0, Math.floor(visibleTop / rowHeight) - 2) : 0);
  const endRow = $derived(virtual ? Math.min(totalRows, Math.ceil(Math.max(rowHeight * 4, visibleBottom) / rowHeight) + 3) : totalRows);
  const startIndex = $derived(startRow * cols);
  const slice = $derived(virtual ? items.slice(startIndex, endRow * cols) : items);
  const padTop = $derived(virtual ? startRow * rowHeight : 0);
  const padBottom = $derived(virtual ? Math.max(0, (totalRows - endRow) * rowHeight) : 0);

  onMount(() => {
    const el = hostEl;
    if (!el) return;
    const scrollEl = el.closest(".scroll") as HTMLElement | null;
    let raf = 0;

    const measure = () => {
      raf = 0;
      const w = el.clientWidth;
      if (w > 0) width = w;
      if (!scrollEl) return;
      const hostRect = el.getBoundingClientRect();
      const scrollRect = scrollEl.getBoundingClientRect();
      visibleTop = Math.max(0, scrollRect.top - hostRect.top);
      visibleBottom = Math.max(0, scrollRect.bottom - hostRect.top);
    };

    const schedule = () => {
      if (!raf) raf = requestAnimationFrame(measure);
    };

    measure();
    const ro = new ResizeObserver(schedule);
    ro.observe(el);
    if (scrollEl) {
      ro.observe(scrollEl);
      scrollEl.addEventListener("scroll", schedule, { passive: true });
    }
    return () => {
      if (raf) cancelAnimationFrame(raf);
      ro.disconnect();
      scrollEl?.removeEventListener("scroll", schedule);
    };
  });
</script>

<div
  class="vgrid"
  bind:this={hostEl}
  style:grid-template-columns={virtual && width > 0 ? `repeat(${cols}, minmax(0, 1fr))` : `repeat(auto-fill, minmax(${minWidth}px, 1fr))`}
  style:gap="{gapY}px {gapX}px"
  style:padding-top={padTop ? `${padTop}px` : undefined}
  style:padding-bottom={padBottom ? `${padBottom}px` : undefined}
>
  {#each slice as item, i (keyOf(item))}
    {@render children(item, startIndex + i)}
  {/each}
</div>

<style>
  .vgrid {
    display: grid;
    margin-bottom: 30px;
  }
</style>
