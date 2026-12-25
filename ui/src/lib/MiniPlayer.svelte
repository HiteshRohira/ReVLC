<script lang="ts">
  import { onMount } from "svelte";
  import { invoke } from "@tauri-apps/api/core";
  import { getCurrentWindow } from "@tauri-apps/api/window";
  import { Maximize2, Music2, SkipBack, SkipForward, Volume2, VolumeX } from "@lucide/svelte";
  import Transport from "./Transport.svelte";
  import { listenHere } from "./events";
  import { chosenAspect, leaveMini } from "./mini.svelte";
  import { player, cleanTitle, formatTime, thumbUrl } from "./player.svelte";
  import { ui } from "./ui.svelte";
  import { videoClick, videoDoubleClick } from "./videoClick";

  // `idle`: the pointer has been still for a while.
  let { idle }: { idle: boolean } = $props();

  const s = $derived(player.state);
  const silent = $derived(s.muted || s.volume === 0);
  const seekable = $derived(player.active && s.seekable && s.length > 0);
  const uri = $derived(player.current?.uri ?? null);

  // The controls show while the pointer is on the window and moving, or on
  // a control, or while the keyboard is on one. When the mini player opens
  // they show for a moment too.
  let over = $state(true);
  let onControl = $state(false);
  // With another app in front, macOS tells web pages nothing about the
  // pointer, so the app says when it comes and goes (never on other
  // systems). It can't tell when it rests, so the controls stay.
  let watched = $state(false);
  // It has the last word: a move can still come in after the pointer left.
  let gone = false;
  let inFront = $state(document.hasFocus());
  let keyboard = $state(false);
  /** Where the seek line is being dragged to. */
  let dragTo = $state<number | null>(null);
  const shown = $derived(dragTo !== null || keyboard || (over && (!idle || onControl)) || (watched && !inFront));

  const hideCursor = $derived(over && !shown && player.playing && player.hasPicture);

  function here() {
    if (!gone) over = true;
  }
  function leave() {
    over = false;
    onControl = false;
  }

  $effect(() => {
    if (hideCursor) invoke("hide_cursor");
  });

  onMount(() => {
    const off = listenHere<boolean>("mini://hover", ({ payload }) => {
      watched = payload;
      gone = !payload;
      if (gone) leave();
      else here();
    });
    return () => off.then((f) => f());
  });

  // Keeps the window in the shape of what plays. Between two videos there's
  // a moment without a picture, which mustn't reshape it.
  const shape = $derived([uri, s.hasVideo, player.aspect, player.crop, player.effects.transform, player.tracks.videoCurrent].join("\n"));
  $effect(() => {
    shape;
    const fit = () => invoke("mini_fit", { aspect: chosenAspect() }).catch(() => {});
    // libVLC can have a picture before it knows the new one's size.
    const timers = (s.hasVideo ? [0, 500] : [800]).map((ms) => setTimeout(fit, ms));
    return () => timers.forEach(clearTimeout);
  });

  /** What to show for what has no picture. */
  let card = $state<{ uri: string; title: string; artist: string | null; cover: string | null } | null>(null);
  $effect(() => {
    if (player.hasPicture || !uri || card?.uri === uri) return;
    const wanted = uri;
    // Between two videos this comes and goes: don't read files for that.
    const timer = setTimeout(async () => {
      const found = await invoke<Omit<NonNullable<typeof card>, "uri"> | null>("mini_card").catch(() => null);
      if (found && wanted === uri) card = { uri: wanted, ...found };
    }, 200);
    return () => clearTimeout(timer);
  });
  const details = $derived(card?.uri === uri ? card : null);
  const title = $derived(details?.title || cleanTitle(player.current?.title ?? ""));
  let badCover = $state<string | null>(null);
  const cover = $derived(details?.cover && details.cover !== badCover ? details.cover : null);

  // The picture is the handle: dragging it moves the window, and a click
  // plays or pauses.
  const DRAG_PX = 4;
  let pressedAt: { x: number; y: number } | null = null;
  let dragged = false;
  function onDown(e: PointerEvent) {
    dragged = false;
    // Not from a control: the seek line is dragged too.
    pressedAt = e.button === 0 && !(e.target as Element).closest("button, input") ? { x: e.clientX, y: e.clientY } : null;
  }
  function onMove(e: PointerEvent) {
    here();
    if (!pressedAt || !(e.buttons & 1) || Math.hypot(e.clientX - pressedAt.x, e.clientY - pressedAt.y) < DRAG_PX) return;
    pressedAt = null;
    dragged = true;
    getCurrentWindow().startDragging().catch(() => {});
  }

  const position = $derived(dragTo ?? Math.min(s.time, s.length));
  function seek(e: Event) {
    player.seek(Number((e.currentTarget as HTMLInputElement).value));
    dragTo = null;
  }

  const keyboardOn = (e: FocusEvent) => (keyboard = (e.target as HTMLElement).matches(":focus-visible"));
</script>

<svelte:window onfocus={() => (inFront = true)} onblur={() => (inFront = false)} />
<svelte:document onpointerleave={leave} onpointerenter={here} />

<!-- The keyboard has the same: Space, Escape. -->
<div class="mini" class:shown class:hide-cursor={hideCursor} role="presentation" onpointerdown={onDown} onpointermove={onMove}
  onclick={(e) => !dragged && videoClick(e)} ondblclick={(e) => !dragged && videoDoubleClick(e, () => leaveMini())}>
  <!-- Over a visualisation too: at this size, what's playing says more. -->
  {#if !player.hasPicture}
    <div class="card" data-backdrop>
      {#if cover}<img class="glow" src={thumbUrl(cover)} alt="" draggable="false" />{/if}
      <!-- Later than the backdrop, so going from one video to the next doesn't flash it. -->
      <div class="what" data-backdrop>
        <div class="cover">
          {#if cover}<img src={thumbUrl(cover)} alt="" draggable="false" onerror={() => (badCover = cover)} />{:else}<Music2 size={26} strokeWidth={1.5} />{/if}
        </div>
        <div class="names">
          <div class="title">{title || "Nothing playing"}</div>
          {#if details?.artist}<div class="artist">{details.artist}</div>{/if}
        </div>
      </div>
    </div>
  {/if}

  {#if player.loading}<div class="ring" role="status" aria-label="Buffering"></div>{/if}

  <div class="controls" role="group" aria-label="Mini player" onfocusin={keyboardOn} onfocusout={() => (keyboard = false)}>
    <div class="top" role="presentation" onpointerenter={() => (onControl = true)} onpointerleave={() => (onControl = false)}>
      <button aria-label={s.muted ? "Unmute" : "Mute"} data-tip={s.muted ? "Unmute" : "Mute"} onclick={() => player.setMuted(!s.muted)}>
        {#if silent}<VolumeX size={16} />{:else}<Volume2 size={16} />{/if}
      </button>
      <button aria-label="Back to the full window" data-tip="Full window (Esc)" onclick={() => leaveMini()}><Maximize2 size={15} /></button>
    </div>
    <!-- Music has them beside the cover, under its title. -->
    <div class="middle" class:beside={!player.hasPicture} role="presentation" onpointerenter={() => (onControl = true)} onpointerleave={() => (onControl = false)}>
      <button aria-label="Previous" onclick={player.previous}><SkipBack size={18} fill="currentColor" /></button>
      <button class="play" aria-label={player.playing ? "Pause" : "Play"} onclick={player.togglePause}><Transport playing={player.playing} size={26} /></button>
      <button aria-label="Next" onclick={player.next}><SkipForward size={18} fill="currentColor" /></button>
    </div>
    {#if player.active}
      <div class="bottom" role="presentation" onpointerenter={() => (onControl = true)} onpointerleave={() => (onControl = false)}>
        {#if seekable}
          <span class="tnum">{formatTime(position)}</span>
          <input type="range" aria-label="Seek" aria-valuetext={formatTime(position)} min="0" max={s.length} step="1000" value={position}
            style="--progress: {(position / s.length) * 100}%" oninput={(e) => (dragTo = Number(e.currentTarget.value))} onchange={seek} />
          <span class="tnum">{formatTime(s.length)}</span>
        {:else if !player.loading && s.length <= 0}
          <span>Live</span>
        {/if}
      </div>
    {/if}
  </div>
</div>

<style>
  .mini {
    position: absolute;
    inset: 0;
    container-type: size;
    overflow: hidden;
    /* The cover of what has no picture, and what's beside it. */
    --cover: min(42cqw, 68cqh);
    --pad: min(5cqw, 16cqh);
    --gap: 14px;
  }
  .mini.hide-cursor,
  .hide-cursor :global(*) {
    cursor: none !important;
  }
  .controls {
    position: absolute;
    inset: 0;
    opacity: 0;
    /* The picture under them takes the clicks and drags. */
    pointer-events: none;
    background: linear-gradient(rgb(0 0 0 / 0.5), rgb(0 0 0 / 0.25) 35% 55%, rgb(0 0 0 / 0.65));
    transition: opacity 0.2s;
  }
  .shown .controls {
    opacity: 1;
  }
  .shown .controls > * {
    pointer-events: auto;
  }
  .top {
    position: absolute;
    inset: 6px 6px auto;
    display: flex;
    justify-content: space-between;
    /* Between the two buttons is picture. */
    width: auto;
  }
  .shown .controls .top {
    pointer-events: none;
  }
  .shown .top button {
    pointer-events: auto;
  }
  button {
    width: 28px;
    height: 28px;
    border-radius: 50%;
    color: #fff;
    filter: drop-shadow(0 1px 2px rgb(0 0 0 / 0.5));
  }
  button:hover {
    background: rgb(255 255 255 / 0.18);
  }
  button:active {
    background: rgb(255 255 255 / 0.28);
  }
  .middle {
    position: absolute;
    top: 50%;
    left: 50%;
    display: flex;
    align-items: center;
    gap: 10px;
    transform: translate(-50%, -50%);
  }
  .middle.beside {
    left: calc(var(--pad) + var(--cover) + var(--gap));
    top: calc(50% + var(--cover) / 2);
    gap: 4px;
    /* The first icon lines up with the title. */
    transform: translate(-8px, -100%);
  }
  .middle button {
    width: 34px;
    height: 34px;
  }
  .middle .play {
    width: 44px;
    height: 44px;
  }
  .bottom {
    position: absolute;
    inset: auto 10px 5px;
    display: flex;
    align-items: center;
    gap: 8px;
    height: 20px;
    color: #fff;
    font-size: 11px;
    text-shadow: 0 1px 2px rgb(0 0 0 / 0.6);
  }
  .bottom input {
    flex: 1;
    min-width: 0;
  }
  .card {
    position: absolute;
    inset: 0;
    display: flex;
    align-items: center;
    background: radial-gradient(ellipse at 50% 40%, #26262b, #0d0d0f 75%);
  }
  .glow {
    position: absolute;
    inset: -20%;
    width: 140%;
    height: 140%;
    object-fit: cover;
    filter: blur(28px) brightness(0.45) saturate(1.3);
    pointer-events: none;
  }
  .what {
    position: relative;
    display: flex;
    align-items: center;
    gap: var(--gap);
    width: 100%;
    padding: 0 var(--pad);
    box-sizing: border-box;
    animation: appear 0.2s 0.25s backwards;
  }
  .what * {
    pointer-events: none;
  }
  .cover {
    flex: none;
    display: grid;
    place-items: center;
    width: var(--cover);
    aspect-ratio: 1;
    border-radius: 8px;
    overflow: hidden;
    background: rgb(255 255 255 / 0.08);
    color: var(--muted);
    box-shadow: 0 8px 24px rgb(0 0 0 / 0.4);
  }
  .cover img {
    width: 100%;
    height: 100%;
    object-fit: cover;
  }
  .names {
    display: flex;
    flex-direction: column;
    justify-content: center;
    min-width: 0;
    height: var(--cover);
    box-sizing: border-box;
    transition:
      padding-bottom 0.2s,
      opacity 0.2s;
  }
  /* Up, out of the way of the buttons. */
  .shown .names {
    padding-bottom: 46px;
  }
  .title,
  .artist {
    display: -webkit-box;
    -webkit-box-orient: vertical;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    overflow: hidden;
    overflow-wrap: anywhere;
  }
  .title {
    font-size: clamp(12px, 4cqw, 20px);
    font-weight: 600;
  }
  .artist {
    margin-top: 3px;
    font-size: clamp(11px, 3.3cqw, 16px);
    color: var(--muted);
  }
  /* Too small for more than the buttons. */
  @container (max-height: 190px) {
    .artist {
      -webkit-line-clamp: 1;
      line-clamp: 1;
    }
  }
  @container (max-height: 150px) {
    .mini > * {
      --cover: min(38cqw, 62cqh);
      --pad: 10px;
      --gap: 10px;
    }
    .middle .play {
      width: 38px;
      height: 38px;
    }
    /* No room for both: the buttons take the title's place. */
    .shown .names {
      padding-bottom: 0;
      opacity: 0;
    }
    .middle.beside {
      top: 50%;
      gap: 0;
      transform: translate(-6px, -50%);
    }
  }
  @container (max-width: 250px) {
    .bottom span {
      display: none;
    }
    .bottom span:only-child {
      display: inline;
    }
  }
  .ring {
    position: absolute;
    top: 50%;
    left: 50%;
    width: 48px;
    height: 48px;
    margin: -24px;
    box-sizing: border-box;
    border-radius: 50%;
    border: 3px solid rgb(255 255 255 / 0.2);
    border-top-color: #fff;
    pointer-events: none;
    /* Not for the blink of loading at the start of a local file. */
    animation:
      spin 0.8s linear infinite,
      appear 0.2s 0.5s backwards;
  }
  @keyframes spin {
    to {
      transform: rotate(360deg);
    }
  }
  @keyframes appear {
    from {
      opacity: 0;
    }
  }
  @media (prefers-reduced-motion: reduce) {
    .controls,
    .names {
      transition: none;
    }
    .ring {
      animation-duration: 3s, 0s;
    }
  }
</style>
