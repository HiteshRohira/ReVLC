<script lang="ts" module>
  import { ChevronDown, ChevronUp, Clapperboard, Compass, Film, Globe, Info, Layers, Link, ListPlus, Music, Play, Puzzle, RefreshCw, Search, Settings2, Star, Trash2, TriangleAlert, type LucideIcon } from "@lucide/svelte";

  /** The icons an extension can name (docs/extensions.md lists them). */
  const ICONS: Record<string, LucideIcon> = {
    compass: Compass, down: ChevronDown, film: Film, globe: Globe, info: Info, layers: Layers, link: Link, movie: Clapperboard, music: Music, play: Play,
    puzzle: Puzzle, queue: ListPlus, refresh: RefreshCw, search: Search, settings: Settings2, star: Star, trash: Trash2, up: ChevronUp, warning: TriangleAlert,
  };
</script>

<script lang="ts">
  let { name, size = 16 }: { name: string; size?: number } = $props();
  const Icon = $derived(Object.hasOwn(ICONS, name) ? ICONS[name] : Puzzle);
</script>

<Icon {size} strokeWidth={size > 20 ? 1.4 : 2} fill={name === "play" ? "currentColor" : "none"} />
