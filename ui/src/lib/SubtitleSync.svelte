<script lang="ts">
  import { untrack } from "svelte";
  import { AudioLines, Captions, LoaderCircle, Minus, Plus, Sparkles, Undo2 } from "@lucide/svelte";
  import { player } from "./player.svelte";
  import { ui } from "./ui.svelte";

  // Automatic subtitle sync + manual tap to sync, in the subtitles menu.
  let { shortcut }: { shortcut: string } = $props();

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
  // Just synced: a last adjustment by ear, until it's right.
  let tuning = $state(false);
  const NUDGE_MS = 100;

  // Auto-sync undo / fine-tune state derived from player.subSync events. Synced
  // before the menu was opened, it starts with that, unless the delay has been
  // put back or set to something else since.
  const FINE_TUNED_MS = 2_000;
  const before = untrack(() => {
    const st = player.subSync;
    if (st.status !== "synced" || !st.applied) return null;
    const delay = player.state.subtitleDelay;
    return delay !== st.previousDelayMs && Math.abs(delay - st.offsetMs) <= FINE_TUNED_MS ? st.previousDelayMs : null;
  });
  let autoUndoDelay = $state<number | null>(before);
  let autoTuning = $state(before !== null);
  let autoFeedback = $state<string | null>(null);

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

  // Sync local auto-sync undo/tune state when backend reports a new auto-sync outcome.
  let lastSubSync = untrack(() => player.subSync);
  $effect(() => {
    const cur = player.subSync;
    if (cur === lastSubSync) return;
    lastSubSync = cur;
    if (cur.status === "synced" && cur.applied) {
      autoUndoDelay = cur.previousDelayMs;
      autoTuning = true;
      autoFeedback = null;
      tuning = false;
      undoDelay = null;
    } else if (cur.status === "syncing") {
      autoUndoDelay = null;
      autoTuning = false;
      autoFeedback = null;
    } else if (cur.status === "failed" || (cur.status === "synced" && !cur.applied)) {
      autoUndoDelay = null;
      autoTuning = false;
      autoFeedback = null;
    }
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
      tuning = false;
      autoUndoDelay = null;
      autoTuning = false;
      autoFeedback = null;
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
    void player.setSubtitleDelay(clamped, true);
    return clamped;
  }

  function runAutoSync() {
    pending = null;
    tuning = false;
    undoDelay = null;
    feedback = null;
    autoUndoDelay = null;
    autoTuning = false;
    autoFeedback = null;
    void player.autoSyncSubtitles();
  }

  function undoAuto() {
    if (autoUndoDelay === null) return;
    autoTuning = false;
    const restored = applyDelay(autoUndoDelay);
    autoUndoDelay = null;
    autoFeedback = `Back to ${fmtDelay(restored)}`;
  }

  function tap(kind: TapKind) {
    const nowPerf = performance.now();
    const nowMedia = player.state.time;
    const playingNow = player.state.state === "playing";

    tuning = false;
    autoTuning = false;
    autoUndoDelay = null;
    autoFeedback = null;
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
      feedback = null;
      tuning = true;
    } else {
      feedback = "No change";
    }
  }

  /** Forgets a first tap. Whether there was one. */
  export function cancel() {
    const had = pending !== null;
    pending = null;
    return had;
  }

  /** What the sync and the adjustments since come to. */
  const moved = $derived.by(() => {
    const by = currentDelay - (undoDelay ?? 0);
    return by === 0 ? "Subtitles are back where they were" : `Subtitles moved ${fmtOffset(by)} ${by < 0 ? "earlier" : "later"}`;
  });

  const autoMoved = $derived.by(() => {
    const by = currentDelay - (autoUndoDelay ?? 0);
    return by === 0 ? "Subtitles are back where they were" : `Auto-synced: moved ${fmtOffset(by)} ${by < 0 ? "earlier" : "later"}`;
  });

  const autoText = $derived.by(() => {
    const st = player.subSync;
    if (st.status === "syncing") return "Matching subtitles to speech…";
    if (autoFeedback) return autoFeedback;
    if (autoUndoDelay !== null) return autoMoved;
    if (st.status === "synced" && !st.applied) return "Subtitles are already in sync";
    if (st.status === "failed") return st.reason;
    return null;
  });

  function undo() {
    if (undoDelay === null) return;
    tuning = false;
    const restored = applyDelay(undoDelay);
    undoDelay = null;
    feedback = `Back to ${fmtDelay(restored)}`;
  }

  function onKeyDown(e: KeyboardEvent) {
    if (ui.settingsOpen || ui.helpOpen || ui.dialog) return;
    if ((e.target as HTMLElement | null)?.closest("input:not([type=range]), textarea")) return;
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

  const hint = $derived.by(() => {
    // How long ago it was shows next to this, not in it: a screen reader
    // would read every change.
    if (pending) return pending.kind === "heard" ? "Now click Saw subtitle" : "Now click Heard speech";
    if (tuning) return moved;
    // Beside Undo there's only room for a short one.
    if (undoDelay !== null) return feedback ?? moved;
    return feedback ?? "Click when you hear a line and when you see its subtitle, in either order (or press 1 and 2).";
  });

  // Asked for by its shortcut or menu command: into view, where the menu is taller than the window.
  function show(el: HTMLElement) {
    if (ui.syncAsked) el.scrollIntoView({ block: "nearest" });
  }
</script>

<svelte:window onkeydowncapture={onKeyDown} />

{#snippet tapButton(kind: TapKind, label: string, tip: string, Icon: typeof Captions)}
  <button class="tap" class:marked={pending?.kind === kind} class:next={pending && pending.kind !== kind} aria-pressed={pending?.kind === kind} data-tip={tip} onclick={() => tap(kind)}>
    <Icon size={16} />{label}
  </button>
{/snippet}

<section class="auto-sec" aria-label="Auto-sync subtitles" {@attach (el) => untrack(() => show(el))}>
  <div class="auto-row">
    <button class="auto-btn" disabled={player.subSync.status === "syncing"} onclick={runAutoSync}>
      {#if player.subSync.status === "syncing"}
        <LoaderCircle size={15} class="spin" />Syncing…
      {:else}
        <Sparkles size={15} />Auto-sync subtitles
      {/if}
    </button>
    {#if player.subSync.status === "syncing"}
      <button class="act" onclick={() => player.cancelAutoSync()}>Cancel</button>
    {/if}
  </div>
  {#if autoText}
    <div class="below auto-below">
      <span class="hint tnum" class:told={player.subSync.status === "syncing" || autoTuning || (player.subSync.status === "synced" && !player.subSync.applied)} role="status">{autoText}</span>
      {#if autoUndoDelay !== null && player.subSync.status !== "syncing"}
        <button class="act" data-tip="Back to the delay before" onclick={undoAuto}><Undo2 size={13} />Undo</button>
      {/if}
    </div>
  {/if}
  {#if autoTuning && !pending && player.subSync.status !== "syncing"}
    <div class="tune" {@attach (el) => el.scrollIntoView({ block: "nearest" })}>
      <button class="act" onclick={() => applyDelay(currentDelay - NUDGE_MS)}><Minus size={13} />0.1 s earlier</button>
      <button class="act" onclick={() => applyDelay(currentDelay + NUDGE_MS)}><Plus size={13} />0.1 s later</button>
    </div>
  {/if}
</section>

<section aria-label="Tap to sync subtitles" {@attach (el) => untrack(() => show(el))}>
  <h6>Tap to sync subtitles<span>{shortcut}</span></h6>
  <div class="taps">
    {@render tapButton("heard", "Heard speech", "Click when you hear the line (1 or H)", AudioLines)}
    {@render tapButton("saw", "Saw subtitle", "Click when you see the subtitle (2 or S)", Captions)}
  </div>
  <!-- Under the two buttons, which stay put under the pointer. -->
  <div class="below">
    <span class="hint tnum" class:told={pending || tuning} role="status">{hint}</span>
    {#if pending}
      <span class="tick tnum">{(liveElapsedMs / 1000).toFixed(1)} s</span>
      <button class="act" data-tip="Cancel (Esc)" onclick={cancel}>Cancel</button>
    {:else if undoDelay !== null}
      <button class="act" data-tip="Back to the delay before" onclick={undo}><Undo2 size={13} />Undo</button>
    {/if}
  </div>
  {#if tuning && !pending}
    <div class="tune" {@attach (el) => el.scrollIntoView({ block: "nearest" })}>
      <button class="act" onclick={() => applyDelay(currentDelay - NUDGE_MS)}><Minus size={13} />0.1 s earlier</button>
      <button class="act" onclick={() => applyDelay(currentDelay + NUDGE_MS)}><Plus size={13} />0.1 s later</button>
    </div>
  {/if}
</section>

<style>
  section {
    padding: calc(4 * var(--u)) calc(16 * var(--u)) calc(8 * var(--u));
    font-size: calc(12.5 * var(--u));
  }
  .auto-sec {
    padding-bottom: calc(6 * var(--u));
  }
  .auto-row {
    display: flex;
    align-items: center;
    gap: calc(8 * var(--u));
  }
  .auto-btn {
    flex: 1;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: calc(7 * var(--u));
    height: calc(36 * var(--u));
    border-radius: calc(9 * var(--u));
    border: 1px solid transparent;
    background: var(--hover-strong);
    color: var(--text);
    font-size: calc(13 * var(--u));
    font-weight: 600;
    white-space: nowrap;
  }
  .auto-btn:hover:not(:disabled) {
    background: rgb(255 255 255 / 0.18);
  }
  .auto-btn:disabled {
    opacity: 0.75;
  }
  .auto-below {
    min-height: calc(24 * var(--u));
  }
  .auto-btn :global(.spin) {
    animation: spin 1s linear infinite;
  }
  h6 {
    display: flex;
    justify-content: space-between;
    margin: 0 0 calc(8 * var(--u));
    font-size: calc(13.5 * var(--u));
    font-weight: 600;
  }
  h6 span {
    font-weight: 400;
    color: var(--muted);
  }
  .taps,
  .tune {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: calc(8 * var(--u));
  }
  .tap {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: calc(7 * var(--u));
    height: calc(38 * var(--u));
    border-radius: calc(9 * var(--u));
    border: 1px solid transparent;
    background: var(--hover-strong);
    font-size: calc(13 * var(--u));
    font-weight: 600;
    white-space: nowrap;
  }
  .tap:hover,
  .act:hover {
    background: rgb(255 255 255 / 0.18);
  }
  .tap.marked {
    background: var(--acc-soft);
    border-color: var(--acc);
  }
  .tap.next {
    background: var(--acc);
    color: var(--on-acc);
    animation: pulse 1.6s ease-in-out infinite;
  }
  .tap.next:hover {
    background: var(--acc);
    filter: brightness(0.92);
  }
  .below {
    display: flex;
    align-items: center;
    gap: 8px;
    min-height: calc(36 * var(--u));
    margin-top: calc(7 * var(--u));
    line-height: 1.35;
    color: var(--muted);
  }
  .hint {
    flex: 1;
  }
  .told,
  .tick {
    color: var(--text);
  }
  .tick {
    font-weight: 600;
  }
  .act {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: 5px;
    height: calc(26 * var(--u));
    padding: 0 calc(10 * var(--u));
    border-radius: calc(7 * var(--u));
    background: var(--hover-strong);
    color: var(--text);
    font-weight: 600;
    white-space: nowrap;
  }
  .tune {
    margin-top: calc(7 * var(--u));
  }
  .tune .act {
    height: calc(30 * var(--u));
  }
  @keyframes pulse {
    0%, 100% {
      box-shadow: 0 0 0 0 transparent;
    }
    50% {
      box-shadow: 0 0 0 3px var(--acc-soft);
    }
  }
  @keyframes spin {
    to {
      transform: rotate(360deg);
    }
  }
</style>
