<script lang="ts" generics="T">
  import { onMount, type Snippet } from "svelte";

  let {
    items,
    keyOf,
    rowHeight: given,
    threshold = 40,
    ariaLabel,
    children,
  }: {
    items: T[];
    keyOf: (item: T, index: number) => string;
    /** From one row to the next, in px. Left out, Page gives each `.row` the default height. */
    rowHeight?: number;
    threshold?: number;
    ariaLabel?: string;
    children: Snippet<[T, number]>;
  } = $props();

  const rowHeight = $derived(given ?? 35);
  let listEl = $state<HTMLElement>();
  // Signed offsets of the scroll viewport relative to this list's top edge.
  let visibleTop = $state(0);
  let visibleBottom = $state(1000);

  const virtual = $derived(items.length > threshold);
  const totalHeight = $derived(items.length * rowHeight);
  const offscreen = $derived(virtual && (visibleBottom < -(rowHeight * 6) || visibleTop > totalHeight + rowHeight * 6));
  const start = $derived(!virtual || offscreen ? 0 : Math.min(items.length, Math.max(0, Math.floor(visibleTop / rowHeight) - 4)));
  const end = $derived(
    !virtual ? items.length : offscreen ? 0 : Math.min(items.length, Math.max(start, Math.ceil(Math.max(0, visibleBottom) / rowHeight) + 5)),
  );
  const slice = $derived(virtual ? items.slice(start, end) : items);
  const padTop = $derived(virtual ? start * rowHeight : 0);
  const padBottom = $derived(virtual ? Math.max(0, (items.length - end) * rowHeight) : 0);

  onMount(() => {
    const el = listEl;
    if (!el) return;
    const scrollEl = el.closest(".scroll") as HTMLElement | null;
    let raf = 0;

    const measure = () => {
      raf = 0;
      // Hidden, it has no place to measure; what it showed stays.
      if (!scrollEl || !virtual || !el.clientWidth) return;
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
  class:even={given === undefined}
  bind:this={listEl}
  aria-label={ariaLabel}
  style:padding-top={padTop ? `${padTop}px` : undefined}
  style:padding-bottom={padBottom ? `${padBottom}px` : undefined}
>
  {#each slice as item, i (keyOf(item, start + i))}
    {@render children(item, start + i)}
  {/each}
</ol>
