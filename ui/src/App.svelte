<script lang="ts">
  import { onMount, tick, untrack } from "svelte";
  import { invoke } from "@tauri-apps/api/core";
  import { listenHere as listen } from "./lib/events";
  import { getCurrentWindow } from "@tauri-apps/api/window";
  import { getCurrentWebview } from "@tauri-apps/api/webview";
  import { open as openDialog } from "@tauri-apps/plugin-dialog";
  import Home from "./lib/Home.svelte";
  import NoticeAction from "./lib/NoticeAction.svelte";
  import { addFolder } from "./lib/addFolder";
  import { getBootData } from "./lib/boot";
  import { isMac } from "./lib/platform";
  import { choiceKeys } from "./lib/choiceKeys";
  import { blurActiveElement, isKeyboardFocus, noteFocusIn, noteKeyDown, notePointerDown, notePointerUp, rememberFocus } from "./lib/focusTrap";
  import { player, isSubtitle, cleanTitle } from "./lib/player.svelte";
  import { ACTIONS, ACTION_BY_ID, REPEATABLE, NEEDS_ROOM, effectiveBindings, eventBinding, syncMenu, type Action, type Host } from "./lib/actions";
  import { jobs } from "./lib/jobs.svelte";
  import { readFullscreen, setFullscreen } from "./lib/fullscreen";
  import { leaveMini } from "./lib/mini.svelte";
  import { settings } from "./lib/settings.svelte";
  import { theme } from "./lib/theme.svelte";
  import { ui } from "./lib/ui.svelte";
  import { updater } from "./lib/updater.svelte";
  import { extensions } from "./lib/extensions.svelte";
  import { shown } from "./lib/shown.svelte";
  import { videoClick, videoDoubleClick } from "./lib/videoClick";
  import { videoInput } from "./lib/videoInput";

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

  const showPlayer = $derived(theme.onboarded && (player.showing));
  // On direct file launches (CLI/Finder), avoid flashing Home for a frame before
  // `snapshot` confirms active playback, and start loading PlayerView immediately.
  const expectingPlayer = $derived(!player.initialized && Boolean(getBootData()?.hasLaunchFiles));
  const playerViewPromise = getBootData()?.hasLaunchFiles ? import("./lib/PlayerView.svelte") : null;
  // Hide the controls and cursor while a picture plays and the mouse is still.
  // In a disc's menu also with the mouse on them: its buttons can be underneath.
  const controlsHidden = $derived(
    idle && player.playing && player.showsVideo && (!ui.overControls || player.inMenu) && ui.openMenus === 0 && ui.side === null && !ui.settingsOpen,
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
    if ((player.showing) && !theme.onboarded) theme.finishOnboarding();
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
    // An add-on's is about the video that was playing.
    if (untrack(() => ui.side)?.includes(":")) ui.side = null;
    if (wasShowingPlayer) {
      wasShowingPlayer = false;
      player.loadHistory();
      // The list on screen stays while this runs; it rescans if the last scan is old.
      player.loadLibrary(false);
    }
  });

  // The mini player has no room for the panel an extension offers others in.
  $effect(() => {
    if (player.failed && ui.mini) player.notify("error", untrack(() => `This ${player.state.failure?.kind ?? "link"} didn't play. See the full window for more`));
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
  const host: Host = { openFiles: () => openFiles(), openFolder: addFolder, toggleFullscreen: () => toggleFullscreen() };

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

  // "Start in fullscreen": once each time an item is opened, when its video appears.
  let fullscreenedFor: string | null = null;
  $effect(() => {
    if (showPlayer) return;
    // At once, or one opened again right away would count as the same.
    if (player.state.state !== "ended") {
      fullscreenedFor = null;
      return;
    }
    // One that repeats is over only for a moment, and stays as it is.
    const timer = setTimeout(() => (fullscreenedFor = null), 1000);
    return () => clearTimeout(timer);
  });
  $effect(() => {
    const uri = currentUri;
    const start = settings.value?.startFullscreen || player.startFullscreen;
    if (!uri || !showPlayer || !player.state.hasVideo || !start || fullscreenedFor === uri) return;
    fullscreenedFor = uri;
    // The next video in the mini player stays in it.
    if (ui.mini) return;
    void setFullscreen(true);
  });

  // Fullscreen entered with a video on goes when that's closed or over; on Home, it stays.
  let fullscreenForVideo = false;
  $effect(() => {
    fullscreenForVideo = ui.fullscreen && untrack(() => showPlayer);
  });
  $effect(() => {
    if (!ui.fullscreen || showPlayer || !fullscreenForVideo) return;
    // One that ended may have another of the queue after it, on a slow drive not at once.
    const timer = setTimeout(() => setFullscreen(false), player.state.state === "ended" ? 1000 : 100);
    return () => clearTimeout(timer);
  });

  // Keyed on the URI: the item object is rebuilt when, e.g., its title is updated.
  const currentUri = $derived(player.current?.uri ?? null);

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

  /** Asks for files and plays them, or adds them to the end of the queue. */
  async function openFiles(add = false) {
    const files = await openDialog({ multiple: true, title: add ? "Add to queue" : "Open media" });
    if (!files) return;
    const list = Array.isArray(files) ? files : [files];
    // Together, so subtitles go with the video opened along with them.
    // Subtitles alone go to what's playing, not in the queue.
    if (add && !list.every(isSubtitle)) await player.enqueue(list);
    else await player.open(list, !add);
  }

  async function toggleFullscreen() {
    if (ui.mini) return leaveMini(true);
    await setFullscreen();
  }

  async function run(action: Action) {
    if (ui.mini && NEEDS_ROOM.has(action.id)) await leaveMini();
    action.run(host);
  }

  async function openSettings() {
    await leaveMini();
    ui.helpOpen = false;
    ui.settingsOpen = true;
  }

  // Clicking a player control mustn't leave DOM focus parked on it, or the next
  // shortcut key (such as Space) lights up :focus-visible on that button or gets
  // swallowed by a range input. Keyboard navigation (Tab / arrows) is unaffected.
  const PLAYER_POINTER_BUTTON = 'button, [role="button"], [role="switch"], [role="radio"], [role="tab"]';
  const MODAL_SELECTOR = '[aria-modal="true"], [role="alertdialog"], .ext';
  let pointerRange: HTMLInputElement | null = null;
  let pendingRangeBlur: (() => boolean) | null = null;

  function onWindowMouseDown(e: MouseEvent) {
    if (e.button !== 0 || !showPlayer || ui.dialog || ui.settingsOpen || ui.helpOpen) return;
    if (!(e.target instanceof Element) || e.target.closest(MODAL_SELECTOR)) return;
    const control = e.target.closest(PLAYER_POINTER_BUTTON);
    if (!control || control.matches('[role="combobox"]')) return;
    // Blur any previously focused element (e.g. a search or options input that
    // saves on blur) before preventing focus from landing on the clicked button.
    blurActiveElement();
    e.preventDefault();
  }

  function onWindowPointerDownCapture(e: PointerEvent) {
    notePointerDown();
    if (showPlayer && !ui.dialog && !ui.settingsOpen && !ui.helpOpen && e.target instanceof HTMLInputElement && e.target.type === "range" && !e.target.closest(MODAL_SELECTOR)) {
      pointerRange = e.target;
    } else {
      pointerRange = null;
    }
  }

  function onWindowPointerUp() {
    notePointerUp();
    const range = pointerRange;
    pointerRange = null;
    if (!range) return;
    let done = false;
    const finish = () => {
      if (done) return false;
      done = true;
      pendingRangeBlur = null;
      if (document.activeElement === range) {
        range.blur();
        return true;
      }
      return false;
    };
    pendingRangeBlur = finish;
    // Run after mouseup/change/click so range onchange handlers still fire first.
    setTimeout(finish, 0);
  }

  function onWindowBlur() {
    notePointerUp();
    pointerRange = null;
  }

  function onKeyDown(e: KeyboardEvent) {
    const blurredRange = pendingRangeBlur?.() ?? false;
    // The player's menus have the arrow keys for their rows.
    if (!ui.menu && choiceKeys(e)) return wake();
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
    const target = (blurredRange ? document.body : e.target) as HTMLElement | null;
    if (target?.closest("input, select, textarea")) return;
    // Space and Return press the button the keyboard is on (a favourite's
    // star, say) rather than play or pause. A button that was only clicked
    // doesn't keep them: Space after clicking Mute still pauses.
    if ((e.key === " " || e.key === "Enter") && !e.metaKey && !e.ctrlKey && !e.altKey && isKeyboardFocus(target) && target?.matches("button, a[href], [role=button]")) return;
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
      else if (ui.side !== null) ui.side = null;
      else if (ui.helpOpen) ui.helpOpen = false;
      else setFullscreen(false);
    } else if (!action && /^[0-9]$/.test(e.key) && !primary && player.state.length > 0 && player.state.seekable) {
      player.seekTo((Number(e.key) / 10) * player.state.length);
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

  // Settings and the shortcut list take the focus, here until they've
  // loaded, and give it back after.
  function holdFocus(el: HTMLElement) {
    const restore = rememberFocus();
    el.focus();
    // Once what's behind isn't inert any more, unless something else has it by then.
    return () => void tick().then(() => restore(() => document.activeElement === document.body));
  }

  const MENU_KEYS: Record<string, "up" | "down" | "left" | "right" | "activate"> = {
    ArrowUp: "up", ArrowDown: "down", ArrowLeft: "left", ArrowRight: "right", Enter: "activate",
  };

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
      listen("ui://open-addons", () => {
        void leaveMini().then(extensions.openAddons);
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
          appWindow.onResized(readFullscreen),
        );
        void readFullscreen();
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

<svelte:window
  onkeydown={onKeyDown}
  onkeydowncapture={noteKeyDown}
  onmousedown={onWindowMouseDown}
  onpointerdowncapture={onWindowPointerDownCapture}
  onpointerup={onWindowPointerUp}
  onpointercancel={onWindowPointerUp}
  onblur={onWindowBlur}
  onfocusin={noteFocusIn}
  onpointermove={wake}
  onpointerdown={wake}
/>
<svelte:document onvisibilitychange={onVisibility} />

<div class="app" class:home={!showPlayer && !expectingPlayer} class:video={expectingPlayer || (showPlayer && player.showsVideo)} class:hide-cursor={controlsHidden && !ui.mini} class:pannable={player.pannable && !ui.mini} class:fullscreen={ui.fullscreen} class:mini={ui.mini} class:beside={showPlayer && !ui.mini && ui.side !== null && ui.side !== "messages"}>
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
      <PlayerView hidden={controlsHidden} onfullscreen={toggleFullscreen} onadd={() => openFiles(true)} />
    {/await}
  {:else}
    {#if !isMac}{#await import("./lib/TitleBar.svelte") then { default: TitleBar }}<TitleBar {host} />{/await}{/if}
    <Home onopen={() => openFiles()} onopenfolder={addFolder} />
  {/if}

  {#if ui.side === "messages" && theme.onboarded}
    {#await import("./lib/MessagesPanel.svelte") then { default: MessagesPanel }}<MessagesPanel raised={showPlayer} />{/await}
  {/if}

  <div class="notices" aria-live="polite">
    {#if player.skippedToShow.length && !ui.mini}{#await import("./lib/SkippedCard.svelte") then { default: SkippedCard }}<SkippedCard hidden={controlsHidden} />{/await}{/if}
    {#each player.notices as notice (notice.id)}
      <div class="notice {notice.kind}" class:acting={notice.action}>{notice.text}{#if notice.action}<NoticeAction id={notice.id} action={notice.action} />{/if}</div>
    {/each}
  </div>

  {#if dropping}
    <div class="drop"><div>{#if ui.dialog === "convert"}Drop to convert{:else if ui.dialog === "stream"}Drop to stream{:else}Drop to play{#if player.active} · subtitle files are added to this video{/if}{/if}</div></div>
  {/if}

  {#if !ui.mini && showPlayer && (jobs.streams.length || jobs.list.length || jobs.recording.on || player.state.sleepAt !== null || player.state.sleepAfterItem)}
    {#await import("./lib/StatusLabels.svelte") then { default: StatusLabels }}<StatusLabels {controlsHidden} />{/await}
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
  {:else if ui.dialog === "extensions"}{#await import("./lib/ExtensionsPanel.svelte") then { default: ExtensionsPanel }}<ExtensionsPanel />{/await}
  {:else if ui.dialog === "about"}{#await import("./lib/AboutDialog.svelte") then { default: AboutDialog }}<AboutDialog />{/await}{/if}

  {#if Object.keys(extensions.dialogs).length}
    {#await import("./lib/ExtensionDialogs.svelte") then { default: ExtensionDialogs }}<ExtensionDialogs />{/await}
  {/if}
  </div>

  {#if !isMac && !(ui.fullscreen && showPlayer) && !ui.mini}{#await import("./lib/WindowControls.svelte") then { default: WindowControls }}<WindowControls hidden={controlsHidden} />{/await}{/if}

  {#if ui.settingsOpen}
    <div class="backdrop" role="presentation" tabindex="-1" {@attach holdFocus} onpointerdown={(e) => { if (e.target === e.currentTarget) ui.settingsOpen = false; }}>
      {#await import("./lib/SettingsApp.svelte") then { default: SettingsApp }}
        <SettingsApp modal onclose={() => (ui.settingsOpen = false)} />
      {/await}
    </div>
  {/if}

  {#if ui.helpOpen}
    <div class="backdrop" role="presentation" tabindex="-1" {@attach holdFocus} onpointerdown={(e) => { if (e.target === e.currentTarget) ui.helpOpen = false; }}>
      {#await import("./lib/HelpDialog.svelte") then { default: HelpDialog }}<HelpDialog {bindings} />{/await}
    </div>
  {/if}
</div>

<style>
  .app {
    position: fixed;
    inset: 0;
    /* One pixel of the player's controls: 1px in a window of the usual size,
       and up to 1.6px on a large screen, seen from further away. It grows
       more slowly than the window, so the picture gains the most. */
    --u: clamp(1px, calc(0.6px + 0.4 * min(100vw / 1280, 100vh / 720)), 1.6px);
    /* The player's top row. Its middle is the window buttons': on macOS
       they're moved there (trafficLightPosition), and Windows' own are 36px high. */
    --top: 48px;
    /* From the bottom of the window to clear of the control bar. */
    --bar: calc(78 * var(--u));
    /* The width of a panel beside the video. */
    --side: min(380px, calc(100% - 24px));
    background: var(--bg);
  }
  .app.fullscreen {
    --top: calc(48 * var(--u));
  }
  :global([data-platform="windows"]) .app:not(.fullscreen) {
    --top: calc(36 * var(--u));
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
  .notices {
    position: absolute;
    top: max(52px, var(--top));
    right: 20px;
    display: flex;
    flex-direction: column;
    align-items: flex-end;
    gap: 8px;
    pointer-events: none;
    z-index: 40;
  }
  /* Left of the panel beside the video. */
  .app.beside .notices {
    right: calc(var(--side) + 28px);
    max-width: calc(100% - var(--side) - 44px);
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
  .notice {
    max-width: 420px;
    padding: 8px 13px;
    border-radius: 9px;
    background: rgb(20 20 22 / 0.88);
    font-size: 13px;
    overflow-wrap: anywhere;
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
</style>
