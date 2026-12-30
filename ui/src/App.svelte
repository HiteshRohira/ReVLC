<script lang="ts">
  import { onMount } from "svelte";
  import { invoke } from "@tauri-apps/api/core";
  import { listenHere as listen } from "./lib/events";
  import { getCurrentWindow } from "@tauri-apps/api/window";
  import { getCurrentWebview } from "@tauri-apps/api/webview";
  import { open as openDialog } from "@tauri-apps/plugin-dialog";
  import Home from "./lib/Home.svelte";
  import NoticeAction from "./lib/NoticeAction.svelte";
  import { getBootData } from "./lib/boot";
  import { isMac } from "./lib/platform";
  import { player, isSubtitle, cleanTitle } from "./lib/player.svelte";
  import { ACTIONS, ACTION_BY_ID, FIXED_SHORTCUTS, REPEATABLE, NEEDS_ROOM, effectiveBindings, eventBinding, formatBinding, syncMenu, type Action, type Host } from "./lib/actions";
  import { formatTime } from "./lib/player.svelte";
  import { Moon } from "@lucide/svelte";
  import { jobs } from "./lib/jobs.svelte";
  import { leaveMini } from "./lib/mini.svelte";
  import { settings } from "./lib/settings.svelte";
  import { theme } from "./lib/theme.svelte";
  import { ui } from "./lib/ui.svelte";
  import { updater } from "./lib/updater.svelte";
  import { extensions } from "./lib/extensions.svelte";
  import { shown } from "./lib/shown.svelte";
  import { videoClick, videoDoubleClick } from "./lib/videoClick";
  import { gestureList, videoInput } from "./lib/videoInput";
  import { focusTrap } from "./lib/focusTrap";

  const appWindow = getCurrentWindow();
  const IDLE_HIDE_MS = 2500;

  let dropping = $state(false);
  let dropTimer: ReturnType<typeof setTimeout> | undefined;
  // On macOS a drag over the window says so many times a second, even held
  // still. When another window comes in front of this one it only stops
  // saying so, with no word that it left, so silence ends it too. Elsewhere
  // silence can also mean it's held still.
  function dragOver() {
    dropping = true;
    clearTimeout(dropTimer);
    if (isMac) dropTimer = setTimeout(() => (dropping = false), 1000);
  }
  function dragEnd() {
    dropping = false;
    clearTimeout(dropTimer);
  }
  let idle = $state(false);
  let idleTimer: ReturnType<typeof setTimeout> | undefined;
  let idleDeadline = 0;

  const showPlayer = $derived(theme.onboarded && (player.active || player.state.linkFailed !== null));
  // On direct file launches (CLI/Finder), avoid flashing Home for a frame before
  // `snapshot` confirms active playback, and start loading PlayerView immediately.
  const expectingPlayer = $derived(!player.initialized && Boolean(getBootData()?.hasLaunchFiles));
  const playerViewPromise = getBootData()?.hasLaunchFiles ? import("./lib/PlayerView.svelte") : null;
  // Windows and Linux keep their menus while playing (not in fullscreen),
  // in the player's top row, unless turned off; the title starts after them.
  const playerMenus = $derived(!isMac && !ui.fullscreen && settings.value?.playerMenus !== false);
  let menusWidth = $state(0);
  // Hide the controls and cursor while a picture plays and the mouse is still.
  // In a disc's menu also with the mouse on them: its buttons can be underneath.
  const controlsHidden = $derived(
    idle && player.playing && player.showsVideo && (!ui.overControls || player.inMenu) && ui.openMenus === 0 && !ui.playlistOpen && ui.panelOpen === null && !ui.effectsOpen && !ui.messagesOpen && !ui.settingsOpen,
  );

  $effect(() => {
    if (controlsHidden && !ui.mini) invoke("hide_cursor");
  });

  // Tauri runs each setTitle on its own task, so two quick calls can reach
  // the window in either order. One at a time, and the newest wins.
  let wantedTitle = "ReVLC";
  let appliedTitle = "ReVLC";
  let sendingTitle = false;
  async function showTitle(title: string) {
    wantedTitle = title;
    if (sendingTitle || appliedTitle === wantedTitle) return;
    sendingTitle = true;
    while (appliedTitle !== wantedTitle) {
      const next = wantedTitle;
      appliedTitle = next;
      await appWindow.setTitle(next).catch(() => {});
    }
    sendingTitle = false;
  }

  $effect(() => {
    const title = player.current?.title;
    showTitle(showPlayer && title ? `${cleanTitle(title)} — ReVLC` : "ReVLC");
  });

  // Media opened before onboarding finishes (e.g. a first launch from
  // Finder) should play straight away; the accent can be picked later.
  $effect(() => {
    if (player.active && !theme.onboarded) theme.finishOnboarding();
  });

  // Back on the home screen: refresh "continue watching" and close player panels.
  let wasShowingPlayer = false;
  $effect(() => {
    if (showPlayer) {
      wasShowingPlayer = true;
      return;
    }
    if (!player.initialized) return;
    ui.menu = null;
    ui.panelOpen = null;
    ui.subSyncOpen = false;
    if (wasShowingPlayer) {
      wasShowingPlayer = false;
      player.loadHistory();
      // The list on screen stays while this runs; it rescans if the last scan is old.
      player.loadLibrary(false);
    }
  });

  // The mini player has no room for the panel an extension offers others in.
  $effect(() => {
    if (player.state.linkFailed !== null && ui.mini) player.notify("error", "This link didn't play. See the full window for more");
  });

  const bindings = $derived(effectiveBindings(settings.value?.shortcuts ?? {}));
  const actionByBinding = $derived.by(() => {
    const map = new Map<string, Action>();
    for (const a of ACTIONS) {
      const b = bindings[a.id];
      if (b && !map.has(b)) map.set(b, a);
    }
    return map;
  });
  const host: Host = { openFiles: () => openFiles(), openFolder: () => openFolder(), toggleFullscreen: () => toggleFullscreen() };

  // Defer menu bar sync and non-critical window setup until after first paint.
  let readyForChrome = $state(false);
  let lastSyncedShortcuts = "";
  $effect(() => {
    if (!readyForChrome || !settings.value) return;
    const key = JSON.stringify(settings.value.shortcuts ?? {});
    if (key === lastSyncedShortcuts) return;
    lastSyncedShortcuts = key;
    syncMenu(bindings);
  });

  let appliedAlwaysOnTop = false;
  $effect(() => {
    // The mini player always is; leaving it applies the setting again.
    if (!settings.value || ui.mini) return;
    const next = settings.value.alwaysOnTop;
    if (next === appliedAlwaysOnTop) return;
    appliedAlwaysOnTop = next;
    appWindow.setAlwaysOnTop(next);
  });

  // Changing deinterlacing in Settings applies it to the player (unless it's
  // Automatic), so the player's toggle follows Settings again.
  let deinterlaceSetting = "";
  $effect(() => {
    if (!settings.value) return;
    const { deinterlace, deinterlaceMode } = settings.value;
    const now = `${deinterlace} ${deinterlaceMode}`;
    if (deinterlaceSetting && now !== deinterlaceSetting && deinterlace >= 0) player.deinterlaceChoice = null;
    deinterlaceSetting = now;
  });

  // "Start in fullscreen": once per item, when its video appears.
  let fullscreenedFor: string | null = null;
  $effect(() => {
    const uri = currentUri;
    const start = settings.value?.startFullscreen || player.startFullscreen;
    if (!uri || !player.state.hasVideo || !start || fullscreenedFor === uri) return;
    fullscreenedFor = uri;
    // The next video in the mini player stays in it.
    if (ui.mini) return;
    appWindow.isFullscreen().then(async (fs) => {
      if (!fs) await appWindow.setFullscreen(true);
      ui.fullscreen = await appWindow.isFullscreen();
    });
  });

  // Keyed on the URI: the item object is rebuilt when, e.g., its title is updated.
  const currentUri = $derived(player.current?.uri ?? null);
  // Only for what's playing: an offer for an item since replaced is stale.
  const resumePrompt = $derived(player.resumeOffer && player.resumeOffer.uri === currentUri ? player.resumeOffer.ms : null);

  function scheduleIdle() {
    const remaining = idleDeadline - performance.now();
    if (remaining <= 0) {
      idleTimer = undefined;
      idle = true;
      return;
    }
    idleTimer = setTimeout(scheduleIdle, remaining);
  }

  function wake() {
    idleDeadline = performance.now() + IDLE_HIDE_MS;
    if (idle) idle = false;
    if (!idleTimer) idleTimer = setTimeout(scheduleIdle, IDLE_HIDE_MS);
  }

  async function openFiles() {
    const files = await openDialog({ multiple: true, title: "Open media" });
    if (!files) return;
    const list = Array.isArray(files) ? files : [files];
    // Together, so subtitles go with the video opened along with them.
    await player.open(list);
  }

  /** Plays a folder and adds it to the library. */
  async function openFolder() {
    const dir = await openDialog({ directory: true, title: "Add a folder" });
    if (typeof dir !== "string") return;
    // The backend says when the folder has joined the library, which refreshes it.
    await player.open([dir]);
  }

  async function toggleFullscreen() {
    if (ui.mini) return leaveMini(true);
    await appWindow.setFullscreen(!(await appWindow.isFullscreen()));
  }

  async function run(action: Action) {
    if (ui.mini && NEEDS_ROOM.has(action.id)) await leaveMini();
    action.run(host);
  }

  async function openSettings() {
    await leaveMini();
    ui.settingsOpen = true;
  }

  async function exitFullscreen() {
    if (await appWindow.isFullscreen()) await appWindow.setFullscreen(false);
  }

  // What Tab or an arrow key moved focus to, if that's where focus is.
  // (Not :focus-visible: once any key is down, the browser counts a
  // clicked button as keyboard-focused too.)
  let keyboardFocus: EventTarget | null = null;
  let moving = false;
  const FOCUS_KEYS = new Set(["Tab", "ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight", "Home", "End"]);
  function onFocusIn(e: FocusEvent) {
    keyboardFocus = moving ? e.target : null;
  }

  function onKeyDown(e: KeyboardEvent) {
    if (ui.settingsOpen) {
      if (e.key === "Escape") {
        ui.settingsOpen = false;
        e.preventDefault();
      } else if (!isMac && !e.repeat && !(e.target as HTMLElement | null)?.closest("input, select, textarea")) {
        // Ctrl shortcuts are menu commands: they work over Settings as the
        // macOS menu bar's do, closing it first. Other keys stay with it.
        const binding = eventBinding(e);
        const action = binding?.includes("Cmd") ? actionByBinding.get(binding) : undefined;
        if (action) {
          e.preventDefault();
          runMenuAction(action.id);
        }
      }
      return;
    }
    if (!theme.onboarded) return;
    if (ui.dialog) {
      // The dialog has the keys, unless the shortcut list is over it.
      if (ui.helpOpen && e.key === "Escape") {
        ui.helpOpen = false;
        e.preventDefault();
      }
      return;
    }
    const target = e.target as HTMLElement | null;
    if (target?.closest("input, select, textarea")) return;
    // Space and Return press the button the keyboard is on (a favourite's
    // star, say) rather than play or pause. A button that was only clicked
    // doesn't keep them: Space after clicking Mute still pauses.
    if ((e.key === " " || e.key === "Enter") && !e.metaKey && !e.ctrlKey && !e.altKey && target === keyboardFocus && target?.matches("button, a[href], [role=button]")) return;
    // The shortcut list and the log scroll with these, not the player.
    if (target?.closest(".help, .messages [role=log]") && SCROLL_KEYS.has(e.key)) return;
    const menuKey = MENU_KEYS[e.key];
    const primary = isMac ? e.metaKey : e.ctrlKey;
    const binding = eventBinding(e);
    const action = binding ? actionByBinding.get(binding) : undefined;
    if (player.inMenu && menuKey && !primary && !e.shiftKey && !e.altKey) {
      // DVD and Blu-ray menus take the arrow keys and Return.
      player.navigate(menuKey);
    } else if (e.key === "Escape") {
      if (ui.mini) leaveMini();
      else if (ui.menu) ui.menu = null;
      else if (ui.subSyncOpen) ui.subSyncOpen = false;
      else if (ui.effectsOpen) ui.effectsOpen = false;
      else if (ui.playlistOpen) ui.playlistOpen = false;
      else if (ui.panelOpen !== null) ui.panelOpen = null;
      else if (ui.messagesOpen) ui.messagesOpen = false;
      else if (ui.helpOpen) ui.helpOpen = false;
      else exitFullscreen();
    } else if (!action && /^[0-9]$/.test(e.key) && !primary && player.state.length > 0 && player.state.seekable) {
      player.seek((Number(e.key) / 10) * player.state.length);
    } else {
      // On macOS, ⌘ shortcuts belong to the menu bar, which runs them itself
      // (except ⌘ and a + key, which it doesn't take for ⌘=).
      if (!binding || (isMac && binding.includes("Cmd") && e.key !== "+")) return;
      if (action) {
        // Holding a key repeats it: fine for seeking, not for play/pause.
        if (!e.repeat || REPEATABLE.has(action.id)) run(action);
      } else if (binding === "Cmd+,") openSettings();
      else return;
    }
    e.preventDefault();
    wake();
  }

  const SCROLL_KEYS = new Set(["ArrowUp", "ArrowDown", "PageUp", "PageDown", "Home", "End"]);

  // The shortcut list takes focus while it's open, so it scrolls from the
  // keyboard, and gives it back after.
  function focusHelp(el: HTMLElement) {
    const before = document.activeElement as HTMLElement | null;
    el.focus();
    return () => before?.focus();
  }

  const MENU_KEYS: Record<string, "up" | "down" | "left" | "right" | "activate"> = {
    ArrowUp: "up", ArrowDown: "down", ArrowLeft: "left", ArrowRight: "right", Enter: "activate",
  };

  // Minutes left on the sleep timer, refreshed every few seconds.
  let now = $state(Date.now());
  $effect(() => {
    if (player.state.sleepAt === null) return;
    now = Date.now();
    const timer = setInterval(() => (now = Date.now()), 5000);
    return () => clearInterval(timer);
  });
  const sleepLeft = $derived(
    player.state.sleepAt !== null ? `${Math.max(1, Math.ceil((player.state.sleepAt - now) / 60000))} min` : player.state.sleepAfterItem ? "End of item" : null,
  );

  function answerResume(resume: boolean) {
    if (resume && resumePrompt !== null) invoke("resume_at", { ms: resumePrompt });
    player.offerResume(null);
  }

  function onVisibility() {
    // "Pause when minimised": hidden can also mean covered, so check.
    if (document.hidden && settings.value?.pauseWhenMinimized && player.playing) {
      appWindow.isMinimized().then((min) => {
        if (min) player.togglePause();
      });
    }
  }

  function runMenuAction(id: string) {
    const action = ACTION_BY_ID.get(id);
    if (!action) return;
    // A menu command chosen over Settings closes it first: what the
    // command opens would otherwise sit hidden under the modal.
    ui.settingsOpen = false;
    run(action);
    wake();
  }

  onMount(() => {
    const initialized = player.init();
    settings.load(false);
    wake();
    const stopInput = videoInput(host, wake);
    let cancelled = false;
    // Menu commands chosen before the player is ready (a launch with a file
    // plays before this page loads) wait in the core until it asks for them.
    initialized.finally(() => {
      if (cancelled) return;
      const listening = listen<string>("menu://action", (e) => runMenuAction(e.payload));
      unlisteners.push(listening);
      listening
        .then(() => invoke<string[]>("menu_ready"))
        .then((ids) => ids.forEach(runMenuAction))
        .catch(() => {});
    });
    let chromeTimer: ReturnType<typeof setTimeout> | undefined;
    const unlisteners: Promise<() => void>[] = [
      listen("ui://open-settings", () => {
        openSettings();
        wake();
      }),
    ];
    // Run non-essential listeners and background checks after the first paint
    // so they don't compete with initial frame rendering or startup IPCs.
    const raf = requestAnimationFrame(() => {
      if (cancelled) return;
      chromeTimer = setTimeout(() => {
        if (cancelled) return;
        readyForChrome = true;
        updater.start();
        unlisteners.push(
          jobs.start(),
          extensions.start(),
          shown.start(),
          getCurrentWebview().onDragDropEvent(({ payload }) => {
            if (payload.type === "enter" || payload.type === "over") dragOver();
            else if (payload.type === "leave") dragEnd();
            else if (payload.type === "drop") {
              dragEnd();
              // Files to convert or stream, not to play.
              if (ui.dialog === "convert" || ui.dialog === "stream") {
                jobs.dropped = payload.paths;
                return;
              }
              if (!theme.onboarded) theme.finishOnboarding();
              // Together, so subtitles go with the video dropped along with them.
              // If any dropped path is a folder, the backend emits `library://folders-changed`.
              void player.open(payload.paths);
            }
          }),
          // The native video view eats mouse moves, so the app forwards them.
          listen("native://pointer", wake),
          appWindow.onResized(async () => (ui.fullscreen = await appWindow.isFullscreen())),
        );
        appWindow.isFullscreen().then((fs) => {
          if (!cancelled) ui.fullscreen = fs;
        });
      }, 60);
    });
    return () => {
      cancelled = true;
      stopInput();
      cancelAnimationFrame(raf);
      clearTimeout(chromeTimer);
      clearTimeout(dropTimer);
      clearTimeout(idleTimer);
      idleTimer = undefined;
      unlisteners.forEach((p) => p.then((off) => off()));
    };
  });
</script>

<svelte:window onkeydown={onKeyDown} onkeydowncapture={(e) => (moving = FOCUS_KEYS.has(e.key))} onpointerdowncapture={() => (moving = false)} onfocusin={onFocusIn} onpointermove={wake} onpointerdown={wake} />
<svelte:document onvisibilitychange={onVisibility} />

<div class="app" class:home={!showPlayer && !expectingPlayer} class:video={expectingPlayer || (showPlayer && player.showsVideo)} class:hide-cursor={controlsHidden && !ui.mini} class:pannable={player.pannable && !ui.mini} class:fullscreen={ui.fullscreen} class:mini={ui.mini} class:prompting={(resumePrompt !== null && showPlayer) || (updater.prompt && !controlsHidden)} class:queue-open={ui.playlistOpen && showPlayer}>
  <div class="stage" inert={ui.settingsOpen || ui.helpOpen}>
  {#if !theme.onboarded}
    {#await import("./lib/Onboarding.svelte") then { default: Onboarding }}<Onboarding />{/await}
  {:else if ui.mini}
    {#await import("./lib/MiniPlayer.svelte") then { default: MiniPlayer }}<MiniPlayer {idle} />{/await}
  {:else if expectingPlayer}
    <div class="stage" role="presentation"></div>
  {:else if showPlayer}
    <div
      class="stage"
      data-picture
      role="presentation"
      onclick={videoClick}
      ondblclick={(e) => videoDoubleClick(e, toggleFullscreen)}
    ></div>
    {#await playerViewPromise ?? import("./lib/PlayerView.svelte") then { default: PlayerView }}
      <PlayerView hidden={controlsHidden} onfullscreen={toggleFullscreen} onadd={openFiles} menusWidth={playerMenus ? menusWidth : 0} />
    {/await}
    {#if playerMenus}{#await import("./lib/TitleBar.svelte") then { default: TitleBar }}<TitleBar {host} overlay hidden={controlsHidden} bind:width={menusWidth} />{/await}{/if}
  {:else}
    {#if !isMac}{#await import("./lib/TitleBar.svelte") then { default: TitleBar }}<TitleBar {host} />{/await}{/if}
    <Home onopen={openFiles} onopenfolder={openFolder} />
  {/if}

  {#if ui.messagesOpen && theme.onboarded}
    {#await import("./lib/MessagesPanel.svelte") then { default: MessagesPanel }}<MessagesPanel raised={showPlayer} />{/await}
  {/if}

  {#if resumePrompt !== null && showPlayer}
    <div class="resume" role="alertdialog" aria-label="Continue where you left off">
      <span>Continue from <b class="tnum">{formatTime(resumePrompt)}</b>?</span>
      <button class="btn pri" onclick={() => answerResume(true)}>Continue</button>
      <button class="btn" onclick={() => answerResume(false)}>Start over</button>
    </div>
  {/if}

  {#if updater.prompt && !controlsHidden && !ui.mini}
    <div class="update" role="alertdialog" aria-label="Update ready">
      <span><b>ReVLC {updater.state.version}</b> is ready. Restart to finish updating.</span>
      <button class="btn pri" onclick={updater.restart}>Restart now</button>
      <button class="btn" onclick={updater.later}>Later</button>
    </div>
  {/if}

  <div class="notices" aria-live="polite">
    {#each player.notices as notice (notice.id)}
      <div class="notice {notice.kind}" class:acting={notice.action}>{notice.text}{#if notice.action}<NoticeAction id={notice.id} action={notice.action} />{/if}</div>
    {/each}
  </div>

  {#if dropping}
    <div class="drop"><div>{#if ui.dialog === "convert"}Drop to convert{:else if ui.dialog === "stream"}Drop to stream{:else}Drop to play{#if player.active} · subtitle files are added to this video{/if}{/if}</div></div>
  {/if}

  {#if sleepLeft && showPlayer && !controlsHidden && !ui.mini}
    <button class="sleep tnum" class:captions={!isMac && !ui.fullscreen} data-tip="Sleep timer (click to turn off)" aria-label="Sleep timer: {sleepLeft}. Turn off" onclick={() => player.setSleepTimer(null)}><Moon size={13} />{sleepLeft}</button>
  {/if}

  {#if !ui.mini && (jobs.streams.length || (jobs.list.length && !controlsHidden))}
    {#await import("./lib/ActivityPills.svelte") then { default: ActivityPills }}
      <div class="pills" class:captions={!isMac && !ui.fullscreen} class:second={sleepLeft && showPlayer}><ActivityPills {controlsHidden} /></div>
    {/await}
  {/if}

  {#if jobs.recording.on && showPlayer && !ui.mini}
    {#await import("./lib/RecordingBadge.svelte") then { default: RecordingBadge }}<RecordingBadge since={jobs.recording.since} />{/await}
  {/if}

  {#if ui.mini && (jobs.streams.length || jobs.recording.on)}
    {#await import("./lib/MiniActivity.svelte") then { default: MiniActivity }}<MiniActivity />{/await}
  {/if}

  {#if ui.dialog === "url"}{#await import("./lib/UrlDialog.svelte") then { default: UrlDialog }}<UrlDialog />{/await}
  {:else if ui.dialog === "jump"}{#await import("./lib/JumpDialog.svelte") then { default: JumpDialog }}<JumpDialog />{/await}
  {:else if ui.dialog === "disc"}{#await import("./lib/DiscDialog.svelte") then { default: DiscDialog }}<DiscDialog />{/await}
  {:else if ui.dialog === "capture"}{#await import("./lib/CaptureDialog.svelte") then { default: CaptureDialog }}<CaptureDialog />{/await}
  {:else if ui.dialog === "info"}{#await import("./lib/MediaInfoDialog.svelte") then { default: MediaInfoDialog }}<MediaInfoDialog />{/await}
  {:else if ui.dialog === "subtitles"}{#await import("./lib/SubtitleSearch.svelte") then { default: SubtitleSearch }}<SubtitleSearch />{/await}
  {:else if ui.dialog === "convert"}{#await import("./lib/ConvertDialog.svelte") then { default: ConvertDialog }}<ConvertDialog />{/await}
  {:else if ui.dialog === "stream"}{#await import("./lib/StreamDialog.svelte") then { default: StreamDialog }}<StreamDialog />{/await}
  {:else if ui.dialog === "streams"}{#await import("./lib/StreamsDialog.svelte") then { default: StreamsDialog }}<StreamsDialog />{/await}
  {:else if ui.dialog === "jobs"}{#await import("./lib/JobsDialog.svelte") then { default: JobsDialog }}<JobsDialog />{/await}
  {:else if ui.dialog === "extensions"}{#await import("./lib/ExtensionsPanel.svelte") then { default: ExtensionsPanel }}<ExtensionsPanel />{/await}{/if}

  {#if Object.keys(extensions.dialogs).length}
    {#await import("./lib/ExtensionDialogs.svelte") then { default: ExtensionDialogs }}<ExtensionDialogs />{/await}
  {/if}
  </div>

  {#if !isMac && !ui.fullscreen && !ui.mini}{#await import("./lib/WindowControls.svelte") then { default: WindowControls }}<WindowControls hidden={controlsHidden} />{/await}{/if}

  {#if ui.settingsOpen}
    <div class="backdrop" role="presentation" tabindex="-1" {@attach focusHelp} onpointerdown={(e) => { if (e.target === e.currentTarget) ui.settingsOpen = false; }}>
      {#await import("./lib/SettingsApp.svelte") then { default: SettingsApp }}
        <SettingsApp modal onclose={() => (ui.settingsOpen = false)} />
      {/await}
    </div>
  {/if}

  {#if ui.helpOpen}
    <div class="backdrop" role="presentation" onpointerdown={() => (ui.helpOpen = false)}>
      <div class="help" role="dialog" aria-label="Keyboard shortcuts" tabindex="0" {@attach focusHelp} {@attach focusTrap}>
        <h2>Keyboard shortcuts</h2>
        <dl>
          {#each ACTIONS.filter((a) => bindings[a.id]) as a (a.id)}<dt>{formatBinding(bindings[a.id])}</dt><dd>{a.label}</dd>{/each}
          {#each FIXED_SHORTCUTS as [k, label]}<dt>{formatBinding(k)}</dt><dd>{label}</dd>{/each}
          {#if settings.value?.gestures}{#each gestureList() as [k, label]}<dt>{k}</dt><dd>{label}</dd>{/each}{/if}
        </dl>
      </div>
    </div>
  {/if}
</div>

<style>
  .app {
    position: fixed;
    inset: 0;
    background: var(--bg);
  }
  .app.video {
    background: transparent;
  }
  .hide-cursor,
  .hide-cursor :global(*) {
    cursor: none !important;
  }
  /* A picture larger than the window can be dragged. */
  .pannable:not(.hide-cursor) :global([data-picture]) {
    cursor: grab;
  }
  :global([data-panning]) .pannable:not(.hide-cursor) :global(*) {
    cursor: grabbing;
  }
  .stage {
    position: absolute;
    inset: 0;
  }
  .resume {
    position: absolute;
    top: 52px;
    left: 50%;
    transform: translateX(-50%);
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 8px 8px 8px 16px;
    border-radius: 12px;
    background: var(--panel);
    border: 1px solid var(--border);
    box-shadow: 0 10px 30px rgb(0 0 0 / 0.5);
    font-size: 13.5px;
    z-index: 45;
  }
  .resume .btn,
  .update .btn {
    height: 30px;
  }
  .update {
    position: absolute;
    top: 64px;
    right: 16px;
    display: flex;
    align-items: center;
    gap: 10px;
    min-height: 46px;
    padding: 8px 8px 8px 16px;
    border-radius: 12px;
    background: var(--panel);
    border: 1px solid var(--border);
    box-shadow: 0 10px 30px rgb(0 0 0 / 0.5);
    font-size: 13.5px;
    z-index: 45;
  }
  .sleep {
    position: absolute;
    top: 6px;
    right: 14px;
    display: inline-flex;
    align-items: center;
    gap: 5px;
    height: 22px;
    padding: 0 9px;
    border-radius: 11px;
    background: rgb(20 20 22 / 0.8);
    color: var(--muted);
    font-size: 12px;
    z-index: 3;
  }
  .sleep:hover {
    color: var(--text);
  }
  /* Left of the window buttons (120 px wide) in Windows and Linux title bars. */
  .sleep.captions {
    top: 7px;
    right: 134px;
  }
  /* The corner the sleep timer uses, or below it when that's on. */
  .pills {
    position: absolute;
    top: 6px;
    right: 14px;
    display: flex;
    gap: 6px;
    z-index: 3;
  }
  .pills.captions {
    top: 7px;
    right: 134px;
  }
  .pills.second {
    top: 34px;
  }
  /* The library's own buttons are at the top. */
  .app.home .pills {
    top: auto;
    bottom: 16px;
    right: 20px;
  }
  .notices {
    position: absolute;
    top: 52px;
    right: 20px;
    display: flex;
    flex-direction: column;
    align-items: flex-end;
    gap: 8px;
    pointer-events: none;
    z-index: 40;
  }
  /* Below the resume or update prompt, which use the same strip. */
  .app.prompting .notices {
    top: 124px;
  }
  /* Beside the queue, whose buttons are in that corner. */
  .app.queue-open .notices {
    right: 360px;
    left: 20px;
  }
  /* On the home screen the top right has the library's own buttons, and the
     sidebar has some at the bottom. */
  .app.home .notices {
    top: auto;
    bottom: 24px;
    left: 220px;
    right: 0;
    align-items: center;
  }
  .app.home:has(.pills) .notices {
    bottom: 52px;
  }
  /* The mini player has room for one short line. */
  .app.mini .notices {
    top: 8px;
    right: 8px;
    bottom: auto;
    left: 8px;
    transform: none;
    align-items: center;
  }
  .app.mini .notice {
    max-width: 100%;
    box-sizing: border-box;
    padding: 5px 10px;
    font-size: 12px;
  }
  .app.mini .resume {
    top: auto;
    bottom: 8px;
    flex-wrap: wrap;
    justify-content: center;
    gap: 6px;
    width: calc(100% - 16px);
    max-width: 340px;
    box-sizing: border-box;
    padding: 6px;
    font-size: 12px;
  }
  .app.mini .resume .btn {
    height: 26px;
    padding: 0 10px;
    font-size: 12px;
  }
  /* Clear of the seek line, where there's room. */
  @media (min-height: 160px) {
    .app.mini .resume {
      bottom: 34px;
    }
  }
  .notice {
    max-width: 420px;
    padding: 8px 13px;
    border-radius: 9px;
    background: rgb(20 20 22 / 0.88);
    font-size: 13px;
  }
  .notice.acting {
    display: flex;
    align-items: center;
    gap: 14px;
    padding: 6px 6px 6px 14px;
    background: var(--panel);
    border: 1px solid var(--border);
    box-shadow: 0 10px 30px rgb(0 0 0 / 0.5);
  }
  .notice.osd {
    font-size: 14px;
    font-weight: 600;
  }
  .notice.error {
    background: rgb(130 24 34 / 0.95);
  }
  .drop {
    position: fixed;
    inset: 12px;
    display: grid;
    place-items: center;
    border: 2px dashed var(--acc);
    border-radius: 18px;
    background: rgb(0 0 0 / 0.65);
    font-size: 15px;
    font-weight: 600;
    z-index: 60;
    pointer-events: none;
  }
  .backdrop {
    position: fixed;
    inset: 0;
    display: grid;
    place-items: center;
    background: rgb(0 0 0 / 0.55);
    z-index: 50;
  }
  .help {
    padding: 22px 26px;
    border-radius: 16px;
    background: var(--panel);
    border: 1px solid var(--border);
    max-height: 80vh;
    overflow-y: auto;
    outline: none;
  }
  .help h2 {
    margin: 0 0 14px;
    font-size: 17px;
  }
  dl {
    display: grid;
    grid-template-columns: auto auto;
    gap: 7px 28px;
    margin: 0;
    font-size: 13px;
  }
  dt {
    font-weight: 600;
  }
  dd {
    margin: 0;
    color: var(--muted);
  }
</style>
