<script lang="ts">
  import { invoke } from "@tauri-apps/api/core";
  import { Check, Copy, TriangleAlert } from "@lucide/svelte";
  import Dialog from "./Dialog.svelte";
  import { jobs, type Stream } from "./jobs.svelte";
  import { player } from "./player.svelte";
  import { ui } from "./ui.svelte";

  let copied = $state<number | null>(null);

  const stop = (id: number) => invoke("stream_stop", { id }).catch(() => {});
  async function retry(id: number) {
    try {
      // The new one, if it was played here too.
      const here = await invoke<number | null>("stream_retry", { id });
      if (here) player.playStream(here);
    } catch (e) {
      player.notify("error", String(e));
    }
  }

  async function copy(stream: Stream, e: MouseEvent) {
    const input = (e.currentTarget as HTMLElement).parentElement!.querySelector("input")!;
    try {
      await navigator.clipboard.writeText(stream.url);
    } catch {
      input.select();
      document.execCommand("copy");
    }
    copied = stream.id;
    setTimeout(() => (copied = null), 1500);
  }
</script>

<Dialog title="Streams" tall closeLabel="Close" submitLabel="New stream…" onsubmit={() => (ui.dialog = "stream")}>
  {#if !jobs.streams.length}<p class="none">Nothing is being streamed.</p>{/if}
  <ul>
    {#each jobs.streams as stream (stream.id)}
      <li>
        <div class="top">
          <span class="title">{stream.title}</span>
          {#if stream.state === "failed"}
            <span class="state bad"><TriangleAlert size={13} />Failed</span>
            <button type="button" class="btn" aria-label="Try streaming {stream.title} again" onclick={() => retry(stream.id)}>Try again</button>
            <button type="button" class="btn" data-not-first aria-label="Remove {stream.title}" onclick={() => stop(stream.id)}>Remove</button>
          {:else}
            <span class="state">{stream.state === "starting" ? "Starting…" : stream.state === "running" ? stream.method.toUpperCase() : "Ended"}</span>
            {#if stream.state !== "ended"}<button type="button" class="btn" data-not-first aria-label="Stop streaming {stream.title} by {stream.method.toUpperCase()}" onclick={() => stop(stream.id)}>Stop</button>{/if}
          {/if}
        </div>
        {#if stream.state === "failed"}
          <p>{stream.error ?? "ReVLC couldn't find out why."}</p>
        {:else if stream.state !== "ended"}
        <p>{stream.address ? `Sent to ${stream.address}. Open it there with` : "Open it on another device with"}</p>
        <div class="url">
          <input type="text" readonly value={stream.url} aria-label="{stream.method.toUpperCase()} address of {stream.title}" onfocus={(e) => e.currentTarget.select()} />
          <button type="button" class="btn" onclick={(e) => copy(stream, e)}>{#if copied === stream.id}<Check size={14} />Copied{:else}<Copy size={14} />Copy{/if}</button>
        </div>
        {/if}
      </li>
    {/each}
  </ul>
</Dialog>

<style>
  .none,
  li p {
    margin: 4px 0 8px;
    color: var(--muted);
    font-size: 12.5px;
  }
  ul {
    margin: 0;
    padding: 0;
    list-style: none;
  }
  li {
    padding: 10px 0;
    border-top: 1px solid var(--border);
  }
  li:first-child {
    border-top: 0;
  }
  .top,
  .url {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .url input {
    flex: 1;
    min-width: 0;
  }
  .title {
    flex: 1;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: 14px;
    font-weight: 600;
  }
  .state {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    color: var(--muted);
    font-size: 12px;
  }
  .bad {
    color: #ff8f96;
  }
</style>
