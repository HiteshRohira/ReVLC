<script lang="ts" module>
  /** VLC's verbosity levels. The last one chosen stays while ReVLC runs. */
  let lastVerbosity = 1;
</script>

<script lang="ts">
  import { invoke } from "@tauri-apps/api/core";
  import { save as saveDialog } from "@tauri-apps/plugin-dialog";
  import { onMount, tick } from "svelte";
  import { X } from "@lucide/svelte";
  import Select from "./Select.svelte";
  import VirtualList from "./VirtualList.svelte";
  import { player } from "./player.svelte";
  import { ui } from "./ui.svelte";

  // VLC's Messages window: what libVLC and ReVLC have to say. Not a dialog,
  // so playback can be watched and controlled while it runs. `raised` keeps
  // it off the player's controls.
  let { raised = false }: { raised?: boolean } = $props();

  type Message = { id: number; time: number; level: "error" | "info" | "warning" | "debug"; source: string; text: string; count: number };

  /** As many as the backend keeps while the panel is open. */
  const MOST = 10_000;
  const EVERY_MS = 500;
  const ROW = 20;

  let verbosity = $state(lastVerbosity);
  let filter = $state("");
  let paused = $state(false);
  let note = $state<string | null>(null);
  // Replaced, never changed in place: thousands of proxies would be slow.
  let all = $state.raw<Message[]>([]);
  /** What's on show while paused; the rest waits. */
  let frozen = $state.raw<Message[] | null>(null);
  let log = $state<HTMLElement>();
  let since = 0;
  let stopped = false;
  let run = 0;

  const line = (m: Message) => `${m.source}: ${m.text}${m.count > 1 ? ` (×${m.count})` : ""}`;
  const shown = $derived.by(() => {
    const words = filter.toLowerCase().split(/\s+/).filter(Boolean);
    const from = frozen ?? all;
    if (!words.length) return from;
    return from.filter((m) => {
      const text = `${m.level} ${line(m)}`.toLowerCase();
      return words.every((w) => text.includes(w));
    });
  });
  const waiting = $derived(frozen ? all.length - frozen.length : 0);

  const pad = (n: number, to = 2) => String(n).padStart(to, "0");
  function clock(ms: number) {
    const d = new Date(ms);
    return `${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}.${pad(d.getMilliseconds(), 3)}`;
  }
  const text = () => shown.map((m) => `${clock(m.time)} ${m.level.padEnd(7)} ${line(m)}\n`).join("");

  async function read() {
    const mine = run;
    const got = await invoke<{ messages: Message[]; last: number; note: string | null }>("messages_read", { since, verbosity });
    if (stopped || mine !== run) return;
    note = got.note;
    since = got.last;
    if (!got.messages.length) return;
    // Follows the end, unless scrolled up to read something.
    const atEnd = !log || log.scrollHeight - log.scrollTop - log.clientHeight < ROW * 2;
    // The last one again, when it repeated.
    const kept = all.at(-1)?.id === got.messages[0].id ? all.slice(0, -1) : all;
    all = [...kept, ...got.messages].slice(-MOST);
    if (atEnd && !paused) await toEnd();
  }

  async function toEnd() {
    await tick();
    if (log) log.scrollTop = log.scrollHeight;
  }

  /** Starts over from what's kept, at the chosen verbosity. */
  function restart() {
    lastVerbosity = verbosity;
    run++;
    since = 0;
    all = [];
    frozen = null;
    paused = false;
    void read().catch(() => {});
  }

  function pause() {
    paused = !paused;
    frozen = paused ? all : null;
    if (!paused) void toEnd();
  }

  async function clear() {
    await invoke("messages_clear").catch(() => {});
    all = [];
    if (paused) frozen = [];
  }

  async function copy() {
    try {
      await navigator.clipboard.writeText(text());
      player.notify("info", "Messages copied");
    } catch {
      player.notify("error", "Could not copy the messages");
    }
  }

  async function save() {
    const path = await saveDialog({ title: "Save messages", defaultPath: "ReVLC messages.txt", filters: [{ name: "Text", extensions: ["txt", "log"] }] });
    if (!path) return;
    invoke("messages_save", { path, text: text() }).then(() => player.notify("info", "Messages saved"), (e) => player.notify("error", String(e)));
  }

  const close = () => (ui.side = null);

  onMount(() => {
    const before = document.activeElement as HTMLElement | null;
    log?.focus({ preventScroll: true });
    let timer: ReturnType<typeof setTimeout>;
    const next = async () => {
      await read().catch(() => {});
      if (!stopped) timer = setTimeout(next, EVERY_MS);
    };
    void next();
    return () => {
      stopped = true;
      clearTimeout(timer);
      invoke("messages_close").catch(() => {});
      if (before?.isConnected) before.focus({ preventScroll: true });
    };
  });
</script>

<section class="messages" class:raised aria-label="Messages">
  <header>
    <h2>Messages</h2>
    <Select label="Verbosity" bind:value={verbosity} options={[[0, "Errors"], [1, "Errors and warnings"], [2, "Everything"]]} onchange={restart} />
    <input type="search" placeholder="Filter" aria-label="Filter messages" bind:value={filter} spellcheck="false" autocomplete="off"
      onkeydown={(e) => { if (e.key === "Escape") { e.stopPropagation(); if (filter) filter = ""; else close(); } }} />
    <span class="gap"></span>
    <button class="act" aria-pressed={paused} onclick={pause}>{paused ? (waiting > 0 ? `Resume (${waiting} new)` : "Resume") : "Pause"}</button>
    <button class="act" onclick={clear}>Clear</button>
    <button class="act" disabled={!shown.length} onclick={copy}>Copy</button>
    <button class="act" disabled={!shown.length} onclick={save}>Save…</button>
    <button class="icon" data-tip="Close" aria-label="Close" onclick={close}><X size={18} /></button>
  </header>
  {#if note}<p class="note">{note}</p>{/if}
  <!-- svelte-ignore a11y_no_noninteractive_tabindex (it scrolls with the keyboard) -->
  <div class="scroll" role="log" aria-label="Log" aria-live="off" tabindex="0" bind:this={log}>
    {#if shown.length}
      <VirtualList items={shown} keyOf={(m) => String(m.id)} rowHeight={ROW}>
        {#snippet children(m)}
          <li class={m.level}><time>{clock(m.time)}</time><b>{m.level}</b><span>{line(m)}</span></li>
        {/snippet}
      </VirtualList>
    {:else}
      <p class="none">{filter.trim() ? "No messages match the filter." : verbosity < 2 ? "No problems so far. Choose Everything to see all playback messages from now on." : "Nothing yet."}</p>
    {/if}
  </div>
</section>

<style>
  .messages {
    position: absolute;
    inset: auto 12px 12px;
    height: min(44%, 420px);
    display: flex;
    flex-direction: column;
    border: 1px solid var(--border);
    border-radius: 12px;
    background: linear-gradient(var(--panel), var(--panel)) var(--bg);
    box-shadow: 0 12px 40px rgb(0 0 0 / 0.4);
    z-index: 22;
    font-size: 13px;
    overflow: hidden;
  }
  .raised {
    bottom: calc(var(--bar) + 4px);
  }
  header {
    position: relative;
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
    padding: 8px 46px 8px 16px;
    border-bottom: 1px solid var(--border);
  }
  h2 {
    margin: 0 8px 0 0;
    font-size: 14px;
    font-weight: 700;
  }
  input {
    flex: 1 1 90px;
    width: 0;
    max-width: 170px;
    height: 30px;
    padding: 0 10px;
    border: 1px solid var(--border);
    border-radius: 7px;
    background: rgb(0 0 0 / 0.2);
    color: var(--text);
    font: inherit;
  }
  .gap {
    flex: 1;
  }
  .act {
    height: 30px;
    padding: 0 10px;
    border-radius: 7px;
  }
  .act:hover:not(:disabled),
  .icon:hover {
    background: var(--hover-strong);
  }
  .act:disabled {
    opacity: 0.45;
  }
  /* In the corner, whether or not the rest takes a second line. */
  .icon {
    position: absolute;
    top: 8px;
    right: 8px;
    width: 30px;
    height: 30px;
    border-radius: 7px;
  }
  .note {
    margin: 0;
    padding: 8px 16px;
    color: var(--muted);
  }
  .scroll {
    flex: 1;
    overflow: auto;
    padding: 6px 0;
    user-select: text;
    -webkit-user-select: text;
    cursor: text;
  }
  /* Inside its edges: outside, the panel cuts off all but the top. */
  .scroll:focus-visible {
    outline: 1px solid rgb(255 255 255 / 0.4);
    outline-offset: -2px;
    border-radius: 0 0 11px 11px;
  }
  .scroll :global(ol) {
    width: max-content;
    min-width: 100%;
    margin: 0;
    padding: 0;
    list-style: none;
  }
  li {
    display: flex;
    gap: 10px;
    height: 20px;
    padding: 0 16px;
    font: 12px/20px ui-monospace, Menlo, Consolas, monospace;
    white-space: nowrap;
  }
  time {
    color: var(--muted);
  }
  b {
    width: 7ch;
    font-weight: 400;
    color: var(--muted);
  }
  .error b {
    color: #ff6b61;
  }
  .warning b {
    color: #e0a63a;
  }
  .debug span {
    color: var(--muted);
  }
  .none {
    margin: 24px 16px;
    text-align: center;
    color: var(--muted);
  }
</style>
