<script module lang="ts">
  // Remember last measured container width so switching views doesn't double-layout from cols=4 -> cols=N.
  let lastWidth = 0;
</script>

<script lang="ts" generics="T">
  import { tick, untrack, type Snippet } from "svelte";

  let {
    items,
    keyOf,
    minWidth = 200,
    gapX = 16,
    gapY = 20,
    aspectRatio = 16 / 9,
    captionHeight = 45,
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
  let width = $state(lastWidth);
  // Signed offsets of the scroll viewport relative to this grid's top edge.
  let visibleTop = $state(0);
  let visibleBottom = $state(1200);
  // Caption height read from the rendered rows; the prop is only a first guess.
  let measuredCaption = $state<number | null>(null);
  const caption = $derived(measuredCaption ?? captionHeight);

  const virtual = $derived(items.length > threshold);
  const cols = $derived(width > 0 ? Math.max(1, Math.floor((width + gapX) / (minWidth + gapX))) : 4);
  const rowHeight = $derived.by(() => {
    const w = width > 0 ? width : cols * minWidth + (cols - 1) * gapX;
    const tileW = (w - gapX * (cols - 1)) / cols;
    return tileW / aspectRatio + caption + gapY;
  });
  const totalRows = $derived(Math.ceil(items.length / cols));
  const totalHeight = $derived(totalRows * rowHeight);
  const offscreen = $derived(virtual && (visibleBottom < -(rowHeight * 2) || visibleTop > totalHeight + rowHeight * 2));
  const startRow = $derived(!virtual || offscreen ? 0 : Math.min(totalRows, Math.max(0, Math.floor(visibleTop / rowHeight) - 1)));
  const endRow = $derived(
    !virtual ? totalRows : offscreen ? 0 : Math.min(totalRows, Math.max(startRow, Math.ceil(Math.max(0, visibleBottom) / rowHeight) + 2)),
  );
  const startIndex = $derived(startRow * cols);
  const slice = $derived(virtual ? items.slice(startIndex, endRow * cols) : items);
  const padTop = $derived(virtual ? startRow * rowHeight : 0);
  // With no row drawn, the gap below the last one goes too, as in a drawn grid.
  const padBottom = $derived(virtual ? Math.max(0, (totalRows - endRow) * rowHeight - (endRow > startRow ? 0 : gapY)) : 0);

  // Small grids show everything, so they have nothing to follow.
  $effect(() => {
    const el = hostEl;
    if (!virtual || !el) return;
    // What it measures mustn't start it over, which would lose the anchor.
    return untrack(() => follow(el));
  });

  function follow(el: HTMLElement) {
    const scrollEl = el.closest(".scroll") as HTMLElement | null;
    let raf = 0;

    // Where the top of the view is in this grid.
    const viewTop = () => (scrollEl ? scrollEl.getBoundingClientRect().top - el.getBoundingClientRect().top : 0);

    // The first item fully in view and how far below the top of the view its
    // row starts, as of the last settled layout. A new width reflows the rows
    // (more or fewer columns, taller or shorter tiles), so the old pixel
    // offset would show other items; this is what gets put back instead. It
    // is not read while a resize is being settled, when the layout is half
    // updated, nor after one until the view is scrolled, so that resizing
    // back and forth always comes back to the same place.
    let anchor: { index: number; offset: number } | null = null;
    let restoring = 0;
    let restoredAt: number | null = null;

    const readCaption = () => {
      const kids = el.children;
      if (kids.length < 2) return;
      const first = kids[0].getBoundingClientRect();
      for (let i = 1; i < kids.length; i++) {
        const r = kids[i].getBoundingClientRect();
        if (r.top > first.top + 1) {
          const c = r.top - first.top - gapY - first.width / aspectRatio;
          if (c > 0 && Math.abs(c - caption) > 0.25) measuredCaption = c;
          return;
        }
      }
    };

    const measure = () => {
      raf = 0;
      const w = el.clientWidth;
      // Hidden, it has no place to measure; what it showed stays.
      if (!virtual || !w) return;
      const resized = width > 0 && w !== width;
      if (!resized && !restoring) readCaption();
      width = w;
      lastWidth = w;
      if (!scrollEl) return;
      const hostRect = el.getBoundingClientRect();
      const scrollRect = scrollEl.getBoundingClientRect();
      const top = scrollRect.top - hostRect.top;
      visibleTop = top;
      visibleBottom = scrollRect.bottom - hostRect.top;
      if (resized && anchor) {
        const { index, offset } = anchor;
        const token = ++restoring;
        // Once the grids have laid out at the new width.
        tick().then(() =>
          requestAnimationFrame(() => {
            if (token !== restoring) return;
            const want = Math.floor(index / cols) * rowHeight - offset;
            scrollEl.scrollTop = Math.round(scrollEl.scrollTop + want - viewTop());
            restoredAt = scrollEl.scrollTop;
            restoring = 0;
          }),
        );
      } else if (!resized && !restoring && scrollEl.scrollTop !== restoredAt) {
        restoredAt = null;
        if (top > 0 && top < totalHeight) {
          // The first row that starts in view, or the last one if none does.
          const row = Math.min(Math.ceil(top / rowHeight - 0.001), totalRows - 1);
          anchor = { index: row * cols, offset: row * rowHeight - top };
        } else {
          anchor = null;
        }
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
  }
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
