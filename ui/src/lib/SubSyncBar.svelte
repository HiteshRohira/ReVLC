<script lang="ts">
  import { untrack } from "svelte";
  import { AudioLines, Captions, RotateCcw, Undo2, X } from "@lucide/svelte";
  import { player } from "./player.svelte";
  import { ui } from "./ui.svelte";

  type TapKind = "heard" | "saw";

  interface PendingTap {
    kind: TapKind;
    perfAt: number;
    mediaAt: number;
    rate: number;
    continuous: boolean;
  }

  const MAX_DELAY_MS = 60_000;
  /** Maximum drift between media clock and wall clock before treating as a seek/jump. */
  const JUMP_THRESHOLD_MS = 650;

  let pending = $state<PendingTap | null>(null);
  let liveElapsedMs = $state(0);
  let undoDelay = $state<number | null>(null);
  let feedback = $state<string | null>(null);

  // Optimistic delay mirrors our last setSubtitleDelay call until the backend
  // emits an updated player://state.
  let optimisticDelay = $state<number | null>(null);
  let lastBackendDelay = untrack(() => player.state.subtitleDelay);
  $effect(() => {
    const backend = player.state.subtitleDelay;
    if (backend !== lastBackendDelay) {
      lastBackendDelay = backend;
      optimisticDelay = null;
    }
  });
  const currentDelay = $derived(optimisticDelay ?? player.state.subtitleDelay);

  // Close automatically if playback stops.
  $effect(() => {
    if (!player.active) ui.subSyncOpen = false;
  });

  // Reset pending state when switching to a different video.
  let lastUri = untrack(() => player.current?.uri ?? null);
  $effect(() => {
    const uri = player.current?.uri ?? null;
    if (uri !== lastUri) {
      lastUri = uri;
      pending = null;
      undoDelay = null;
      feedback = null;
      optimisticDelay = null;
    }
  });

  // Track whether playback remains continuous (same rate, playing, no seeks)
  // while waiting for the second tap.
  $effect(() => {
    const playState = player.state.state;
    const rate = player.state.rate;
    const time = player.state.time;
    const p = untrack(() => pending);
    if (!p || !p.continuous) return;
    if (playState !== "playing" || rate !== p.rate) {
      p.continuous = false;
      return;
    }
    if (time !== p.mediaAt) {
      const expected = p.mediaAt + (performance.now() - p.perfAt) * p.rate;
      if (Math.abs(time - expected) > JUMP_THRESHOLD_MS) p.continuous = false;
    }
  });

  // Live ticking offset while a first tap is pending.
  $effect(() => {
    const p = pending;
    if (!p) {
      liveElapsedMs = 0;
      return;
    }
    const update = () => {
      liveElapsedMs = p.continuous && player.state.state === "playing"
        ? Math.max(0, (performance.now() - p.perfAt) * p.rate)
        : Math.abs(player.state.time - p.mediaAt);
    };
    update();
    const timer = setInterval(update, 100);
    return () => clearInterval(timer);
  });

  function fmtDelay(ms: number) {
    const normalized = ms === 0 ? 0 : ms;
    return `${normalized > 0 ? "+" : ""}${(normalized / 1000).toFixed(2)} s`;
  }

  function fmtOffset(ms: number) {
    return `${(Math.abs(ms) / 1000).toFixed(2)} s`;
  }

  function applyDelay(nextMs: number) {
    const clamped = Math.max(-MAX_DELAY_MS, Math.min(MAX_DELAY_MS, Math.round(nextMs / 10) * 10)) || 0;
    optimisticDelay = clamped;
    void player.setSubtitleDelay(clamped);
    return clamped;
  }

  function tap(kind: TapKind) {
    const nowPerf = performance.now();
    const nowMedia = player.state.time;
    const playingNow = player.state.state === "playing";

    if (!pending || pending.kind === kind) {
      pending = {
        kind,
        perfAt: nowPerf,
        mediaAt: nowMedia,
        rate: player.state.rate,
        continuous: playingNow,
      };
      feedback = null;
      return;
    }

    const first = pending;
    pending = null;

    const wallElapsed = (nowPerf - first.perfAt) * first.rate;
    const mediaElapsed = nowMedia - first.mediaAt;
    const continuous =
      first.continuous &&
      playingNow &&
      player.state.rate === first.rate &&
      (nowMedia === first.mediaAt || Math.abs(mediaElapsed - wallElapsed) <= JUMP_THRESHOLD_MS);

    const elapsed = continuous ? wallElapsed : mediaElapsed;
    // Heard first then saw => subtitle was late => negative delta (shift earlier).
    // Saw first then heard => subtitle was early => positive delta (shift later).
    const rawDelta = first.kind === "heard" ? -elapsed : elapsed;
    const deltaMs = Math.round(rawDelta / 10) * 10;

    const prev = currentDelay;
    const next = applyDelay(prev + deltaMs);
    const applied = next - prev;
    if (applied !== 0) {
      undoDelay = prev;
      feedback = `Shifted ${fmtOffset(applied)} ${applied < 0 ? "earlier" : "later"} · Delay ${fmtDelay(next)}`;
    } else {
      feedback = `No change · Delay ${fmtDelay(next)}`;
    }
  }

  function cancelPending() {
    pending = null;
  }

  function undo() {
    if (undoDelay === null) return;
    const restored = applyDelay(undoDelay);
    undoDelay = null;
    feedback = `Restored delay to ${fmtDelay(restored)}`;
  }

  function reset() {
    if (currentDelay === 0) return;
    undoDelay = currentDelay;
    applyDelay(0);
    feedback = "Subtitle delay reset to 0.00 s";
  }

  function close() {
    pending = null;
    ui.subSyncOpen = false;
  }

  function onKeyDown(e: KeyboardEvent) {
    if (ui.settingsOpen || ui.helpOpen || ui.dialog || ui.menu !== null || ui.openMenus > 0) return;
    const target = e.target as HTMLElement | null;
    if (target?.closest("input, select, textarea")) return;

    if (e.key === "Escape" && pending !== null) {
      e.preventDefault();
      e.stopImmediatePropagation();
      cancelPending();
      return;
    }

    if (e.metaKey || e.ctrlKey || e.altKey || e.shiftKey || e.repeat) return;
    const k = e.key.toLowerCase();
    if (k === "1" || k === "h") {
      e.preventDefault();
      e.stopImmediatePropagation();
      tap("heard");
    } else if (k === "2" || k === "s") {
      e.preventDefault();
      e.stopImmediatePropagation();
      tap("saw");
    }
  }

  const hintText = $derived.by(() => {
    if (pending) {
      const secs = (liveElapsedMs / 1000).toFixed(1);
      return pending.kind === "heard"
        ? `Heard speech marked (${secs} s…) · Tap Saw subtitle when the text appears`
        : `Saw subtitle marked (${secs} s…) · Tap Heard speech when you hear the line`;
    }
    return feedback ?? "Tap Heard speech and Saw subtitle in either order when the same line occurs";
  });
</script>

<svelte:window onkeydowncapture={onKeyDown} />

<div class="subsync" role="region" aria-label="Tap to sync subtitles">
  <div class="controls">
    <button
      class="tap"
      class:marked={pending?.kind === "heard"}
      class:next={pending?.kind === "saw"}
      aria-pressed={pending?.kind === "heard"}
      data-tip="Tap when you hear the line (1 or H)"
      onclick={() => tap("heard")}
    >
      <AudioLines size={16} />
      <span>Heard speech</span>
      {#if pending?.kind === "heard"}
        <span class="tick tnum">{(liveElapsedMs / 1000).toFixed(1)} s…</span>
      {:else}
        <kbd>1</kbd>
      {/if}
    </button>

    <button
      class="tap"
      class:marked={pending?.kind === "saw"}
      class:next={pending?.kind === "heard"}
      aria-pressed={pending?.kind === "saw"}
      data-tip="Tap when you see the subtitle (2 or S)"
      onclick={() => tap("saw")}
    >
      <Captions size={16} />
      <span>Saw subtitle</span>
      {#if pending?.kind === "saw"}
        <span class="tick tnum">{(liveElapsedMs / 1000).toFixed(1)} s…</span>
      {:else}
        <kbd>2</kbd>
      {/if}
    </button>

    <span class="badge tnum" data-tip="Current subtitle delay">{fmtDelay(currentDelay)}</span>

    {#if pending}
      <button class="act" data-tip="Cancel mark (Esc)" onclick={cancelPending}>Cancel</button>
    {:else}
      {#if undoDelay !== null}
        <button class="act" data-tip="Restore previous delay" onclick={undo}><Undo2 size={14} />Undo</button>
      {/if}
      {#if currentDelay !== 0}
        <button class="act" data-tip="Reset delay to 0 s" onclick={reset}><RotateCcw size={14} />Reset</button>
      {/if}
    {/if}

    <button class="close" data-tip="Close (Esc)" aria-label="Close subtitle sync" onclick={close}>
      <X size={16} />
    </button>
  </div>

  <div class="hint tnum" role="status" aria-live="polite">{hintText}</div>
</div>

<style>
  .subsync {
    position: absolute;
    top: 56px;
    left: 50%;
    transform: translateX(-50%);
    z-index: 25;
    display: flex;
    flex-direction: column;
    gap: 6px;
    max-width: calc(100vw - 32px);
    padding: 10px 12px 9px;
    border-radius: 14px;
    background: var(--panel);
    border: 1px solid var(--border);
    box-shadow: 0 12px 36px rgb(0 0 0 / 0.55);
  }
  .controls {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 8px;
  }
  .tap {
    display: inline-flex;
    align-items: center;
    gap: 7px;
    height: 32px;
    padding: 0 11px;
    border-radius: 9px;
    border: 1px solid transparent;
    background: var(--hover-strong);
    color: var(--text);
    font-size: 13px;
    font-weight: 600;
    white-space: nowrap;
  }
  .tap:hover {
    background: rgb(255 255 255 / 0.18);
  }
  .tap.marked {
    background: var(--acc-soft);
    border-color: var(--acc);
    color: var(--text);
  }
  .tap.next {
    background: var(--acc);
    color: var(--on-acc);
    animation: pulse 1.6s ease-in-out infinite;
  }
  .tap.next:hover {
    filter: brightness(0.92);
  }
  .tap kbd {
    background: rgb(0 0 0 / 0.35);
    border-color: rgb(255 255 255 / 0.18);
    color: var(--text);
    font-weight: 600;
  }
  .tap.next kbd {
    background: rgb(0 0 0 / 0.16);
    border-color: rgb(0 0 0 / 0.28);
    color: var(--on-acc);
  }
  .tick {
    font-size: 12px;
    font-weight: 600;
  }
  .badge {
    display: inline-flex;
    align-items: center;
    height: 28px;
    padding: 0 9px;
    border-radius: 8px;
    background: rgb(255 255 255 / 0.08);
    color: var(--text);
    font-size: 12.5px;
    font-weight: 600;
    white-space: nowrap;
  }
  .act {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    height: 28px;
    padding: 0 10px;
    border-radius: 8px;
    background: var(--hover-strong);
    color: var(--text);
    font-size: 12px;
    font-weight: 600;
    white-space: nowrap;
  }
  .act:hover {
    background: rgb(255 255 255 / 0.18);
  }
  .close {
    width: 28px;
    height: 28px;
    border-radius: 8px;
    color: var(--muted);
    margin-left: auto;
  }
  .close:hover {
    background: var(--hover-strong);
    color: var(--text);
  }
  .hint {
    font-size: 12px;
    color: var(--muted);
    line-height: 1.35;
  }
  @keyframes pulse {
    0%, 100% {
      box-shadow: 0 0 0 0 transparent;
    }
    50% {
      box-shadow: 0 0 0 3px var(--acc-soft);
    }
  }
  @media (prefers-reduced-motion: reduce) {
    .tap.next {
      animation: none;
    }
  }
</style>
