<script lang="ts" generics="T">
  import { onMount, type Snippet } from "svelte";

  let {
    items,
    keyOf,
    rowHeight = 38,
    threshold = 40,
    ariaLabel,
    children,
  }: {
    items: T[];
    keyOf: (item: T) => string;
    rowHeight?: number;
    threshold?: number;
    ariaLabel?: string;
    children: Snippet<[T, number]>;
  } = $props();

  let listEl = $state<HTMLElement>();
  // Signed offsets of the scroll viewport relative to this list's top edge.
  let visibleTop = $state(0);
  let visibleBottom = $state(1000);

  const virtual = $derived(items.length > threshold);
  const totalHeight = $derived(items.length * rowHeight);
  const range = $derived.by(() => {
    if (!virtual) return { start: 0, end: items.length };
    const overscanPx = rowHeight * 10;
    if (visibleBottom < -overscanPx || visibleTop > totalHeight + overscanPx) {
      return { start: 0, end: 0 };
    }
    const start = Math.min(items.length, Math.max(0, Math.floor(visibleTop / rowHeight) - 8));
    const end = Math.min(items.length, Math.max(start, Math.ceil(Math.max(0, visibleBottom) / rowHeight) + 10));
    return { start, end };
  });
  const slice = $derived(virtual ? items.slice(range.start, range.end) : items);
  const padTop = $derived(virtual ? range.start * rowHeight : 0);
  const padBottom = $derived(virtual ? Math.max(0, (items.length - range.end) * rowHeight) : 0);

  onMount(() => {
    const el = listEl;
    if (!el) return;
    const scrollEl = el.closest(".scroll") as HTMLElement | null;
    let raf = 0;

    const measure = () => {
      raf = 0;
      if (!scrollEl) return;
      const hostRect = el.getBoundingClientRect();
      const scrollRect = scrollEl.getBoundingClientRect();
      visibleTop = scrollRect.top - hostRect.top;
      visibleBottom = scrollRect.bottom - hostRect.top;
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

<ol
  class="rows"
  bind:this={listEl}
  aria-label={ariaLabel}
  style:padding-top={padTop ? `${padTop}px` : undefined}
  style:padding-bottom={padBottom ? `${padBottom}px` : undefined}
>
  {#each slice as item, i (keyOf(item))}
    {@render children(item, range.start + i)}
  {/each}
</ol>
