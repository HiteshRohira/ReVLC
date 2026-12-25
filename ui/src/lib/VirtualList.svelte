<script lang="ts" generics="T">
  import { onMount, type Snippet } from "svelte";

  let {
    items,
    keyOf,
    rowHeight,
    threshold = 40,
    ariaLabel,
    children,
  }: {
    items: T[];
    keyOf: (item: T, index: number) => string;
    /** From one row to the next, in px. Without it, it is read from the first rows, which must all be alike. */
    rowHeight?: number;
    threshold?: number;
    ariaLabel?: string;
    children: Snippet<[T, number]>;
  } = $props();

  let listEl = $state<HTMLElement>();
  // Signed offsets of the scroll viewport relative to this list's top edge.
  let visibleTop = $state(0);
  let visibleBottom = $state(1000);

  let measured = $state(38);
  const pitch = $derived(rowHeight ?? measured);

  const virtual = $derived(items.length > threshold);
  const totalHeight = $derived(items.length * pitch);
  const offscreen = $derived(virtual && (visibleBottom < -(pitch * 6) || visibleTop > totalHeight + pitch * 6));
  const start = $derived(!virtual || offscreen ? 0 : Math.min(items.length, Math.max(0, Math.floor(visibleTop / pitch) - 4)));
  const end = $derived(
    !virtual ? items.length : offscreen ? 0 : Math.min(items.length, Math.max(start, Math.ceil(Math.max(0, visibleBottom) / pitch) + 5)),
  );
  const slice = $derived(virtual ? items.slice(start, end) : items);
  const padTop = $derived(virtual ? start * pitch : 0);
  const padBottom = $derived(virtual ? Math.max(0, (items.length - end) * pitch) : 0);

  onMount(() => {
    const el = listEl;
    if (!el) return;
    const scrollEl = el.closest(".scroll") as HTMLElement | null;
    let raf = 0;

    const measure = () => {
      raf = 0;
      if (!scrollEl || !virtual) return;
      if (rowHeight === undefined && el.children.length > 1) {
        const d = el.children[1].getBoundingClientRect().top - el.children[0].getBoundingClientRect().top;
        if (d > 0 && Math.abs(d - measured) > 0.05) measured = d;
      }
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
  {#each slice as item, i (keyOf(item, start + i))}
    {@render children(item, start + i)}
  {/each}
</ol>
