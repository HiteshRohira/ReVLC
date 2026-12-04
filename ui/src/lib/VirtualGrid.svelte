<script lang="ts" generics="T">
  import { onMount, tick, type Snippet } from "svelte";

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
  // Signed offsets of the scroll viewport relative to this grid's top edge.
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
  const totalHeight = $derived(totalRows * rowHeight);
  const range = $derived.by(() => {
    if (!virtual) return { startRow: 0, endRow: totalRows };
    const overscanPx = rowHeight * 3;
    // Grid is completely outside the viewport (scrolled far above or below):
    // render no tiles while holding the exact grid height so scroll position
    // and content below remain completely stable.
    if (visibleBottom < -overscanPx || visibleTop > totalHeight + overscanPx) {
      return { startRow: 0, endRow: 0 };
    }
    const startRow = Math.min(totalRows, Math.max(0, Math.floor(visibleTop / rowHeight) - 2));
    const endRow = Math.min(totalRows, Math.max(startRow, Math.ceil(Math.max(0, visibleBottom) / rowHeight) + 3));
    return { startRow, endRow };
  });
  const startIndex = $derived(range.startRow * cols);
  const slice = $derived(virtual ? items.slice(startIndex, range.endRow * cols) : items);
  const padTop = $derived(virtual ? range.startRow * rowHeight : 0);
  const padBottom = $derived(virtual ? Math.max(0, (totalRows - range.endRow) * rowHeight) : 0);

  onMount(() => {
    const el = hostEl;
    if (!el) return;
    const scrollEl = el.closest(".scroll") as HTMLElement | null;
    let raf = 0;

    // Where the top of the view is in this grid: the item at the start of
    // that row, and how far down the row.
    const viewTop = () => (scrollEl ? scrollEl.getBoundingClientRect().top - el.getBoundingClientRect().top : 0);

    const measure = () => {
      raf = 0;
      const w = el.clientWidth;
      // A new width reflows the rows (more or fewer columns, taller or
      // shorter tiles), which would leave the same pixel offset on other
      // items. Keep the item at the top of the view there instead.
      let anchor: { index: number; frac: number } | null = null;
      if (scrollEl && w > 0 && width > 0 && w !== width) {
        const top = viewTop();
        if (top > 0 && top < totalHeight) {
          const row = Math.floor(top / rowHeight);
          anchor = { index: row * cols, frac: top / rowHeight - row };
        }
      }
      if (w > 0) width = w;
      if (!scrollEl) return;
      const hostRect = el.getBoundingClientRect();
      const scrollRect = scrollEl.getBoundingClientRect();
      visibleTop = scrollRect.top - hostRect.top;
      visibleBottom = scrollRect.bottom - hostRect.top;
      if (anchor) {
        const { index, frac } = anchor;
        // Once the grids have laid out at the new width.
        tick().then(() =>
          requestAnimationFrame(() => {
            const want = (Math.floor(index / cols) + frac) * rowHeight;
            scrollEl.scrollTop += want - viewTop();
          }),
        );
      }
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
