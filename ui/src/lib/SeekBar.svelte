<script lang="ts">
  import { untrack } from "svelte";
  import { prefersReducedMotion } from "svelte/motion";
  import { fly } from "svelte/transition";
  import { player, formatTime, chapterAt, genericChapter, thumbUrl } from "./player.svelte";
  import { blurActiveElement } from "./focusTrap";
  import { kept } from "./kept.svelte";
  import { settings } from "./settings.svelte";
  import { ui } from "./ui.svelte";

  const s = $derived(player.state);
  const length = $derived(s.length);
  const enabled = $derived(player.active && s.seekable && length > 0);

  // Make preview frames once there's a seekable video to take them from (not
  // for music and podcasts, which have no picture): for the selected video track, so picking another restarts them.
  // A string, so unrelated changes don't restart them.
  const wantFrames = $derived(
    player.current && enabled && player.hasPicture && settings.value?.seekbarPreview !== false
      ? `${player.current.uri}\n${player.tracks.videoCurrent}`
      : null,
  );
  /** Mirrors `scrub::previewable_url` in the Rust core, which has the final say. */
  function previewable(want: string) {
    const uri = want.slice(0, want.lastIndexOf("\n"));
    const m = /^([a-z][a-z0-9+.-]*):\/\/([^?#]*)/i.exec(uri);
    if (!m) return !uri.includes("://");
    const path = m[2].toLowerCase();
    return ["http", "https"].includes(m[1].toLowerCase()) && !/\.(m3u8?|mpd)$/.test(path);
  }
  /** Whether this video gets previews: "pending" until the player says, so the hover box can show it's coming. */
  let previews = $state<"pending" | "on" | "off">("off");
  let triggerScrubNow: (() => void) | null = null;
  $effect(() => {
    const key = wantFrames;
    const reuse = untrack(() => key !== null && player.scrub !== null && player.scrubKey === key);
    untrack(() => {
      fineOpen = false;
      pull = 0;
      fineAt = null;
      if (reuse) {
        previews = "on";
      } else {
        player.cancelScrub();
        // Local files and video files on the web can have previews; live streams can't.
        previews = key === null || !previewable(key) ? "off" : "pending";
      }
    });
    if (key === null) {
      triggerScrubNow = null;
      return;
    }
    if (reuse) {
      triggerScrubNow = null;
      return () => {
        if (!untrack(() => ui.mini)) untrack(() => player.cancelScrub());
      };
    }
    // The video track may not be known yet when the length is, so ask again a few times.
    let cancelled = false;
    let started = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const ask = async (left: number) => {
      started = true;
      await player.prepareScrub(key);
      if (cancelled) return;
      if (player.scrub) previews = "on";
      else if (left > 0) timer = setTimeout(() => ask(left - 1), 1000);
      else previews = "off";
    };
    triggerScrubNow = () => {
      if (cancelled || started) return;
      clearTimeout(timer);
      timer = undefined;
      void ask(3);
    };
    // Not while the video is starting: decoding previews then would hold it
    // up. Pointing at the seek bar asks for them at once.
    timer = setTimeout(() => ask(3), 2500);
    return () => {
      cancelled = true;
      triggerScrubNow = null;
      clearTimeout(timer);
      // Keep the warm ScrubCache alive when entering mini player; leaving to Home cancels it.
      if (!untrack(() => ui.mini)) untrack(() => player.cancelScrub());
    };
  });

  // A video that turns out to make no previews (a web server without range
  // requests, a codec the decoders don't know) goes back to just the time.
  $effect(() => {
    if (previews === "on" && !player.scrub) previews = "off";
  });

  // The preview frame under the pointer (the strip shows them while it's open).
  const hoverK = $derived.by(() => (hover === null || !player.scrub ? null : Math.round(hover / player.scrub.step)));
  const frame = $derived.by(() => (fineOpen || hover === null ? null : player.nearestScrubFrame(hover, length)));
  // While scrubbing, the video shows the frame of the chosen spot, as on
  // YouTube, and the time says where that is; the real seek comes when the user lets go or plays.
  $effect(() => {
    const scrubbing = drag !== null || fineOpen;
    const shown = scrubbing ? player.nearestScrubFrame(position, length) : null;
    const chosen = scrubbing ? position : null;
    untrack(() => {
      player.scrubShown = shown;
      player.chosenTime = chosen;
    });
    return () =>
      untrack(() => {
        player.scrubShown = null;
        player.chosenTime = null;
      });
  });
  // Which frames can be on screen, so that others arriving change nothing here.
  $effect(() => {
    const scrub = player.scrub;
    const spot = fineOpen ? position : (drag ?? hover);
    if (!scrub || spot === null || length <= 0) return player.watchScrub(-1, -1);
    const at = Math.round(spot / scrub.step);
    const reach = Math.max(1, Math.round(length / 120 / scrub.step));
    player.watchScrub(Math.min(at - reach, fineFrames[0]?.k ?? at), Math.max(at + reach, fineFrames.at(-1)?.k ?? at));
  });

  // Have the frames under the pointer made next, without re-sending for the same hovered slot.
  let lastFocused: { run: number; k: number } | null = null;
  $effect(() => {
    const s = player.scrub;
    if (!s || hoverK === null) {
      lastFocused = null;
      return;
    }
    if (lastFocused?.run === s.run && lastFocused.k === hoverK) return;
    if (!untrack(() => s.ready.has(hoverK))) {
      lastFocused = { run: s.run, k: hoverK };
      untrack(() => player.focusScrub(hoverK - 1, hoverK + 1));
    }
  });

  // Dragging up off the bar opens a strip of close-up frames, like YouTube's
  // precise seeking. It stays open, with the video paused, while the user
  // scrubs either the bar or the strip (a zoomed-in stretch of the bar). It
  // closes, jumping to the chosen spot, from its close button or on play.
  const FINE_UP = 40; // px above the bar where fine scrubbing starts
  /** One pixel of the player's controls (see App): the bar is 22 of them high. */
  let barH = $state(22);
  const u = $derived(Math.max(1, barH / 22));
  const tile = $derived(156 * u); // px per close-up frame, gap included
  const fineStep = $derived(player.scrub?.step ?? 10_000);
  let fineOpen = $state(false);
  /** How far the strip has been pulled up, 0 to 1, while dragging up towards opening it. */
  let pull = $state(0);
  const stripShown = $derived(fineOpen || pull > 0);
  /** The chosen spot while the strip is open. */
  let fineT = $state(0);
  /** Where a drag that opened the strip started: then the pointer's sideways travel moves the spot. */
  let fineAt = $state<{ x: number; t: number } | null>(null);
  /** Where dragging the strip itself started: it pans like a scroll. */
  let stripDrag = $state<{ x: number; t: number } | null>(null);
  /** Briefly true while the strip slides to a clicked frame. */
  let gliding = $state(false);
  let glideTimer: ReturnType<typeof setTimeout> | undefined;
  let seenPaused = false;
  /** The strip paused the video, rather than the user before that. */
  let pausedHere = false;
  let barW = $state(0);
  let asked = -1000;
  const half = $derived((barW / 2) * (fineStep / tile)); // ms from the middle to an edge
  const fineFrames = $derived.by(() => {
    if (!stripShown) return [];
    const first = Math.floor((position - half) / fineStep);
    const last = Math.ceil((position + half) / fineStep);
    const out: { k: number; left: number }[] = [];
    for (let k = Math.max(0, first); k <= Math.min(Math.floor(length / fineStep), last); k++) {
      out.push({ k, left: barW / 2 + ((k * fineStep - position) / fineStep) * tile });
    }
    return out;
  });
  // Ask for the frames around the pointer as it moves along.
  $effect(() => {
    if (!stripShown) {
      asked = -1000;
      return;
    }
    const mid = Math.round(position / fineStep);
    if (Math.abs(mid - asked) < 2) return;
    asked = mid;
    const reach = Math.ceil(half / fineStep) + 2;
    untrack(() => player.focusScrub(mid - reach, mid + reach));
  });

  let el: HTMLDivElement;
  let hover = $state<number | null>(null);
  let drag = $state<number | null>(null);
  const position = $derived(drag ?? (fineOpen ? fineT : s.time));

  function openFine() {
    if (fineOpen) return;
    fineOpen = true;
    // Open now, so no longer pulled: closing must hide it altogether.
    pull = 0;
    fineT = drag ?? s.time;
    seenPaused = false;
    pausedHere = player.playing;
    if (pausedHere) player.togglePause();
  }
  /** Leaves precise seeking for the chosen spot, playing from there. */
  function closeFine(resume: boolean) {
    if (!fineOpen) return;
    const t = fineT;
    fineOpen = false;
    pull = 0;
    fineAt = null;
    stripDrag = null;
    player.seek(t);
    if (resume && !player.playing) player.togglePause();
  }
  /** Leaves it for where the video was, and paused if it was. */
  function cancelFine() {
    fineOpen = false;
    pull = 0;
    drag = null;
    fineAt = null;
    stripDrag = null;
    if (pausedHere && !player.playing) player.togglePause();
  }
  function onEscape(e: KeyboardEvent) {
    if (e.key !== "Escape" || !fineOpen || ui.dialog || ui.settingsOpen || ui.helpOpen || ui.menu) return;
    e.preventDefault();
    e.stopImmediatePropagation();
    cancelFine();
  }
  /** Slides the strip to `ms`. */
  function glideTo(ms: number) {
    gliding = true;
    clearTimeout(glideTimer);
    glideTimer = setTimeout(() => (gliding = false), 220);
    fineT = clamp(ms);
  }
  // A click on the video closes the strip too (see PlayerView and App), and
  // jumping back or forward moves along it.
  $effect(() => {
    player.closeStrip = fineOpen ? () => closeFine(true) : null;
    player.moveStrip = fineOpen ? (to) => glideTo(to(fineT)) : null;
    return () => (player.closeStrip = player.moveStrip = null);
  });
  // Playing again, by any means, takes the chosen spot with it.
  $effect(() => {
    if (!fineOpen) return;
    const playing = player.playing;
    untrack(() => {
      if (!playing) seenPaused = true;
      else if (seenPaused) closeFine(false);
    });
  });

  // Chapters as segments; a single segment when the media has none.
  const segments = $derived(
    player.chapters.length > 1 && length > 0 && settings.value?.seekbarChapters !== false
      ? player.chapters.map((c, i) => ({
          start: c.start,
          end: player.chapters[i + 1]?.start ?? length,
        }))
      : [{ start: 0, end: Math.max(length, 1) }],
  );

  const pct = (ms: number) => `${Math.min(100, Math.max(0, (ms / length) * 100))}%`;
  // A bookmark near the pointer (within ~1% of the bar), for the tooltip.
  const nearBookmark = $derived(
    hover === null ? null : (player.bookmarks.find((b) => Math.abs(b.time - hover!) < length / 100) ?? null),
  );

  function msAt(e: PointerEvent) {
    const r = el.getBoundingClientRect();
    return Math.min(1, Math.max(0, (e.clientX - r.left) / r.width)) * length;
  }
  function fill(seg: { start: number; end: number }, ms: number) {
    return Math.min(100, Math.max(0, ((ms - seg.start) / (seg.end - seg.start)) * 100));
  }
  function onEnter() {
    if (previews === "pending") triggerScrubNow?.();
  }
  function onDown(e: PointerEvent) {
    if (!enabled) return;
    if (previews === "pending") triggerScrubNow?.();
    el.setPointerCapture(e.pointerId);
    drag = msAt(e);
  }
  function onMove(e: PointerEvent) {
    if (!enabled) return;
    if (previews === "pending") triggerScrubNow?.();
    hover = msAt(e);
    if (drag === null) return;
    const up = el.getBoundingClientRect().top - e.clientY;
    // The strip follows the pointer up until it opens.
    if (!fineOpen) pull = player.scrub ? Math.min(1, Math.max(0, (up - 6) / FINE_UP)) : 0;
    // Fine scrubbing starts above FINE_UP and ends a little below it.
    if (fineAt === null && up > FINE_UP && player.scrub) {
      fineAt = { x: e.clientX, t: drag };
      openFine();
    } else if (fineAt !== null && up < FINE_UP - 15) fineAt = null;
    drag = fineAt
      ? Math.min(length, Math.max(0, fineAt.t + ((e.clientX - fineAt.x) * fineStep) / tile))
      : hover;
  }
  function onUp() {
    if (drag !== null) {
      if (fineOpen) fineT = drag;
      else player.seek(drag);
    }
    drag = null;
    fineAt = null;
    // Not pulled far enough: it slides back down.
    if (!fineOpen) pull = 0;
  }
  const clamp = (ms: number) => Math.min(length, Math.max(0, ms));
  function onStripDown(e: PointerEvent) {
    e.stopPropagation();
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
    stripDrag = { x: e.clientX, t: fineT };
  }
  function onStripMove(e: PointerEvent) {
    e.stopPropagation();
    if (stripDrag) fineT = clamp(stripDrag.t - ((e.clientX - stripDrag.x) * fineStep) / tile);
  }
  function onStripUp(e: PointerEvent) {
    e.stopPropagation();
    // A click rather than a drag: the clicked frame slides to the middle.
    if (stripDrag && Math.abs(e.clientX - stripDrag.x) < 4) {
      const x = e.clientX - (e.currentTarget as HTMLElement).getBoundingClientRect().left;
      const hit = fineFrames.reduce<{ k: number; left: number } | null>(
        (best, f) => (Math.abs(f.left - x) < Math.abs((best?.left ?? Infinity) - x) ? f : best),
        null,
      );
      if (hit && Math.abs(hit.left - x) <= tile / 2) glideTo(hit.k * fineStep);
    }
    stripDrag = null;
  }
  function onKey(e: KeyboardEvent) {
    // Shortcuts, such as Alt and an arrow to look around a zoomed picture.
    if (e.altKey || e.ctrlKey || e.metaKey) return;
    if (e.key === "ArrowLeft" || e.key === "ArrowRight") e.stopPropagation();
    const step = e.shiftKey ? 30_000 : 5000;
    if (e.key === "ArrowLeft") player.seekBy(-step);
    if (e.key === "ArrowRight") player.seekBy(step);
  }
</script>

<svelte:window onkeydowncapture={onEscape} />

<div
  class="seek"
  class:enabled
  class:active={drag !== null}
  class:front={(stripShown || hover !== null) && !ui.menu}
  bind:this={el}
  bind:clientWidth={barW}
  bind:clientHeight={barH}
  role="slider"
  tabindex="0"
  aria-label="Seek"
  aria-valuemin={0}
  aria-valuemax={length}
  aria-valuenow={position}
  aria-valuetext={formatTime(position)}
  onpointerenter={onEnter}
  onpointerdown={onDown}
  onmousedown={(e) => {
    // Else dragging up over a panel selects its text.
    e.preventDefault();
    blurActiveElement();
  }}
  onpointermove={onMove}
  onpointerup={onUp}
  onpointerleave={() => (hover = null)}
  onkeydown={onKey}
>
  {#if stripShown}
    {@const p = fineOpen ? 1 : pull}
    <div
      class="strip"
      class:panning={stripDrag !== null}
      class:gliding
      class:following={!fineOpen && drag !== null}
      class:peek={!fineOpen}
      style="--s: {u}px; opacity: {p}; transform: translateY({(1 - p) * 28}px) scaleY({0.55 + 0.45 * p})"
      out:fly={{ y: 28, duration: prefersReducedMotion.current ? 0 : 160 }}
      role="presentation" onpointerdown={onStripDown} onpointermove={onStripMove} onpointerup={onStripUp}>
      {#each fineFrames as f (f.k)}
        {@const src = player.scrubFrame(f.k)}
        <div class="tile" style="left: {f.left}px">
          {#if src}<img src={thumbUrl(src, player.scrubVersion)} alt="" draggable="false" />{/if}
        </div>
      {/each}
      <div class="mid"></div>
      <div class="when tnum">{formatTime(position)}</div>
      <button class="close" aria-label="Close precise seeking" onpointerdown={(e) => e.stopPropagation()} onclick={() => closeFine(true)}>
        <svg viewBox="0 0 12 12" width="10" height="10" aria-hidden="true"><path d="M2 2l8 8M10 2l-8 8" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" fill="none" /></svg>
      </button>
    </div>
  {/if}
  <!-- Not over the strip, which has its own time. -->
  {#if hover !== null && enabled && !fineOpen && pull < 0.3}
    {@const ch = player.chapters.length > 1 && settings.value?.seekbarChapters !== false ? chapterAt(player.chapters, hover) : null}
    {@const boxed = previews !== "off"}
    <!-- Not "tip": that is the global tooltip, hidden unless shown. -->
    <div class="hint" class:framed={boxed} style="--half: calc({boxed ? 92 : 60} * var(--u)); left: clamp(var(--half), {(hover / length) * 100}%, calc(100% - var(--half)))">
      {#if frame}
        <img src={thumbUrl(frame, player.scrubVersion)} alt="Seek preview" draggable="false" />
      {:else if boxed}
        <!-- The frame here isn't made yet. -->
        <div class="making" role="status" aria-label="Making preview"><div class="ring"></div></div>
      {/if}
      <!-- One line: in the framed box each child is its own row. " · " is
           an expression because Svelte drops a span's leading space. -->
      <span class="label"><span class="tnum">{formatTime(hover)}</span>{#if nearBookmark}<span class="ch">{" · "}{nearBookmark.name}</span>{:else if ch && !genericChapter(ch.name)}<span class="ch">{" · "}{ch.name}</span>{/if}</span>
    </div>
  {/if}
  <div class="segs">
    {#each segments as seg}
      <div class="seg" style="flex: {seg.end - seg.start}">
        {#if enabled}{#each kept.parts as [from, to]}
            {#if from < seg.end && to > seg.start}<i class="kept" style="left: {fill(seg, from)}%; width: {fill(seg, to) - fill(seg, from)}%"></i>{/if}
          {/each}{/if}
        {#if hover !== null && enabled}<i class="hover" style="width: {fill(seg, hover)}%"></i>{/if}
        <i class="done" style="width: {fill(seg, position)}%"></i>
      </div>
    {/each}
  </div>
  {#if enabled}
    {#if s.loopA !== null}
      <div class="ab" class:open={s.loopB === null} style="left: {pct(s.loopA)}; width: {s.loopB !== null ? `calc(${pct(s.loopB)} - ${pct(s.loopA)})` : '2px'}"></div>
    {/if}
    {#each player.bookmarks as b (b.time)}<div class="bm" style="left: {pct(b.time)}"></div>{/each}
  {/if}
  {#if enabled}<div class="knob" style="left: {(position / length) * 100}%"></div>{/if}
</div>

<style>
  .seek {
    position: relative;
    z-index: 2;
    height: calc(22 * var(--u));
    display: flex;
    align-items: center;
    outline: none;
  }
  /* The preview and the strip go over the panels beside and below the video,
     Messages (22) too, but not over the menus. */
  .front {
    z-index: 23;
  }
  .enabled {
    cursor: pointer;
  }
  .segs {
    display: flex;
    gap: 3px;
    width: 100%;
    height: calc(4 * var(--u));
    transition: height 0.12s;
  }
  .enabled:hover .segs,
  .active .segs {
    height: calc(6 * var(--u));
  }
  .seg {
    position: relative;
    min-width: 2px;
    height: 100%;
    border-radius: 2px;
    background: rgb(255 255 255 / 0.25);
    overflow: hidden;
  }
  .seg i {
    position: absolute;
    inset: 0 auto 0 0;
  }
  /* What's in memory of a video on the web. */
  .kept {
    background: rgb(255 255 255 / 0.4);
    transition: width 0.25s linear;
  }
  .hover {
    background: rgb(255 255 255 / 0.35);
  }
  .done {
    background: var(--acc);
  }
  /* The A–B loop range, drawn just above the bar. */
  .ab {
    position: absolute;
    top: 50%;
    height: 12px;
    margin-top: -6px;
    border-radius: 3px;
    border: 1.5px solid var(--acc);
    box-sizing: border-box;
    pointer-events: none;
  }
  .ab.open {
    border-width: 0 0 0 2px;
    border-radius: 0;
  }
  .bm {
    position: absolute;
    top: 50%;
    width: 3px;
    height: 10px;
    margin: -5px 0 0 -1.5px;
    border-radius: 1.5px;
    background: #fff;
    box-shadow: 0 0 2px rgb(0 0 0 / 0.6);
    pointer-events: none;
  }
  .knob {
    position: absolute;
    top: 50%;
    width: calc(14 * var(--u));
    height: calc(14 * var(--u));
    margin: calc(-7 * var(--u)) 0 0 calc(-7 * var(--u));
    border-radius: 50%;
    background: var(--acc);
    box-shadow: 0 1px 4px rgb(0 0 0 / 0.5);
    transform: scale(0);
    transition: transform 0.12s;
  }
  .enabled:hover .knob,
  .active .knob,
  .seek:focus-visible .knob {
    transform: scale(1);
  }
  .hint {
    position: absolute;
    bottom: calc(24 * var(--u));
    transform: translateX(-50%);
    padding: 4px 9px;
    border-radius: 7px;
    background: rgb(20 20 22 / 0.95);
    font-size: calc(12 * var(--u));
    font-weight: 600;
    white-space: nowrap;
    pointer-events: none;
    z-index: 3;
  }
  /* The close-up frames shown while dragging up, sliding past a fixed middle. */
  .strip {
    position: absolute;
    left: 0;
    right: 0;
    bottom: calc(34 * var(--u));
    height: calc(84 * var(--s));
    overflow: hidden;
    border-radius: 8px;
    background: rgb(10 10 12 / 0.92);
    cursor: grab;
    touch-action: none;
    transform-origin: 50% 100%;
    /* Settles into place when it opens; follows the pointer while pulled. */
    transition:
      opacity 0.18s ease-out,
      transform 0.18s ease-out;
  }
  .strip.following {
    transition: none;
  }
  .strip.peek {
    pointer-events: none;
  }
  .strip.panning {
    cursor: grabbing;
  }
  .strip.gliding .tile {
    transition: left 0.2s ease;
  }
  .close {
    position: absolute;
    top: 6px;
    right: 6px;
    width: calc(22 * var(--s));
    height: calc(22 * var(--s));
    display: grid;
    place-items: center;
    border: 0;
    border-radius: 50%;
    background: rgb(0 0 0 / 0.7);
    color: #fff;
    cursor: pointer;
  }
  .close svg {
    width: calc(10 * var(--s));
    height: calc(10 * var(--s));
  }
  .close:hover {
    background: rgb(255 255 255 / 0.25);
  }
  .tile {
    position: absolute;
    top: 0;
    width: calc(148 * var(--s));
    height: calc(84 * var(--s));
    margin-left: calc(-74 * var(--s));
    background: rgb(255 255 255 / 0.06);
  }
  .tile img {
    display: block;
    width: 100%;
    height: 100%;
    object-fit: cover;
  }
  .mid {
    position: absolute;
    top: 0;
    bottom: 0;
    left: 50%;
    width: 2px;
    margin-left: -1px;
    background: #fff;
    box-shadow: 0 0 3px rgb(0 0 0 / 0.7);
  }
  .when {
    position: absolute;
    left: 50%;
    bottom: 4px;
    transform: translateX(-50%);
    padding: 1px 7px;
    border-radius: 5px;
    background: rgb(0 0 0 / 0.75);
    font-size: calc(12 * var(--s));
    font-weight: 600;
  }
  .hint.framed {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 5px;
    padding: 4px 4px 5px;
  }
  /* As wide as the frame at most; a long chapter name ends in "…". */
  .hint.framed .label {
    max-width: calc(168 * var(--u));
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .hint img {
    display: block;
    width: calc(168 * var(--u));
    max-height: calc(120 * var(--u));
    object-fit: contain;
    border-radius: 5px;
    background: #000;
  }
  .making {
    display: grid;
    place-items: center;
    width: calc(168 * var(--u));
    aspect-ratio: 16 / 9;
    border-radius: 5px;
    background: #000;
  }
  .ring {
    width: 20px;
    height: 20px;
    border-radius: 50%;
    border: 2px solid rgb(255 255 255 / 0.2);
    border-top-color: #fff;
    animation: spin 0.8s linear infinite;
  }
  @keyframes spin {
    to {
      transform: rotate(360deg);
    }
  }
  .ch {
    font-weight: 400;
    color: var(--muted);
  }
</style>
