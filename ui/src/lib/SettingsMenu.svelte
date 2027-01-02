<script lang="ts">
  import { tick } from "svelte";
  import { invoke } from "@tauri-apps/api/core";
  import { open as openDialog } from "@tauri-apps/plugin-dialog";
  import { AudioLines, Bookmark, BookmarkPlus, Camera, CircleDot, CircleStop, Check, ChevronDown, ChevronLeft, ChevronRight, Crop, Ellipsis, FileUp, Film, Gauge, Info, ListTree, Minus, Moon, Plus, Puzzle, Repeat, Rows3, Save, Search, Settings2, SlidersVertical, Timer, X } from "@lucide/svelte";
  import { focusByKey, isLastInputPointer, rememberFocus } from "./focusTrap";
  import { jobs } from "./jobs.svelte";
  import { player, trackName, formatTime, ASPECT_RATIOS, CROPS, SLEEP_PRESETS, SPEEDS, STEREO_MODES, SUBTITLE_EXTENSIONS, TELETEXT_INDEX, TELETEXT_KEYS, ZOOMS, type Track } from "./player.svelte";
  import { ui } from "./ui.svelte";
  import { effectiveBindings, formatBinding } from "./actions";
  import { settings } from "./settings.svelte";
  import { VISUALISATIONS, visualisations } from "./visualisation.svelte";
  import KeepSettings from "./KeepSettings.svelte";
  import SubtitleSync from "./SubtitleSync.svelte";

  // "subtitles" is the subtitle button's menu; "settings" is the gear menu.
  let { kind = "settings", onclose }: { kind?: "settings" | "subtitles"; onclose: () => void } = $props();

  type Page = "root" | "more" | "speed" | "audio" | "video" | "subtitles" | "crop" | "chapters" | "loop" | "bookmarks" | "sleep" | "keep";
  // svelte-ignore state_referenced_locally
  let page = $state<Page>(kind === "subtitles" ? "subtitles" : "root");
  const MORE_PAGES: ReadonlySet<Page> = new Set(["loop", "bookmarks", "keep"]);
  const parentOf = (p: Page): Page => (MORE_PAGES.has(p) ? "more" : "root");

  visualisations.load();

  let el: HTMLDivElement;
  let sync = $state<SubtitleSync>();
  // The slider waits behind its row: most only need the two buttons above it.
  let customDelay = $state(false);

  // Up and Down go through the menu, Right opens what a row leads to, and
  // Left and Esc go back a step. Focus starts on the menu itself, so a key
  // is all it takes, and goes back to its button after.
  const rows = () => [...el.querySelectorAll<HTMLElement>("button, input")].filter((x) => !x.matches(":disabled") && x.getClientRects().length > 0);
  async function go(to: Page) {
    const from = page;
    const back = from !== "root" && to === parentOf(from);
    page = to;
    await tick();
    // After a click no row has it, so that Space still pauses.
    if (isLastInputPointer()) return el.focus({ preventScroll: true });
    const row = back
      ? el.querySelector<HTMLElement>(`[data-page="${from}"]`)
      : to === "more"
        ? rows()[1]
        : (el.querySelector<HTMLElement>('[role="radio"][aria-checked="true"]') ?? rows()[1]);
    focusByKey(row ?? el);
  }
  function takeFocus(menu: HTMLDivElement) {
    const restore = rememberFocus();
    menu.focus({ preventScroll: true });
    return () => {
      if (!isLastInputPointer()) restore(() => document.activeElement === document.body || menu.contains(document.activeElement));
    };
  }
  function onKey(e: KeyboardEvent) {
    if (ui.settingsOpen || ui.helpOpen || ui.dialog || e.metaKey || e.ctrlKey || e.altKey || e.shiftKey) return;
    const at = e.target as HTMLElement;
    const slider = at.matches("input[type=range]");
    if (at.matches("input, textarea") && !slider) return;
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      const all = rows();
      const i = all.indexOf(at);
      const to = i < 0 ? (e.key === "ArrowDown" ? 0 : all.length - 1) : (i + (e.key === "ArrowDown" ? 1 : -1) + all.length) % all.length;
      all[to]?.focus();
    } else if (e.key === "Home" || e.key === "End") {
      rows().at(e.key === "Home" ? 0 : -1)?.focus();
    } else if (e.key === "ArrowRight" || e.key === "ArrowLeft") {
      // The subtitles menu has no pages: they still find the line to sync.
      if (slider || kind === "subtitles") return;
      if (e.key === "ArrowLeft" && page !== "root") void go(parentOf(page));
      else if (e.key === "ArrowRight" && at.dataset.page) void go(at.dataset.page as Page);
    } else if (e.key === "Escape") {
      if (page !== "root" && kind === "settings") void go(parentOf(page));
      else if (!sync?.cancel()) onclose();
    } else return;
    e.preventDefault();
    e.stopImmediatePropagation();
  }

  const s = $derived(player.state);
  const bindings = $derived(effectiveBindings(settings.value?.shortcuts ?? {}));
  const key = (id: string) => formatBinding(bindings[id]);
  const t = $derived(player.tracks);
  const name = (list: Track[], id: number) => trackName(list.find((x) => x.id === id)?.name ?? "Off");
  const speedLabel = $derived(Math.abs(s.rate - 1) < 0.01 ? "Normal" : `${Math.round(s.rate * 100) / 100}×`);
  const magnified = $derived(Math.abs(player.picture.magnify - 1) > 0.001);
  const videoLabel = $derived(t.video.length > 2 ? name(t.video, t.videoCurrent) : player.zoomText);
  // The teletext page being typed.
  let pageText = $state("");
  function goToPage() {
    const page = Number(pageText);
    if (Number.isInteger(page) && page >= 100 && page <= 899) player.setTeletext(page);
    pageText = "";
  }
  const cropLabel = $derived(
    player.crop ? `Crop ${player.crop}` : player.aspect ? player.aspect : "Auto",
  );

  async function loadSubtitle() {
    const file = await openDialog({ multiple: false, title: "Add subtitles", filters: [{ name: "Subtitles", extensions: SUBTITLE_EXTENSIONS }] });
    if (typeof file === "string") player.addSubtitle(file);
  }
  // A delay slider reaches further for a longer delay, but not while it's
  // dragged: its range would change under the pointer.
  let draggedLimit = $state<number | null>(null);
  const delayLimit = (ms: number) => Math.max(5000, Math.ceil(Math.abs(ms) / 5000) * 5000);

  const fmtDelay = (ms: number) => `${ms > 0 ? "+" : ""}${(ms / 1000).toFixed(2)} s`;

  const hasChapters = $derived(player.chapters.length > 1 || player.titles.length > 1);
  const chapterLabel = $derived(
    player.chapters.length > 1 && player.chapterIndex >= 0 ? `${player.chapterIndex + 1} of ${player.chapters.length}` : player.titles[s.title]?.name ?? "",
  );
  const loopLabel = $derived(
    s.loopA === null ? "Off" : s.loopB === null ? `From ${formatTime(s.loopA)}` : `${formatTime(s.loopA)}–${formatTime(s.loopB)}`,
  );
  const sleepLabel = $derived(
    s.sleepAfterItem ? "End of item" : s.sleepAt !== null ? `${Math.max(1, Math.ceil((s.sleepAt - Date.now()) / 60000))} min left` : "Off",
  );
  const sleepName = (p: number | "end" | null) => (p === null ? "Off" : p === "end" ? "End of this item" : `${p} minutes`);
  const sleepOn = (p: number | "end" | null) => (p === null ? s.sleepAt === null && !s.sleepAfterItem : p === "end" ? s.sleepAfterItem : false);

  const effectsActive = $derived(
    player.effects.equalizer.enabled ||
      player.effects.adjust.enabled ||
      player.effects.transform !== "none" ||
      player.effects.logo.enabled ||
      player.effects.marquee.enabled ||
      Object.values(player.effects.filters).some((f) => f.enabled),
  );
  const moreActive = $derived.by(() => {
    const active: string[] = [];
    if (s.loopA !== null || s.loopB !== null) active.push("A–B loop");
    if (effectsActive) active.push("Effects");
    if (player.deinterlace) active.push("Deinterlace");
    if (player.kept.available && player.kept.on) active.push("Remembered");
    return active;
  });
  const moreSummary = $derived(moreActive.length === 0 ? "" : moreActive.length === 1 ? moreActive[0] : `${moreActive.length} active`);

  let editing = $state<number | null>(null);
  function rename(time: number, name: string) {
    if (name.trim()) player.renameBookmark(time, name);
    editing = null;
  }
</script>

{#snippet item(label: string, value: string, to: Page, Icon: typeof Gauge, active = false, tip?: string)}
  <button class="it" data-page={to} data-tip={tip} onclick={() => go(to)}>
    <Icon size={18} /><span class="lab">{label}</span>{#if value || active}<span class="state">{#if active}<span class="dot" aria-hidden="true"></span>{/if}{#if value}<em class:active>{value}</em>{/if}</span>{/if}<ChevronRight size={15} class="chev" />
  </button>
{/snippet}

{#snippet header(title: string)}
  <button class="it head" onclick={() => go(parentOf(page))}><ChevronLeft size={18} /><span class="lab">{title}</span></button>
  <hr />
{/snippet}

{#snippet choice(label: string, selected: boolean, onclick: () => void, detail?: string)}
  <button class="it choice" class:sel={selected} role="radio" aria-checked={selected} {onclick}>
    <span class="ck">{#if selected}<Check size={16} />{/if}</span><span class="lab">{label}</span>{#if detail}<em>{detail}</em>{/if}
  </button>
{/snippet}

{#snippet delay(label: string, ms: number, set: (v: number) => void, bare = false)}
  {@const limit = draggedLimit ?? delayLimit(ms)}
  {@const pct = Math.max(0, Math.min(100, ((ms + limit) / (limit * 2)) * 100))}
  <div class="delay" {@attach (el) => { if (bare) el.scrollIntoView({ block: "nearest" }); }}>
    {#if !bare}<div class="row"><span>{label}</span><button class="val tnum" data-tip="Reset" aria-label="Reset {label}, now {fmtDelay(ms)}" onclick={() => set(0)}>{fmtDelay(ms)}</button></div>{/if}
    <input type="range" min={-limit} max={limit} step={ms % 50 === 0 ? 50 : 10} value={ms} style="--progress: {pct}%"
      aria-label={label} onpointerdown={() => (draggedLimit = delayLimit(ms))} oninput={(e) => set(Number(e.currentTarget.value))} onchange={() => (draggedLimit = null)} />
    <div class="ends"><span>Earlier</span>{#if bare}<button class="mini" disabled={ms === 0} onclick={() => set(0)}>Reset</button>{/if}<span>Later</span></div>
  </div>
{/snippet}

<svelte:window onkeydowncapture={onKey} onpointerup={() => (draggedLimit = null)} onpointercancel={() => (draggedLimit = null)} />

<div class="menu" role="dialog" tabindex="-1" aria-label={kind === "subtitles" ? "Subtitles" : "Settings"} bind:this={el} {@attach takeFocus}>
  {#if page === "root"}
    {@render item("Playback speed", speedLabel, "speed", Gauge)}
    {@render item("Audio", name(t.audio, t.audioCurrent), "audio", AudioLines)}
    {#if s.hasVideo || t.video.length > 1}{@render item("Video", videoLabel, "video", Film)}{/if}
    {@render item("Crop and aspect", cropLabel, "crop", Crop)}
    <hr />
    {#if hasChapters}{@render item("Chapters", chapterLabel, "chapters", ListTree)}{/if}
    {@render item("Sleep timer", sleepLabel, "sleep", Moon)}
    {#if jobs.recording.on}
      <hr />
      <button class="it rec" onclick={() => { void jobs.record(); onclose(); }}>
        <CircleStop size={18} /><span class="lab">Stop recording</span><em>{key("record")}</em>
      </button>
    {/if}
    <hr />
    {@render item("More", moreSummary, "more", Ellipsis, moreActive.length > 0, moreActive.length > 1 ? moreActive.join(" · ") : undefined)}
    <button class="it" onclick={() => { ui.settingsOpen = true; onclose(); }}>
      <Settings2 size={18} /><span class="lab">All settings…</span><em>{formatBinding("Cmd+,")}</em>
    </button>
  {:else if page === "more"}
    {@render header("More")}
    {@render item("A–B loop", loopLabel, "loop", Repeat, s.loopA !== null || s.loopB !== null)}
    {@render item("Bookmarks", player.bookmarks.length ? String(player.bookmarks.length) : "None", "bookmarks", Bookmark)}
    {#if player.kept.available}{@render item("Remember for this video", player.kept.on ? "On" : "Off", "keep", Save, player.kept.on)}{/if}
    <hr />
    <button class="it" role="switch" aria-checked={player.deinterlace} onclick={() => player.setDeinterlace(!player.deinterlace)}>
      <Rows3 size={18} /><span class="lab">Deinterlace</span><span class="tog" class:on={player.deinterlace}></span>
    </button>
    <button class="it" onclick={() => { player.snapshot(); onclose(); }}>
      <Camera size={18} /><span class="lab">Take snapshot</span><em>{key("snapshot")}</em>
    </button>
    <button class="it" class:rec={jobs.recording.on} onclick={() => { void jobs.record(); onclose(); }}>
      {#if jobs.recording.on}<CircleStop size={18} />{:else}<CircleDot size={18} />{/if}<span class="lab">{jobs.recording.on ? "Stop recording" : "Record"}</span><em>{key("record")}</em>
    </button>
    <hr />
    <button class="it" onclick={() => { ui.side = "effects"; onclose(); }}>
      <SlidersVertical size={18} /><span class="lab">Effects and filters…</span>{#if effectsActive}<span class="state"><span class="dot" aria-hidden="true"></span><em class="active">On</em></span>{/if}<em>{key("effects")}</em>
    </button>
    <button class="it" onclick={() => { ui.infoTab = "general"; ui.dialog = "info"; onclose(); }}>
      <Info size={18} /><span class="lab">Media information…</span><em>{key("mediaInfo")}</em>
    </button>
    <button class="it" onclick={() => { ui.dialog = "extensions"; onclose(); }}>
      <Puzzle size={18} /><span class="lab">Add-ons…</span><em>{key("extensions")}</em>
    </button>
  {:else if page === "speed"}
    {@render header("Playback speed")}
    <div role="radiogroup" aria-label="Playback speed">
      {#each SPEEDS as speed}
        {@render choice(speed === 1 ? "Normal" : `${speed}×`, Math.abs(s.rate - speed) < 0.01, () => player.setRate(speed))}
      {/each}
    </div>
  {:else if page === "audio"}
    {@render header("Audio")}
    {#if t.audio.length}
      <div role="radiogroup" aria-label="Audio track">
        {#each t.audio as track (track.id)}
          {@render choice(trackName(track.name), track.id === t.audioCurrent, () => player.setAudioTrack(track.id))}
        {/each}
      </div>
    {:else}
      <p class="empty">No audio tracks</p>
    {/if}
    <hr />
    <h6>Stereo mode</h6>
    <div class="cols" role="radiogroup" aria-label="Stereo mode">
      {#each STEREO_MODES as [mode, label]}{@render choice(label, player.effects.stereo === mode, () => player.setStereoMode(mode))}{/each}
    </div>
    <hr />
    <!-- On Linux they come in a package of their own, which may be missing. -->
    {#if visualisations.available.length > 1}
      <h6>Visualisation</h6>
      <div class="cols" role="radiogroup" aria-label="Visualisation">
        {#each visualisations.available as v}{@render choice(VISUALISATIONS[v], (settings.value?.visualisation ?? "off") === v, () => settings.set({ visualisation: v }))}{/each}
      </div>
      {#if s.hasVideo}<p class="note">Shows when what's playing has no video.</p>{/if}
      <hr />
    {/if}
    {@render delay("Audio delay", s.audioDelay, (v) => player.setAudioDelay(v))}
  {:else if page === "video"}
    {@render header("Video")}
    {#if t.video.length > 1}
      <h6>Track</h6>
      <div role="radiogroup" aria-label="Video track">
        {#each t.video as track (track.id)}
          {@render choice(trackName(track.name), track.id === t.videoCurrent, () => player.setVideoTrack(track.id))}
        {/each}
      </div>
      <hr />
    {/if}
    <h6>Zoom</h6>
    <div role="radiogroup" aria-label="Zoom">
      {#each ZOOMS as [zoom, label]}
        {@render choice(label, !magnified && player.effects.zoom === zoom, () => player.setZoom(zoom), zoom === 0 ? key("resetZoom") : undefined)}
      {/each}
    </div>
    <div class="zoom">
      <span class="lab">Zoom in or out</span>
      <button class="mini" aria-label="Zoom out" data-tip={key("zoomOut")} onclick={() => player.zoomStep(-1)}><Minus size={14} /></button>
      <span class="tnum">{magnified ? player.zoomText : "–"}</span>
      <button class="mini" aria-label="Zoom in" data-tip={key("zoomIn")} onclick={() => player.zoomStep(1)}><Plus size={14} /></button>
    </div>
  {:else if page === "subtitles"}
    <h5>Subtitles</h5>
    <hr />
    {#if t.subtitles.length}
      <div class="scroll" role="radiogroup" aria-label="Subtitle track">
        {#each t.subtitles as track (track.id)}
          {@render choice(trackName(track.name), track.id === t.subtitleCurrent, () => player.setSubtitleTrack(track.id))}
        {/each}
      </div>
    {:else}
      <p class="empty">No subtitles in this file</p>
    {/if}
    <button class="it" onclick={loadSubtitle}><FileUp size={18} /><span class="lab">Add from file…</span></button>
    <button class="it" onclick={() => { ui.dialog = "subtitles"; onclose(); }}><Search size={18} /><span class="lab">Find online…</span><em>{key("findSubtitles")}</em></button>
    {#if t.teletext}
      <hr />
      <button class="it" role="switch" aria-checked={t.teletextOn} onclick={() => player.setTeletext(t.teletextOn ? 0 : 100)}>
        <span class="lab">Teletext</span><span class="tog" class:on={t.teletextOn}></span>
      </button>
      {#if t.teletextOn}
        <div class="ttx">
          <input class="page tnum" inputmode="numeric" maxlength="3" placeholder="Page" aria-label="Go to teletext page (100–899)" bind:value={pageText}
            onkeydown={(e) => { e.stopPropagation(); if (e.key === "Enter") goToPage(); }} />
          {#each TELETEXT_KEYS as [label, code, color]}
            <button class="key" style="--k: {color}" data-tip={label} aria-label="{label} key" onclick={() => player.setTeletext(code)}></button>
          {/each}
          <button class="mini" onclick={() => player.setTeletext(TELETEXT_INDEX)}>Index</button>
        </div>
        <button class="it" role="switch" aria-checked={player.effects.teletextTransparent} onclick={() => player.setTeletextTransparent(!player.effects.teletextTransparent)}>
          <span class="lab">Transparent background</span><span class="tog" class:on={player.effects.teletextTransparent}></span>
        </button>
      {/if}
    {/if}
    {#if t.subtitles.length && t.subtitleCurrent === -1}
      {#if ui.syncAsked}<hr /><p class="empty">Turn subtitles on to sync them.</p>{/if}
    {:else if t.subtitles.length}
      <hr />
      <SubtitleSync bind:this={sync} shortcut={key("subSync")} />
      <button class="it" aria-expanded={customDelay} onclick={() => (customDelay = !customDelay)}>
        <Timer size={18} /><span class="lab">Custom delay</span><em class="tnum">{fmtDelay(s.subtitleDelay)}</em><ChevronDown size={15} class="chev {customDelay ? 'up' : ''}" />
      </button>
      {#if customDelay}{@render delay("Subtitle delay", s.subtitleDelay, (v) => player.setSubtitleDelay(v), true)}{/if}
    {/if}
  {:else if page === "chapters"}
    {@render header("Chapters")}
    <div class="scroll tall">
      {#if player.titles.length > 1}
        <h6>Titles</h6>
        <div role="radiogroup" aria-label="Titles">
          {#each player.titles as t, i}
            {@render choice(t.name, i === s.title, () => player.setTitle(i), t.duration > 0 ? formatTime(t.duration) : undefined)}
          {/each}
        </div>
        {#if player.chapters.length > 1}<hr />{/if}
      {/if}
      {#if player.chapters.length > 1}
        {#if player.titles.length > 1}<h6>Chapters</h6>{/if}
        <div role="radiogroup" aria-label="Chapters">
          {#each player.chapters as c, i}
            {@render choice(c.name, i === player.chapterIndex, () => player.setChapter(i), formatTime(c.start))}
          {/each}
        </div>
      {/if}
    </div>
    {#if player.titles.some((t) => t.menu)}
      <hr />
      <button class="it" onclick={() => { player.navigate("popup"); onclose(); }}><ListTree size={18} /><span class="lab">Disc menu</span><em>{key("discMenu")}</em></button>
    {/if}
  {:else if page === "loop"}
    {@render header("A–B loop")}
    <p class="note">Repeats the part between A and B.</p>
    {#each [["A", s.loopA], ["B", s.loopB]] as const as [point, at]}
      <div class="it static">
        <span class="pt">{point}</span><span class="lab tnum">{at === null ? "Not set" : formatTime(at)}</span>
        <button class="mini" disabled={!s.seekable || (point === "B" && s.loopA !== null && s.time <= s.loopA)}
          onclick={() => (point === "A" ? player.setAbLoop(s.time, s.loopB !== null && s.loopB > s.time ? s.loopB : null) : player.setAbLoop(s.loopA ?? 0, s.time))}>
          Set to {formatTime(s.time)}
        </button>
      </div>
    {/each}
    <hr />
    <button class="it" disabled={s.loopA === null && s.loopB === null} onclick={() => player.setAbLoop(null, null)}>
      <X size={18} /><span class="lab">Clear loop</span><em>{key("abLoop")}</em>
    </button>
  {:else if page === "bookmarks"}
    {@render header("Bookmarks")}
    <button class="it" disabled={!player.active} onclick={() => player.addBookmark()}>
      <BookmarkPlus size={18} /><span class="lab">Add at {formatTime(s.time)}</span><em>{key("addBookmark")}</em>
    </button>
    <hr />
    <div class="scroll">
      {#each player.bookmarks as b (b.time)}
        <div class="bm">
          {#if editing === b.time}
            <!-- svelte-ignore a11y_autofocus -->
            <input class="rename" value={b.name} autofocus aria-label="Bookmark name" spellcheck="false" autocomplete="off"
              onkeydown={(e) => { e.stopPropagation(); if (e.key === "Enter") rename(b.time, e.currentTarget.value); if (e.key === "Escape") editing = null; }}
              onblur={(e) => rename(b.time, e.currentTarget.value)} />
          {:else}
            <button class="it" data-tip="Jump here · double-click to rename" onclick={() => player.seekTo(b.time)} ondblclick={() => (editing = b.time)}>
              <span class="lab">{b.name}</span><em class="tnum">{formatTime(b.time)}</em>
            </button>
          {/if}
          <button class="rm" data-tip="Remove" aria-label="Remove {b.name}" onclick={() => player.removeBookmark(b.time)}><X size={14} /></button>
        </div>
      {:else}
        <p class="empty">No bookmarks in this file</p>
      {/each}
    </div>
  {:else if page === "sleep"}
    {@render header("Sleep timer")}
    <div role="radiogroup" aria-label="Sleep timer">
      {#each SLEEP_PRESETS as p}
        {@render choice(sleepName(p), sleepOn(p), () => player.setSleepTimer(p))}
      {/each}
    </div>
    {#if s.sleepAt !== null}<p class="note">Pauses in {sleepLabel.replace(" left", "")}.</p>{/if}
  {:else if page === "keep"}
    {@render header("Remember for this video")}
    <KeepSettings />
  {:else if page === "crop"}
    {@render header("Crop and aspect")}
    <div class="cols">
      <div role="radiogroup" aria-label="Aspect ratio">
        <h6>Aspect ratio</h6>
        {#each ASPECT_RATIOS as r}{@render choice(r ?? "Auto", player.aspect === r, () => player.setAspect(r))}{/each}
      </div>
      <div role="radiogroup" aria-label="Crop">
        <h6>Crop</h6>
        {#each CROPS as c}{@render choice(c ?? "None", player.crop === c, () => player.setCrop(c))}{/each}
      </div>
    </div>
  {/if}
</div>

<style>
  .menu {
    width: calc(320 * var(--u));
    max-height: calc(100vh - var(--top) - var(--bar) - 16px);
    box-sizing: border-box;
    outline: none;
    overflow-y: auto;
    padding: 8px 0;
    border-radius: 14px;
    background: var(--panel);
    border: 1px solid var(--border);
    box-shadow: 0 16px 48px rgb(0 0 0 / 0.55);
    font-size: calc(13.5 * var(--u));
  }
  .menu :global(svg) {
    flex: none;
  }
  .it > :global(svg:first-child) {
    width: calc(18 * var(--u));
    height: calc(18 * var(--u));
  }
  .it {
    display: flex;
    align-items: center;
    gap: calc(12 * var(--u));
    width: 100%;
    padding: calc(9 * var(--u)) calc(16 * var(--u));
    text-align: left;
  }
  .it:hover,
  .it:focus-visible {
    background: var(--hover);
    outline: none;
  }
  .lab {
    flex: 1;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  em {
    font-style: normal;
    color: var(--muted);
    max-width: calc(120 * var(--u));
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .state {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    max-width: calc(120 * var(--u));
    min-width: 0;
  }
  .state em {
    max-width: none;
    min-width: 0;
  }
  .dot {
    flex: none;
    width: 6px;
    height: 6px;
    border-radius: 50%;
    background: var(--acc);
  }
  em.active {
    color: var(--acc);
    font-weight: 500;
  }
  .rec > :global(svg:first-child) {
    color: #ff453a;
  }
  .it :global(.chev) {
    color: var(--muted);
    transition: transform 0.15s;
  }
  .it :global(.up) {
    transform: rotate(180deg);
  }
  .head,
  h5 {
    font-weight: 600;
  }
  h5 {
    margin: 0;
    padding: 9px 16px;
    font-size: inherit;
  }
  .choice .ck {
    width: 18px;
    display: grid;
    place-items: center;
    color: var(--acc);
  }
  .choice.sel {
    font-weight: 600;
  }
  hr {
    border: 0;
    border-top: 1px solid var(--border);
    margin: 6px 0;
  }
  .tog {
    position: relative;
    width: 30px;
    height: 18px;
    border-radius: 9px;
    background: rgb(255 255 255 / 0.22);
    transition: background 0.15s;
  }
  .tog::after {
    content: "";
    position: absolute;
    left: 2px;
    top: 2px;
    width: 14px;
    height: 14px;
    border-radius: 50%;
    background: #fff;
    transition: transform 0.15s;
  }
  .tog.on {
    background: var(--acc);
  }
  .tog.on::after {
    transform: translateX(12px);
    background: var(--on-acc);
  }
  .delay {
    padding: 8px 16px 6px;
  }
  .delay .row {
    display: flex;
    justify-content: space-between;
    margin-bottom: 6px;
  }
  .val {
    color: var(--muted);
  }
  .delay input {
    width: 100%;
  }
  .ends {
    display: flex;
    align-items: center;
    justify-content: space-between;
    font-size: 11px;
    color: var(--muted);
  }
  .empty {
    margin: 4px 16px 8px;
    color: var(--muted);
  }
  .scroll {
    max-height: min(calc(220 * var(--u)), 36vh);
    overflow-y: auto;
  }
  .tall {
    max-height: 340px;
  }
  .note {
    margin: 2px 16px 8px;
    font-size: 12px;
    color: var(--muted);
  }
  .static:hover {
    background: none;
  }
  .pt {
    width: 18px;
    font-weight: 700;
    text-align: center;
    color: var(--acc);
  }
  .mini {
    height: 26px;
    padding: 0 10px;
    border-radius: 7px;
    background: var(--hover-strong);
    font-size: 12px;
    font-weight: 600;
  }
  .mini:hover:not(:disabled) {
    background: rgb(255 255 255 / 0.18);
  }
  .zoom {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 6px 16px 6px 44px;
  }
  .zoom .tnum {
    min-width: 40px;
    text-align: center;
    color: var(--muted);
  }
  .bm {
    position: relative;
    display: flex;
    align-items: center;
  }
  .bm .it {
    padding-right: 40px;
  }
  .rm {
    position: absolute;
    right: 10px;
    width: 24px;
    height: 24px;
    border-radius: 6px;
    color: var(--muted);
    opacity: 0;
  }
  .bm:hover .rm,
  .rm:focus-visible {
    opacity: 1;
  }
  .rm:hover {
    background: var(--hover-strong);
  }
  .rename {
    flex: 1;
    margin: 4px 44px 4px 12px;
    padding: 5px 8px;
    border-radius: 6px;
    border: 1px solid var(--acc);
    background: rgb(0 0 0 / 0.3);
    color: var(--text);
    font: inherit;
    outline: none;
  }
  .ttx {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 4px 16px 8px;
  }
  .page {
    width: 54px;
    height: 26px;
    padding: 0 8px;
    border-radius: 7px;
    border: 1px solid var(--border);
    background: rgb(0 0 0 / 0.3);
    color: var(--text);
    font: inherit;
    outline: none;
  }
  .page:focus {
    border-color: var(--acc);
  }
  .key {
    width: 22px;
    height: 22px;
    border-radius: 6px;
    background: var(--k);
  }
  .key:hover {
    filter: brightness(1.15);
  }
  .cols {
    display: grid;
    grid-template-columns: 1fr 1fr;
  }
  .cols .it {
    padding: 7px 12px;
    gap: 6px;
  }
  h6 {
    margin: 4px 12px 4px;
    font-size: 11px;
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: 0.04em;
    color: var(--muted);
  }
</style>
