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
  let visibleTop = $state(0);
  let visibleBottom = $state(1000);

  const virtual = $derived(items.length > threshold);
  const start = $derived(virtual ? Math.max(0, Math.floor(visibleTop / rowHeight) - 8) : 0);
  const end = $derived(virtual ? Math.min(items.length, Math.ceil(Math.max(rowHeight * 20, visibleBottom) / rowHeight) + 10) : items.length);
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

<ol
  class="rows"
  bind:this={listEl}
  aria-label={ariaLabel}
  style:padding-top={padTop ? `${padTop}px` : undefined}
  style:padding-bottom={padBottom ? `${padBottom}px` : undefined}
>
  {#each slice as item, i (keyOf(item))}
    {@render children(item, start + i)}
  {/each}
</ol>
