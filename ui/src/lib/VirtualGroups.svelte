<script module lang="ts">
  // Remembered so that coming back to the view lays out once.
  let lastWidth = 0;
</script>

<script lang="ts" generics="T">
  // A long run of headed groups (shows, folders) of which only those near
  // the view are in the page. Groups can have any height, worked out by
  // `heightOf` and corrected once they've been drawn.
  import { tick, untrack, type Snippet } from "svelte";

  let {
    items,
    keyOf,
    heightOf,
    threshold = 12,
    children,
  }: {
    items: T[];
    keyOf: (item: T) => string;
    /** A group's height in px, margins and all, in a list `width` px wide. */
    heightOf: (item: T, width: number) => number;
    threshold?: number;
    children: Snippet<[T]>;
  } = $props();

  let hostEl = $state<HTMLElement>();
  let width = $state(lastWidth);
  // The view's edges, relative to the top of this list.
  let top = $state(0);
  let bottom = $state(1200);
  /**
   * Heights that came out different at this width, e.g. a title on two lines,
   * and what was worked out for them: they count until that's different, as
   * when a group gets more in it.
   */
  let drawn = $state.raw(new Map<string, { height: number; estimate: number }>());

  const virtual = $derived(items.length > threshold);
  /** Where each group starts, and last where they all end. */
  const starts = $derived.by(() => {
    const at = new Float64Array(items.length + 1);
    if (virtual)
      items.forEach((item, i) => {
        const estimate = heightOf(item, width || 960);
        const was = drawn.get(keyOf(item));
        at[i + 1] = at[i] + (was?.estimate === estimate ? was.height : estimate);
      });
    return at;
  });
  const total = $derived(starts[items.length]);

  /** The group at `y`, or the nearest one. */
  function groupAt(y: number) {
    let lo = 0;
    let hi = items.length - 1;
    while (lo < hi) {
      const mid = (lo + hi + 1) >> 1;
      if (starts[mid] <= y) lo = mid;
      else hi = mid - 1;
    }
    return lo;
  }

  // A screenful more on both sides, so scrolling doesn't outrun it.
  const spare = $derived(Math.max(600, bottom - top));
  const near = $derived(bottom + spare > 0 && top - spare < total);
  const first = $derived(!virtual || !near ? 0 : groupAt(top - spare));
  const end = $derived(!virtual ? items.length : !near ? 0 : groupAt(bottom + spare) + 1);
  const slice = $derived(virtual ? items.slice(first, end) : items);

  $effect(() => {
    const el = hostEl;
    if (!virtual || !el) return;
    return untrack(() => follow(el));
  });

  function follow(el: HTMLElement) {
    const scrollEl = el.closest(".scroll") as HTMLElement | null;
    if (!scrollEl) return;
    let raf = 0;
    // The group at the top of the view and how far through it the view
    // starts. Another width changes the height of everything above, so this
    // is what gets put back; it stays until the view is scrolled, so
    // resizing back and forth comes back to the same place.
    let anchor: { key: string; through: number } | null = null;
    let restoredAt: number | null = null;

    const viewTop = () => scrollEl.getBoundingClientRect().top - el.getBoundingClientRect().top;

    // On the way in the groups aren't all filled in yet: their heights wait for the next frame.
    const measure = (entering = false) => {
      raf = 0;
      const w = el.clientWidth;
      // Hidden, it has no place to measure; what it showed stays.
      if (!w || !virtual) return;
      const resized = width > 0 && w !== width;
      if (!resized && scrollEl.scrollTop !== restoredAt) {
        restoredAt = null;
        const y = viewTop();
        const i = groupAt(y);
        anchor = y > 0 && y < total ? { key: keyOf(items[i]), through: (y - starts[i]) / (starts[i + 1] - starts[i]) } : null;
      }
      let moved = resized;
      width = w;
      lastWidth = w;
      if (resized || entering) {
        // Nor is what's drawn laid out for a new width yet.
        if (resized) drawn = new Map();
        schedule();
      } else {
        const fixed = new Map(drawn);
        for (let i = 0; i < el.children.length && first + i < items.length; i++) {
          const item = items[first + i];
          const height = el.children[i].getBoundingClientRect().height;
          if (Math.abs(height - (starts[first + i + 1] - starts[first + i])) > 0.5) fixed.set(keyOf(item), { height, estimate: heightOf(item, w) });
        }
        if (fixed.size !== drawn.size || [...fixed].some(([k, d]) => drawn.get(k) !== d)) {
          drawn = fixed;
          moved = true;
        }
      }
      place();
      if (moved && anchor) {
        const { key, through } = anchor;
        const i = items.findIndex((item) => keyOf(item) === key);
        if (i < 0) return;
        const want = starts[i] + through * (starts[i + 1] - starts[i]);
        // The range drawn is the one around where the view is about to be.
        bottom += want - top;
        top = want;
        tick().then(() => {
          scrollEl.scrollTop = Math.round(scrollEl.scrollTop + want - viewTop());
          restoredAt = scrollEl.scrollTop;
        });
      }
    };

    const place = () => {
      top = viewTop();
      bottom = top + scrollEl.clientHeight;
    };

    const schedule = () => {
      if (!raf) raf = requestAnimationFrame(() => measure());
    };

    measure(true);
    const ro = new ResizeObserver(schedule);
    ro.observe(el);
    ro.observe(scrollEl);
    scrollEl.addEventListener("scroll", schedule, { passive: true });
    return () => {
      if (raf) cancelAnimationFrame(raf);
      ro.disconnect();
      scrollEl.removeEventListener("scroll", schedule);
    };
  }
</script>

<div
  class="vgroups"
  bind:this={hostEl}
  style:padding-top={virtual && first ? `${starts[first]}px` : undefined}
  style:padding-bottom={virtual ? `${total - (near ? starts[end] : 0)}px` : undefined}
>
  {#each slice as item (keyOf(item))}
    <div class="group">{@render children(item)}</div>
  {/each}
</div>

<style>
  /* Margins stay inside, so the heights add up. */
  .group {
    display: flow-root;
  }
</style>
