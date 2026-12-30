<script lang="ts">
  import { untrack } from "svelte";
  import { Captions, ChevronLeft, ListVideo, Maximize, Minimize, PictureInPicture2, Settings, SkipBack, SkipForward, Volume1, Volume2, VolumeX } from "@lucide/svelte";
  import PlaybackFailure from "./PlaybackFailure.svelte";
  import SeekBar from "./SeekBar.svelte";
  import Transport from "./Transport.svelte";
  import { player, formatTime, genericChapter, cleanTitle, thumbUrl } from "./player.svelte";
  import { settings } from "./settings.svelte";
  import { followKept, kept } from "./kept.svelte";
  import ExtensionIcon from "./ExtensionIcon.svelte";
  import { panelKey, shown } from "./shown.svelte";
  import { toggleSide, ui } from "./ui.svelte";
  import { enterMini } from "./mini.svelte";
  import { withKey } from "./actions";
  import { hasNoEnd, isRemote } from "./location";
  import { videoClick, videoDoubleClick } from "./videoClick";

  let { hidden, onfullscreen, onadd }: { hidden: boolean; onfullscreen: () => void; onadd: () => void } = $props();

  const s = $derived(player.state);
  const failed = $derived(player.failed);
  const trying = $derived(failed && s.linkTrying);
  const panel = $derived(shown.panels.find((p) => panelKey(p) === ui.side));
  // Leaving the player with the pointer on the bar mustn't keep the next
  // video's controls up.
  $effect(() => () => (ui.overControls = false));
  const VolumeIcon = $derived(s.muted || s.volume === 0 ? VolumeX : s.volume < 50 ? Volume1 : Volume2);
  // Placeholder names like "Chapter 01" add nothing next to the title.
  // Chapters turned off for the seek bar are off here too.
  const chapterName = $derived(
    settings.value?.seekbarChapters !== false && player.chapters.length > 1 && player.chapter && !genericChapter(player.chapter.name)
      ? player.chapter.name
      : null,
  );
  const subtitlesOn = $derived(player.tracks.subtitleCurrent !== -1 && player.tracks.subtitles.length > 0);
  let menusEl = $state<HTMLDivElement>();
  // Shown only if loading lasts a moment, so local seeks don't flash it.
  let spinner = $state(false);
  // libVLC reports "playing" before the first frame, and while a stream
  // refills after a seek, so a clock that stops moving counts as buffering.
  let stalled = $state(false);
  // Primitives, so the effect below reruns only when they actually change.
  const time = $derived(s.time);
  const playState = $derived(s.state);

  $effect(() => {
    time;
    stalled = false;
    // A still disc menu isn't waiting for anything.
    if (playState !== "playing" || player.inMenu) return;
    const timer = setTimeout(() => (stalled = true), 700);
    return () => clearTimeout(timer);
  });

  // An address that hasn't sent anything yet, or never will.
  const connecting = $derived(isRemote(player.current?.uri) && player.playing && s.time <= 0 && s.length <= 0 && !s.hasVideo);
  // A camera or a stream goes on for ever. A file or disc has a length, just not known yet.
  const total = $derived(s.length > 0 ? formatTime(s.length) : hasNoEnd(player.current?.uri) ? "Live" : null);

  // A video on the web: what's kept of it, and whether it waits for a download.
  const webUri = $derived(/^https?:/i.test(player.current?.uri ?? "") ? player.current!.uri : null);
  $effect(() => (webUri ? followKept(() => untrack(() => playState === "paused")) : undefined));
  // Known at once, unlike a clock that stopped. Lasts until the picture moves
  // on, which takes a moment more once the download is here.
  let downloading = $state(false);
  let waitingAt = -1;
  $effect(() => {
    if (kept.waiting) {
      downloading = true;
      waitingAt = untrack(() => time);
    }
  });
  $effect(() => {
    if (time !== waitingAt || !untrack(() => kept.waiting)) downloading = false;
  });

  $effect(() => {
    if (downloading && playState === "playing") {
      spinner = true;
      return () => (spinner = false);
    }
    if (!player.loading && !stalled) return;
    const timer = setTimeout(() => (spinner = true), 150);
    return () => {
      clearTimeout(timer);
      spinner = false;
    };
  });

  // The count is written, not depended on: reading it here would make the
  // effect rerun on its own write, which can loop (it froze the UI on Windows).
  $effect(() => {
    if (!ui.menu) return;
    untrack(() => ui.openMenus++);
    return () => untrack(() => ui.openMenus--);
  });

  function onWindowPointer(e: PointerEvent) {
    if (ui.menu && menusEl && !menusEl.contains(e.target as Node)) ui.menu = null;
  }

  function toggleMenu(menu: "settings" | "subtitles") {
    ui.syncAsked = false;
    ui.menu = ui.menu === menu ? null : menu;
  }
</script>

<svelte:window onpointerdown={onWindowPointer} />

<!-- Text, not a label on the spinner: WebView2 leaves an empty element out
     of UI Automation. Always there, so screen readers hear it change. -->
<div class="status" role="status">{#if trying}Trying another link{:else if spinner}{connecting ? "Connecting" : "Buffering"}{/if}</div>
{#if spinner || trying}
  <div class="loading" aria-hidden="true"><div class="ring"></div></div>
{/if}

<!-- Covers the video while the controls show, so it takes clicks on the video too:
     a click plays or pauses, a double click goes fullscreen. -->
<div
  class="player"
  class:hidden
  data-picture
  role="presentation"
  onclick={videoClick}
  ondblclick={(e) => videoDoubleClick(e, onfullscreen)}
>
  {#if !player.showsVideo}
    <div class="audio" data-backdrop>
      <!-- Not while it opens, which takes a moment on the web: it may yet have a picture. -->
      {#if !failed && (s.time > 0 || !(spinner || webUri))}{#await import("./AudioView.svelte") then { default: AudioView }}<AudioView />{/await}{/if}
    </div>
  {/if}

  {#if player.scrubShown}
    <img class="scrubbed" src={thumbUrl(player.scrubShown, player.scrubVersion)} alt="" draggable="false" />
  {/if}

  {#if failed && !trying}
    <PlaybackFailure beside={!!panel} />
  {/if}

  <div class="top" data-tauri-drag-region>
    <div class="bar" data-tauri-drag-region>
      <button class="back" data-tip="Back to home" aria-label="Back to home" onclick={player.stop}><ChevronLeft size={22} /></button>
      <div class="title" data-tauri-drag-region style:margin-right={ui.labelsWidth ? `${ui.labelsWidth + 12}px` : null}>
        {cleanTitle(player.current?.title ?? "")}{#if chapterName}<span>&nbsp;·&nbsp;{chapterName}</span>{/if}
      </div>
    </div>
  </div>

  <div class="bottom" role="presentation" onpointerenter={() => (ui.overControls = true)} onpointerleave={() => (ui.overControls = false)}>
    <!-- A disc's menu has nothing to seek in, and buttons of its own down here. -->
    {#if !player.inMenu}<SeekBar />{/if}
    <div class="row">
      <div class="grp">
        <button class="icon" data-tip={withKey("Previous", "previous")} aria-label="Previous" onclick={player.previous}><SkipBack size={19} /></button>
        <button class="icon play" data-tip={withKey(player.playing ? "Pause" : "Play", "playPause")} aria-label={player.playing ? "Pause" : "Play"} onclick={player.togglePause}>
          <Transport playing={player.playing} size={26} />
        </button>
        <button class="icon" data-tip={withKey("Next", "next")} aria-label="Next" onclick={player.next}><SkipForward size={19} /></button>
        <div class="volume">
          <button class="icon" data-tip={withKey("Mute", "mute")} aria-label={s.muted ? "Unmute" : "Mute"} onclick={() => player.setMuted(!s.muted)}><VolumeIcon size={20} /></button>
          <input type="range" min="0" max="200" value={s.muted ? 0 : s.volume} style="--progress: {(s.muted ? 0 : s.volume) / 2}%"
            aria-label="Volume" oninput={(e) => player.setVolume(Number(e.currentTarget.value))} />
        </div>
        <button class="time tnum" data-tip={withKey("Jump to time", "jumpToTime")} disabled={!s.seekable} onclick={() => (ui.dialog = "jump")}>
          {#if connecting}Connecting…{:else}{formatTime(player.chosenTime ?? s.time)}{#if !failed && total}&nbsp;<span>/ {total}</span>{/if}{/if}
        </button>
      </div>
      <div class="grp">
        {#each shown.panels as p (panelKey(p))}
          <button class="panel" class:active={p === panel} data-tip={p.tip || undefined} aria-expanded={p === panel} onclick={() => shown.togglePanel(panelKey(p))}><ExtensionIcon name={p.icon} size={18} />{p.title}</button>
        {/each}
        <div class="menu-wrap" bind:this={menusEl}>
          <button class="icon cc" class:on={subtitlesOn} class:active={ui.menu === "subtitles"} data-tip="Subtitles" aria-label="Subtitles"
            aria-expanded={ui.menu === "subtitles"} onclick={() => toggleMenu("subtitles")}>
            <Captions size={21} />
          </button>
          <button class="icon" class:active={ui.menu === "settings"} data-tip="Settings" aria-label="Settings" aria-expanded={ui.menu === "settings"} onclick={() => toggleMenu("settings")}>
            <Settings size={20} />
          </button>
          {#if ui.menu}
            {#key ui.menu}{#await import("./SettingsMenu.svelte") then { default: SettingsMenu }}<div class="pop"><SettingsMenu kind={ui.menu} onclose={() => (ui.menu = null)} /></div>{/await}{/key}
          {/if}
        </div>
        <button class="icon" class:active={ui.side === "queue"} data-tip={withKey("Up next", "queue")} aria-label="Up next" aria-expanded={ui.side === "queue"} onclick={() => toggleSide("queue")}>
          <ListVideo size={21} />
        </button>
        <button class="icon" data-tip={withKey("Mini player", "miniPlayer")} aria-label="Mini player" onclick={enterMini}><PictureInPicture2 size={19} /></button>
        <button class="icon" data-tip={withKey("Fullscreen", "fullscreen")} aria-label={ui.fullscreen ? "Exit fullscreen" : "Fullscreen"} onclick={onfullscreen}>
          {#if ui.fullscreen}<Minimize size={19} />{:else}<Maximize size={19} />{/if}
        </button>
      </div>
    </div>
  </div>
</div>

{#if ui.side === "queue"}{#await import("./QueuePanel.svelte") then { default: QueuePanel }}<QueuePanel {onadd} />{/await}{/if}
{#if panel}{#await import("./ExtensionPanel.svelte") then { default: ExtensionPanel }}{#key panelKey(panel)}<ExtensionPanel {panel} />{/key}{/await}{/if}
{#if ui.side === "effects"}{#await import("./EffectsPanel.svelte") then { default: EffectsPanel }}<EffectsPanel />{/await}{/if}

<style>
  .player {
    /* From the window's sides to the first and last buttons: more on a
       large screen, away from its corners. */
    --edge: calc(36 * var(--u) - 20px);
    position: absolute;
    inset: 0;
    transition: opacity 0.25s;
  }
  .player.hidden {
    opacity: 0;
  }
  /* The hidden controls don't take clicks, but the video still does: a
     press that wakes the controls and its release then land on the same
     element, so they make a click (that pauses). */
  .player.hidden .top,
  .player.hidden .bottom {
    pointer-events: none;
  }
  .top {
    position: absolute;
    inset: 0 0 auto;
    z-index: 2;
    height: calc(var(--top) + 36px);
    padding: 0 16px 0 84px;
    background: linear-gradient(rgb(0 0 0 / 0.6), transparent);
  }
  /* With no window buttons before it, the back arrow is above the start of
     the seek bar. */
  :global(.fullscreen) .top {
    padding-left: var(--edge);
  }
  /* What's seen of the icon starts there, not its button: the arrow is 8/24
     into its 22, itself 7 into the button's 36, and Previous 2/24 and 8. */
  :global(.fullscreen) .back,
  :global([data-platform="windows"]) .back {
    margin-left: calc(-43 / 3 * var(--u));
  }
  .row {
    margin-left: calc(-29 / 3 * var(--u));
  }
  :global([data-platform="windows"]) .top {
    padding: 0 132px 0 var(--edge);
  }
  :global([data-platform="windows"] .fullscreen) .top {
    padding: 0 var(--edge);
  }
  .bar {
    display: flex;
    align-items: center;
    gap: 2px;
    height: var(--top);
  }
  /* As large as the buttons below the video, if the row has the room. */
  .back {
    --i: 22;
    flex: none;
    width: min(calc(36 * var(--u)), calc(var(--top) - 4px));
    height: min(calc(36 * var(--u)), calc(var(--top) - 4px));
    border-radius: calc(8 * var(--u));
    color: #fff;
  }
  .back :global(svg),
  .icon :global(svg) {
    width: calc(var(--i, 20) * var(--u));
    height: calc(var(--i, 20) * var(--u));
  }
  :global([data-platform="windows"]) .back {
    width: calc(36 * var(--u));
    height: calc(28 * var(--u));
  }
  .back:hover {
    background: rgb(255 255 255 / 0.12);
  }
  .title {
    min-width: 0;
    font-size: calc(15 * var(--u));
    font-weight: 600;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .title span {
    font-weight: 400;
    color: var(--muted);
  }
  /* Without a z-index: the shade, the seek bar and the row each have one, so
     the seek bar can come in front of a panel by itself. */
  .bottom {
    position: absolute;
    inset: auto 0 0;
    padding: 40px var(--edge) calc(8 * var(--u));
  }
  .bottom::before {
    content: "";
    position: absolute;
    z-index: 2;
    inset: 0;
    background: linear-gradient(transparent, rgb(0 0 0 / 0.5) 40%, rgb(0 0 0 / 0.78));
  }
  /* Its menus open over the seek bar. */
  .row {
    position: relative;
    z-index: 3;
    display: flex;
    align-items: center;
    justify-content: space-between;
    height: calc(42 * var(--u));
  }
  .grp {
    display: flex;
    align-items: center;
    gap: calc(8 * var(--u) - 4px);
  }
  .icon {
    width: calc(36 * var(--u));
    height: calc(36 * var(--u));
    border-radius: calc(8 * var(--u));
    color: #fff;
  }
  .icon:hover {
    background: rgb(255 255 255 / 0.1);
  }
  .icon.active,
  .panel.active {
    color: var(--acc);
  }
  .panel {
    display: inline-flex;
    align-items: center;
    gap: calc(7 * var(--u));
    height: calc(32 * var(--u));
    margin-right: 4px;
    padding: 0 calc(12 * var(--u));
    border-radius: calc(8 * var(--u));
    background: rgb(255 255 255 / 0.1);
    font-size: calc(13 * var(--u));
    font-weight: 600;
    color: #fff;
  }
  .panel:hover {
    background: rgb(255 255 255 / 0.18);
  }
  .play {
    --i: 26;
    width: calc(40 * var(--u));
  }
  .cc {
    position: relative;
  }
  .cc.on::after {
    content: "";
    position: absolute;
    left: 25%;
    right: 25%;
    bottom: calc(3 * var(--u));
    height: calc(2 * var(--u));
    border-radius: 1px;
    background: var(--acc);
  }
  .volume {
    display: flex;
    align-items: center;
    margin-left: 6px;
  }
  .volume input {
    width: 0;
    opacity: 0;
    transition: width 0.18s, opacity 0.18s, margin 0.18s;
  }
  .volume:hover input,
  .volume:focus-within input {
    width: calc(84 * var(--u));
    opacity: 1;
    margin: 0 8px 0 2px;
  }
  .time {
    display: inline-flex;
    margin-left: 4px;
    padding: calc(4 * var(--u)) calc(6 * var(--u));
    border-radius: calc(6 * var(--u));
    font-size: calc(13 * var(--u));
  }
  .time:disabled {
    opacity: 1;
  }
  .time:hover:not(:disabled) {
    background: rgb(255 255 255 / 0.1);
  }
  .time span {
    color: var(--muted);
  }
  .menu-wrap {
    position: relative;
    display: flex;
    gap: calc(8 * var(--u) - 4px);
  }
  /* Up to the right end of the row, three buttons on, and clear of the seek
     bar: .menu-wrap ends 11u above the window's bottom. */
  .pop {
    z-index: 4;
    position: absolute;
    right: calc(-3 * (44 * var(--u) - 4px));
    bottom: calc(var(--bar) + 4px - 11 * var(--u));
  }
  /* The scrubbed-to frame over the video, scaled up from a small preview. */
  .scrubbed {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
    object-fit: contain;
    background: #000;
    pointer-events: none;
  }
  .status {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip-path: inset(50%);
    white-space: nowrap;
  }
  .loading {
    position: absolute;
    inset: 0;
    display: grid;
    place-items: center;
    background: rgb(24 24 27 / 0.55);
    pointer-events: none;
    animation: fade-in 0.2s;
    /* Above the audio-only backdrop, below the controls. */
    z-index: 1;
  }
  .ring {
    width: 44px;
    height: 44px;
    border-radius: 50%;
    border: 3.5px solid rgb(255 255 255 / 0.2);
    border-top-color: #fff;
    animation: spin 0.8s linear infinite;
  }
  @keyframes spin {
    to {
      transform: rotate(360deg);
    }
  }
  @keyframes fade-in {
    from {
      opacity: 0;
    }
  }
  .audio {
    position: absolute;
    inset: 0;
    isolation: isolate;
    background: radial-gradient(ellipse at 50% 40%, #1d1d21, #0d0d0f 70%);
  }
</style>
