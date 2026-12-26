<script lang="ts">
  import { untrack } from "svelte";
  import { invoke } from "@tauri-apps/api/core";
  import { ChevronLeft, Clapperboard, Star } from "@lucide/svelte";
  import AddonPicture from "./AddonPicture.svelte";
  import { addons, kindOf, type Details, type Place, type Video } from "./addons.svelte";
  import DiscoverSources from "./DiscoverSources.svelte";

  // A film with where to play it from, a series with its episodes, or one episode.
  let { place }: { place: Extract<Place, { at: "title" | "episode" }> } = $props();

  const title = $derived(place.title);
  const episode = $derived(place.at === "episode" ? place.video : null);

  let details = $state.raw<Details | null>(null);
  let loading = $state(true);
  let error = $state<string | null>(null);

  async function load() {
    loading = true;
    error = null;
    try {
      details = await invoke<Details>("addon_details", { kind: title.kind, id: title.id });
    } catch (e) {
      error = String(e);
    } finally {
      loading = false;
    }
  }
  // Made again for each title, so this is once.
  untrack(() => {
    if (place.at === "title") void load();
  });

  /** What the list said until the details come, and wherever they say nothing. */
  const about = $derived({
    ...title,
    ...Object.fromEntries(Object.entries(details ?? {}).filter(([k, v]) => k in title && (Array.isArray(v) ? v.length : v))),
  } as typeof title);

  const videos = $derived(details?.videos ?? []);
  const isSeries = $derived(videos.length > 0 || (title.kind !== "movie" && loading));
  // Specials (season 0) last.
  const seasons = $derived([...new Set(videos.map((v) => v.season))].sort((a, b) => (a || 1e9) - (b || 1e9)));
  const season = $derived(place.at === "title" && place.season !== null && seasons.includes(place.season) ? place.season : (seasons[0] ?? null));
  const episodes = $derived(videos.filter((v) => v.season === season));

  const pick = (s: number | null) => {
    if (place.at === "title") addons.places[addons.places.length - 1] = { ...place, season: s, scroll: addons.place.scroll };
  };
  const date = (iso: string) => {
    const d = new Date(iso);
    return iso && !isNaN(d.getTime()) ? d : null;
  };
  const day = (iso: string) => date(iso)?.toLocaleDateString(undefined, { day: "numeric", month: "short", year: "numeric" }) ?? "";
  const coming = (v: Video) => (date(v.released)?.getTime() ?? 0) > Date.now();

  const two = (n: number) => String(n).padStart(2, "0");
  const code = (v: Video) => (v.season !== null && v.episode !== null ? `S${two(v.season)}E${two(v.episode)}` : "");
  const watching = $derived(episode ? [[title.name, code(episode)].filter(Boolean).join(" "), episode.title].filter(Boolean).join(" · ") : `${title.name}${title.year ? ` (${title.year})` : ""}`);
</script>

<div class="backdrop" aria-hidden="true"><AddonPicture url={about.background} now /></div>
<div class="crumbs"><button onclick={() => addons.back()}><ChevronLeft size={15} />{episode ? title.name : addons.places.at(-2)?.at === "search" ? "Search results" : "Back"}</button></div>

{#if episode}
  <div class="ep-head">
    {#if episode.thumbnail}<div class="still"><AddonPicture url={episode.thumbnail}><Clapperboard size={24} strokeWidth={1.4} /></AddonPicture></div>{/if}
    <div>
      <h2>{episode.title || `Episode ${episode.episode}`}</h2>
      <p class="facts">{[title.name, episode.season !== null && episode.episode !== null ? (episode.season ? `Season ${episode.season}, episode ${episode.episode}` : `Special ${episode.episode}`) : "", day(episode.released)].filter(Boolean).join(" · ")}</p>
      {#if episode.overview}<p class="plot">{episode.overview}</p>{/if}
    </div>
  </div>
  <DiscoverSources kind={title.kind} id={episode.id} name={watching} art={episode.thumbnail || title.background || title.poster} series={title.id} />
{:else}
  <div class="head">
    <div class="poster"><AddonPicture url={about.poster}><Clapperboard size={34} strokeWidth={1.4} /></AddonPicture></div>
    <div class="about">
      {#if about.logo}
        <h2 class="logo" aria-label={about.name}><AddonPicture url={about.logo}><span class="big">{about.name}</span></AddonPicture></h2>
      {:else}<h2 class="big">{about.name}</h2>{/if}
      <p class="facts">
        {#if about.rating}<span class="star"><Star size={13} fill="currentColor" />{about.rating}</span>{/if}
        <span>{[about.year, kindOf(about.kind), details?.runtime].filter(Boolean).join(" · ")}</span>
      </p>
      {#if about.genres.length}<p class="genres">{#each about.genres.slice(0, 5) as g}<span>{g}</span>{/each}</p>{/if}
      <p class="plot">{about.description}</p>
      {#if details?.directors.length}<p class="who"><b>Directed by</b> {details.directors.join(", ")}</p>{/if}
      {#if details?.cast.length}<p class="who"><b>With</b> {details.cast.join(", ")}</p>{/if}
    </div>
  </div>

  {#if error}<p class="note" role="status">{error}.</p>{/if}
  {#if isSeries}
    {#if loading}<p class="note" role="status">Getting the episodes…</p>
    {:else}
      {#if seasons.length > 1}
        <div class="chips" role="group" aria-label="Season">
          {#each seasons as s}<button class="chip" class:on={s === season} aria-pressed={s === season} onclick={() => pick(s)}>{s === null ? "Other" : s === 0 ? "Specials" : `Season ${s}`}</button>{/each}
        </div>
      {:else}<h2>Episodes</h2>{/if}
      <ul class="episodes" aria-label="Episodes">
        {#each episodes as v (v.id)}
          <li>
            <button class="ep" class:coming={coming(v)} onclick={() => addons.go({ at: "episode", title, video: $state.snapshot(v), scroll: 0 })}>
              <span class="still"><AddonPicture url={v.thumbnail}><Clapperboard size={22} strokeWidth={1.4} /></AddonPicture></span>
              <span class="text">
                <span class="t">{v.episode !== null ? `${v.episode}. ` : ""}{v.title || `Episode ${v.episode ?? ""}`}</span>
                {#if v.released}<span class="d">{coming(v) ? "Airs " : ""}{day(v.released)}</span>{/if}
                {#if v.overview}<span class="o">{v.overview}</span>{/if}
              </span>
            </button>
          </li>
        {/each}
      </ul>
    {/if}
  {:else}
    <DiscoverSources kind={title.kind} id={details?.video ?? title.id} name={watching} art={about.background || about.poster} />
  {/if}
{/if}

<style>
  .backdrop {
    --at: center 20%;
    position: absolute;
    inset: 0 0 auto;
    z-index: -1;
    height: 460px;
    opacity: 0.32;
    pointer-events: none;
    -webkit-mask-image: linear-gradient(to bottom, #000 25%, transparent);
    mask-image: linear-gradient(to bottom, #000 25%, transparent);
  }
  .crumbs,
  .head,
  .ep-head {
    position: relative;
  }
  .head {
    display: flex;
    gap: 28px;
    margin-bottom: 28px;
  }
  .poster {
    position: relative;
    flex: none;
    width: 196px;
    aspect-ratio: 2 / 3;
    align-self: flex-start;
    border-radius: 12px;
    background: #1f1f23;
    color: var(--faint);
    box-shadow: 0 12px 34px rgb(0 0 0 / 0.5);
    overflow: hidden;
  }
  .about {
    display: flex;
    flex-direction: column;
    justify-content: center;
    min-width: 0;
    max-width: 720px;
  }
  .about h2 {
    margin: 0 0 12px;
  }
  .big {
    font-size: 30px;
    line-height: 1.15;
    font-weight: 750;
  }
  .about .logo {
    --fit: contain;
    --at: left center;
    position: relative;
    width: 320px;
    max-width: 100%;
    height: 96px;
  }
  .logo .big {
    justify-self: start;
  }
  .facts {
    display: flex;
    align-items: center;
    gap: 10px;
    margin: 0 0 10px;
    font-size: 13px;
    color: var(--muted);
  }
  .star {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    font-weight: 600;
    color: var(--text);
  }
  .star :global(svg) {
    color: #f5c451;
  }
  .genres {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    margin: 0 0 12px;
  }
  .genres span {
    padding: 3px 9px;
    border-radius: 7px;
    background: var(--hover);
    font-size: 12px;
    color: var(--muted);
  }
  .plot {
    margin: 0 0 12px;
    font-size: 13.5px;
    line-height: 1.55;
    color: rgb(235 235 245 / 0.8);
    -webkit-user-select: text;
    user-select: text;
  }
  .who {
    margin: 0 0 4px;
    font-size: 12.5px;
    line-height: 1.5;
    color: var(--muted);
  }
  .who b {
    font-weight: 600;
    color: var(--text);
  }

  .ep-head {
    display: flex;
    gap: 22px;
    margin-bottom: 24px;
  }
  .ep-head > div:last-child {
    min-width: 0;
    max-width: 720px;
    align-self: center;
  }
  .ep-head h2 {
    margin: 0 0 6px;
    font-size: 22px;
  }
  .still {
    position: relative;
    flex: none;
    width: 168px;
    aspect-ratio: 16 / 9;
    border-radius: 9px;
    background: #1f1f23;
    color: var(--faint);
    overflow: hidden;
  }
  .ep-head .still {
    width: 260px;
    align-self: flex-start;
  }
  .episodes {
    margin: 0 -10px;
    padding: 0;
    list-style: none;
  }
  .ep {
    display: flex;
    align-items: center;
    justify-content: flex-start;
    gap: 16px;
    width: 100%;
    padding: 8px 10px;
    border-radius: 12px;
    text-align: left;
  }
  .ep:hover {
    background: var(--hover);
  }
  .text {
    display: flex;
    flex-direction: column;
    gap: 3px;
    min-width: 0;
    max-width: 760px;
  }
  .t {
    font-size: 14px;
    font-weight: 600;
  }
  .d {
    font-size: 12px;
    color: var(--muted);
  }
  .o {
    display: -webkit-box;
    -webkit-box-orient: vertical;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    font-size: 12.5px;
    line-height: 1.45;
    color: var(--muted);
    overflow: hidden;
  }
  .coming .t,
  .coming .still {
    opacity: 0.6;
  }
  @media (max-width: 900px) {
    .head {
      gap: 20px;
    }
    .poster {
      width: 140px;
    }
    .still {
      width: 132px;
    }
    .ep-head .still {
      width: 180px;
    }
  }
</style>
