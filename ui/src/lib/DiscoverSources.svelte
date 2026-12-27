<script lang="ts">
  import { onMount } from "svelte";
  import { invoke } from "@tauri-apps/api/core";
  import { Link, ListPlus, Play, RefreshCw } from "@lucide/svelte";
  import { addons, type Stream } from "./addons.svelte";
  import { player } from "./player.svelte";

  // Where a film or an episode can be played from, as each add-on answers.
  // `art`: a picture of it. `series`: whose episode it is, so the next one can follow.
  let { kind, id, name, art, series = null }: { kind: string; id: string; name: string; art: string; series?: string | null } = $props();

  interface Asked {
    id: string;
    name: string;
    streams: Stream[] | null;
    error: string | null;
  }
  let asked = $state.raw<Asked[] | null>(null);
  let error = $state<string | null>(null);
  let opening = $state<string | null>(null);
  let run = 0;

  async function ask() {
    const mine = ++run;
    asked = null;
    error = null;
    try {
      const sources = await invoke<{ id: string; name: string }[]>("addon_sources", { kind, id });
      if (mine !== run) return;
      asked = sources.map((s) => ({ ...s, streams: null, error: null }));
    } catch (e) {
      error = String(e);
      return;
    }
    const answer = (addon: string, got: Partial<Asked>) => mine === run && (asked = asked!.map((a) => (a.id === addon ? { ...a, ...got } : a)));
    for (const { id: addon } of asked) {
      invoke<Stream[]>("addon_streams", { addon, kind, id }).then(
        (streams) => answer(addon, { streams }),
        (e) => answer(addon, { streams: [], error: String(e) }),
      );
    }
  }
  $effect(() => {
    void [kind, id];
    void ask();
  });
  onMount(() => () => run++);

  const playable = (a: Asked) => (a.streams ?? []).filter((s) => !s.why);
  const torrents = (a: Asked) => (a.streams ?? []).filter((s) => s.why === "torrent").length;
  /** What an add-on says without a link: often why it found nothing. */
  const notes = (a: Asked) => (a.streams ?? []).filter((s) => s.why === "page").map((s) => [s.name, s.detail].filter(Boolean).join("\n"));
  const size = (n: number) => (n >= 1e9 ? `${(n / 1e9).toFixed(n >= 1e10 ? 1 : 2)} GB` : n ? `${Math.max(1, Math.round(n / 1e6))} MB` : "");

  async function play(addon: string, s: Stream, now: boolean) {
    if (now) opening = s.url;
    try {
      await invoke("addon_play", { url: s.url, title: name, headers: s.headers, play: now, art, media: [kind, id], episode: series && { kind, series, video: id, addon, group: s.group, name: s.name } });
      if (!now) player.notify("info", "Added to the queue");
    } catch (e) {
      player.notify("error", String(e));
    }
    opening = null;
  }
  async function copy(s: Stream) {
    try {
      await navigator.clipboard.writeText(s.url);
      player.notify("info", "Link copied");
    } catch {
      player.notify("error", "Couldn't copy the link");
    }
  }
</script>

<div class="top">
  <h2>Sources</h2>
  <button class="again" aria-label="Look again" data-tip="Look again" onclick={ask}><RefreshCw size={15} /></button>
</div>

{#if error}<p class="note error" role="alert">{error}</p>
{:else if asked && !asked.length}
  <div class="none">
    <p>None of your add-ons finds streams for this. Add one that does.</p>
    <button class="btn" onclick={() => addons.manage()}>Manage add-ons</button>
  </div>
{/if}
{#each asked ?? [] as a (a.id)}
  {#if asked!.length > 1}<p class="label">{a.name}</p>{/if}
  {#if a.streams === null}
    <p class="note busy" role="status"><span class="spin"></span>Asking {a.name}…</p>
  {:else}
    {@const list = playable(a)}
    {#if list.length}
      <ul aria-label="Sources from {a.name}">
        {#each list as s, i (i)}
          <li class:opening={opening === s.url}>
            <button class="main" onclick={() => play(a.id, s, true)} aria-label="Play {s.file || s.name.split('\n')[0]}">
              <span class="go"><Play size={15} fill="currentColor" /></span>
              <span class="n">{s.name || "Stream"}</span>
              <span class="text">
                {#if s.detail}<span class="d">{s.detail}</span>{/if}
                {#if s.file && !s.detail.includes(s.file)}<span class="f">{s.file}</span>{/if}
              </span>
              {#if s.size}<span class="size tnum">{size(s.size)}</span>{/if}
            </button>
            <button class="act" aria-label="Add to the queue" data-tip="Add to the queue" onclick={() => play(a.id, s, false)}><ListPlus size={16} /></button>
            <button class="act" aria-label="Copy link" data-tip="Copy link" onclick={() => copy(s)}><Link size={15} /></button>
          </li>
        {/each}
      </ul>
    {:else if a.error}<p class="note error" role="alert">{a.error}</p>
    {:else if !notes(a).length && !torrents(a)}<p class="note">{a.name} found nothing for this.</p>{/if}
    {#each notes(a) as text}<p class="note pre">{text}</p>{/each}
    {#if torrents(a)}<p class="note">{torrents(a)} more {torrents(a) === 1 ? "is a torrent" : "are torrents"}, which ReVLC can't play by itself. A debrid service set up in the add-on turns them into links.</p>{/if}
  {/if}
{/each}

<style>
  .top {
    display: flex;
    align-items: center;
    gap: 6px;
    margin-bottom: 8px;
  }
  .top h2 {
    margin: 0;
  }
  .again {
    width: 28px;
    height: 28px;
    border-radius: 50%;
    color: var(--muted);
  }
  .again:hover {
    background: var(--hover-strong);
    color: var(--text);
  }
  .none {
    display: grid;
    justify-items: start;
    gap: 12px;
    color: var(--muted);
    font-size: 13px;
  }
  .none p {
    margin: 0;
  }
  .busy {
    display: flex;
    align-items: center;
    gap: 10px;
  }
  .spin {
    width: 13px;
    height: 13px;
    border-radius: 50%;
    border: 2px solid var(--hover-strong);
    border-top-color: var(--text);
    animation: turn 0.8s linear infinite;
  }
  @keyframes turn {
    to {
      transform: rotate(1turn);
    }
  }
  @media (prefers-reduced-motion: reduce) {
    .spin {
      animation-duration: 3s;
    }
  }
  .pre {
    white-space: pre-line;
  }
  ul {
    display: grid;
    gap: 8px;
    margin: 0 0 12px;
    padding: 0;
    list-style: none;
  }
  li {
    display: flex;
    align-items: center;
    padding-right: 8px;
    border-radius: 12px;
    border: 1px solid var(--border);
    background: rgb(255 255 255 / 0.035);
  }
  li:hover,
  li:focus-within {
    background: var(--hover);
  }
  li.opening {
    border-color: var(--acc);
  }
  .main {
    display: flex;
    align-items: center;
    justify-content: flex-start;
    gap: 14px;
    flex: 1;
    min-width: 0;
    padding: 12px 10px 12px 14px;
    border-radius: 12px;
    text-align: left;
  }
  .go {
    flex: none;
    display: grid;
    place-items: center;
    width: 34px;
    height: 34px;
    border-radius: 50%;
    background: var(--hover-strong);
  }
  li:hover .go {
    background: var(--acc);
    color: var(--on-acc);
  }
  .n {
    flex: none;
    width: 92px;
    font-size: 12.5px;
    line-height: 1.45;
    font-weight: 600;
    white-space: pre-line;
    overflow-wrap: anywhere;
  }
  .text {
    display: flex;
    flex-direction: column;
    gap: 4px;
    flex: 1;
    min-width: 0;
  }
  .d {
    font-size: 12.5px;
    line-height: 1.5;
    color: rgb(235 235 245 / 0.78);
    white-space: pre-line;
    overflow-wrap: anywhere;
  }
  .f {
    font-size: 11.5px;
    color: var(--faint);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .size {
    flex: none;
    font-size: 12.5px;
    color: var(--muted);
  }
  .act {
    flex: none;
    width: 32px;
    height: 32px;
    border-radius: 8px;
    color: var(--muted);
  }
  .act:hover {
    background: var(--hover-strong);
    color: var(--text);
  }
</style>
