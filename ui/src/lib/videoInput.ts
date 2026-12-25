import { invoke } from "@tauri-apps/api/core";
import { ACTION_BY_ID, type Host } from "./actions";
import { isWindows } from "./platform";
import { player } from "./player.svelte";
import { settings, type Wheel } from "./settings.svelte";
import { ui } from "./ui.svelte";
import { closedMenu } from "./videoClick";

// What the mouse and trackpad do over the picture, beyond clicking it
// (videoClick.ts): scrolling, pinching, dragging a zoomed picture, VLC's
// mouse gestures, and pointing at DVD and Blu-ray menus.

/** On the picture itself or the audio screen: not a control, panel, menu or dialog. */
function onPicture(target: EventTarget | null) {
  const el = target as Element | null;
  return !!el?.matches?.("[data-picture]") || !!el?.closest?.("[data-backdrop]");
}

/** The strip with the title is over the picture too, except its buttons. */
const onTitle = (target: EventTarget | null) => !!(target as Element | null)?.closest?.(".player [data-tauri-drag-region]") && !(target as Element).closest("button");

/** The mini player's picture or cover. Dragging that moves the window, so
 *  there only the wheel does something, as in the full window. */
function onMini(target: EventTarget | null) {
  const el = target as Element | null;
  return !!el?.matches?.(".mini") || !!el?.closest?.("[data-backdrop]");
}

/** Disc menus have buttons all over, so between the controls counts as well. */
const onDiscMenu = (target: EventTarget | null) =>
  player.inMenu && !!(target as Element | null)?.closest?.(".player, [data-picture]") && !(target as Element).closest("button, input, .menu");

const spot = (e: { clientX: number; clientY: number }) => ({ x: e.clientX / innerWidth, y: e.clientY / innerHeight });

/** Sends one value at a time. Those that arrive meanwhile become one. */
function coalesced<T>(send: (value: T) => Promise<unknown>, merge: (waiting: T, value: T) => T) {
  let waiting: T | undefined;
  let sending = false;
  return async (value: T) => {
    waiting = waiting === undefined ? value : merge(waiting, value);
    if (sending) return;
    sending = true;
    while (waiting !== undefined) {
      const next: T = waiting;
      waiting = undefined;
      await send(next).catch(() => {});
    }
    sending = false;
  };
}

const zoomBy = coalesced(
  (z: { factor: number; x: number; y: number }) => player.zoomBy(z.factor, z.x, z.y),
  (a, b) => ({ ...b, factor: a.factor * b.factor }),
);
const panBy = coalesced(
  (p: { dx: number; dy: number }) => invoke("pan_picture", p),
  (a, b) => ({ dx: a.dx + b.dx, dy: a.dy + b.dy }),
);
const point = coalesced(
  (p: { x: number; y: number; click: boolean }) => invoke("menu_pointer", p),
  // Moving on after a click mustn't lose the click.
  (a, b) => (a.click ? a : b),
);

// A mouse notch is one step: about 40 px, but 100 in WebView2. Trackpads send
// many small deltas, which add up to steps. What's left over is dropped once
// scrolling pauses.
const WHEEL_STEP = isWindows ? 100 : 32;
const WHEEL_PAUSE_MS = 400;

type Direction = "L" | "R" | "U" | "D";

/** VLC's gestures (its modules/control/gestures.c), as action ids. */
const GESTURES: Record<string, string> = {
  L: "seekBack", R: "seekForward", U: "volumeUp", D: "volumeDown",
  LR: "playPause", RL: "playPause", UD: "mute", DU: "mute",
  LU: "slower", RU: "faster", LD: "previous", RD: "next",
  UR: "cycleAudio", DR: "cycleSubtitles", UL: "fullscreen", DL: "quit",
};
/** How far a stroke goes before it counts, as VLC's "Motion threshold". */
const STROKE = 30;
/** Moving less than this while pressing is still a click. */
const DRAG = 4;

const ARROWS: Record<Direction, string> = { L: "←", R: "→", U: "↑", D: "↓" };
const GESTURE_LABELS: Record<string, string> = { cycleSubtitles: "Next subtitle track", quit: "Quit" };

/** The gestures for the shortcut list: what to draw, and what it does. */
export const gestureList = (): [string, string][] =>
  ["L", "R", "U", "D", "LR", "UD", "LU", "RU", "LD", "RD", "UR", "DR", "UL", "DL"].map((g) => [
    `Draw ${[...g].map((d) => ARROWS[d as Direction]).join(" ")}`,
    GESTURE_LABELS[GESTURES[g]] ?? ACTION_BY_ID.get(GESTURES[g])!.label,
  ]);

/** Listens until the returned function is called. `wake` shows the controls. */
export function videoInput(host: Host, wake: () => void) {
  let scroll = { sideways: false, total: 0, at: -Infinity, dx: 0, dy: 0 };

  function onWheel(e: WheelEvent) {
    if (ui.mini ? !onMini(e.target) : !onPicture(e.target) && !onTitle(e.target)) return;
    const lines = e.deltaMode === 1 ? WHEEL_STEP : e.deltaMode === 2 ? 400 : 1;
    const [dx, dy] = [e.deltaX * lines, e.deltaY * lines];
    // Ctrl (⌘ on a Mac) and the wheel zoom, and WebView2 reports a trackpad
    // pinch that way. A notch is one tenth, as VLC's zoom keys.
    if (e.ctrlKey || e.metaKey) {
      e.preventDefault();
      if (dy && !ui.mini) void zoomBy({ factor: Math.exp(-Math.max(-10, Math.min(10, dy)) / 100), ...spot(e) });
      return;
    }
    wake();
    // Fingers never move perfectly straight: the way a scroll starts decides
    // what it does, until it clearly goes the other way.
    // Judged by the last few events, as a slow scroll moves a pixel at a time.
    if (e.timeStamp - scroll.at > WHEEL_PAUSE_MS) scroll = { sideways: Math.abs(dx) > Math.abs(dy), total: 0, at: 0, dx: 0, dy: 0 };
    const other = (x: number, y: number) => (scroll.sideways ? Math.abs(y) > 2 * Math.abs(x) + 4 : Math.abs(x) > 2 * Math.abs(y) + 4);
    scroll.at = e.timeStamp;
    scroll.dx = scroll.dx * 0.8 + dx;
    scroll.dy = scroll.dy * 0.8 + dy;
    if (other(dx, dy) || other(scroll.dx, scroll.dy)) {
      scroll = { sideways: !scroll.sideways, total: 0, at: e.timeStamp, dx, dy };
    }
    const mode: Wheel = (scroll.sideways ? settings.value?.wheelHorizontal : settings.value?.wheel) ?? (scroll.sideways ? "seek" : "volume");
    if (mode === "none") return;
    // Up and right turn it up or jump forward.
    scroll.total += scroll.sideways ? dx : -dy;
    const steps = Math.trunc(scroll.total / WHEEL_STEP);
    if (steps === 0) return;
    scroll.total -= steps * WHEEL_STEP;
    if (mode === "volume") {
      player.setVolume(player.state.volume + steps * 5);
      player.notify("osd", `Volume ${player.state.volume}%`);
    } else if (player.state.seekable) {
      player.seekBy(steps * 5_000 * (mode === "seekreversed" ? -1 : 1));
    }
  }

  // A pinch on a Mac's trackpad: WebKit's own events, not in the DOM typings.
  let pinch: { scale: number } | null = null;
  function onPinch(event: Event) {
    const e = event as MouseEvent & { scale: number };
    if (e.type === "gestureend") return void (pinch = null);
    if (e.type === "gesturestart") pinch = !ui.mini && (onPicture(e.target) || onTitle(e.target)) ? { scale: 1 } : null;
    if (!pinch) return;
    e.preventDefault();
    if (e.scale > 0 && e.scale !== pinch.scale) {
      void zoomBy({ factor: e.scale / pinch.scale, ...spot(e) });
      pinch.scale = e.scale;
    }
  }

  interface Press {
    id: number;
    target: Element;
    does: "pan" | "gesture";
    /** Where the last stroke or move ended. */
    x: number;
    y: number;
    moved: boolean;
    strokes: Direction[];
  }
  let press: Press | null = null;
  /** The press was a drag: the click that follows it isn't one. */
  let dragged = false;

  function release() {
    press = null;
    delete document.documentElement.dataset.panning;
  }

  /** The press ends elsewhere, so no click follows it. */
  function letGo() {
    release();
    dragged = false;
  }

  function onPointerDown(e: PointerEvent) {
    dragged = false;
    release();
    if (ui.mini || !onPicture(e.target)) return;
    const trigger = { left: 0, middle: 1, right: 2 }[settings.value?.gestureButton ?? "left"];
    // A picture larger than the window is there to be moved, so with the
    // left button that comes before gestures.
    const does = e.button === 0 && player.pannable ? "pan" : settings.value?.gestures && e.button === trigger ? "gesture" : null;
    if (does) press = { id: e.pointerId, target: e.target as Element, does, x: e.clientX, y: e.clientY, moved: false, strokes: [] };
  }

  function onPointerMove(e: PointerEvent) {
    if (onDiscMenu(e.target) && !press?.moved) void point({ ...spot(e), click: false });
    if (press?.id !== e.pointerId) return;
    const [dx, dy] = [e.clientX - press.x, e.clientY - press.y];
    const far = press.does === "pan" && press.moved ? 0 : press.does === "pan" ? DRAG : STROKE;
    const across = Math.abs(dx) > far;
    const along = Math.abs(dy) > far;
    if (!across && !along) return;
    if (!press.moved) {
      press.moved = dragged = true;
      // Follows the mouse over the controls and out of the window.
      press.target.setPointerCapture(e.pointerId);
    }
    [press.x, press.y] = [e.clientX, e.clientY];
    if (press.does === "pan") {
      document.documentElement.dataset.panning = "";
      void panBy({ dx: dx / innerWidth, dy: dy / innerHeight });
      return;
    }
    // Up or down wins when it's both, as in VLC.
    const stroke = along ? (dy < 0 ? "U" : "D") : dx < 0 ? "L" : "R";
    if (press.strokes.at(-1) !== stroke) press.strokes.push(stroke);
  }

  function onPointerUp(e: PointerEvent) {
    // Only the left button clicks.
    if (e.button !== 0) dragged = false;
    if (press?.id !== e.pointerId) return;
    const action = GESTURES[press.strokes.join("")];
    release();
    if (!action || !player.active) return;
    if (action === "cycleSubtitles") void player.cycle("subtitles");
    else if (action === "quit") void invoke("app_menu_item", { id: "quit" });
    else ACTION_BY_ID.get(action)?.run(host);
  }

  function onClick(e: MouseEvent) {
    const afterDrag = dragged;
    dragged = false;
    // The keyboard's clicks have no count.
    if (afterDrag && e.detail > 0) {
      e.stopPropagation();
      return;
    }
    // In a disc's menu a click chooses rather than pauses. The second click
    // of a double click is for fullscreen.
    if (!onDiscMenu(e.target) || player.closeStrip) return;
    e.stopPropagation();
    if (e.detail <= 1 && !closedMenu()) void point({ ...spot(e), click: true });
  }

  // Windows starts scrolling by itself on a middle press otherwise.
  function onMouseDown(e: MouseEvent) {
    if (e.button === 1 && onPicture(e.target)) e.preventDefault();
  }

  const listening = new AbortController();
  const { signal } = listening;
  window.addEventListener("wheel", onWheel, { signal, passive: false });
  for (const type of ["gesturestart", "gesturechange", "gestureend"]) window.addEventListener(type, onPinch, { signal, passive: false });
  window.addEventListener("pointerdown", onPointerDown, { signal });
  window.addEventListener("pointermove", onPointerMove, { signal });
  window.addEventListener("pointerup", onPointerUp, { signal });
  window.addEventListener("pointercancel", letGo, { signal });
  window.addEventListener("blur", letGo, { signal });
  window.addEventListener("lostpointercapture", (e) => press?.id === e.pointerId && letGo(), { signal });
  window.addEventListener("mousedown", onMouseDown, { signal });
  // Before the picture's own click handler.
  window.addEventListener("click", onClick, { signal, capture: true });
  return () => {
    release();
    listening.abort();
  };
}
