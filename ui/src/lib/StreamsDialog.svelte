<script lang="ts">
  import { invoke } from "@tauri-apps/api/core";
  import { Check, Copy } from "@lucide/svelte";
  import Dialog from "./Dialog.svelte";
  import { jobs, type Stream } from "./jobs.svelte";
  import { ui } from "./ui.svelte";

  let copied = $state<number | null>(null);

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
          <span class="state">{stream.state === "starting" ? "Starting…" : stream.state === "running" ? stream.method.toUpperCase() : "Stopped"}</span>
          <button type="button" class="btn" data-not-first aria-label="Stop streaming {stream.title} by {stream.method.toUpperCase()}" onclick={() => invoke("stream_stop", { id: stream.id }).catch(() => {})}>Stop</button>
        </div>
        <p>{stream.address ? `Sent to ${stream.address}. Open it there with` : "Open it on another device with"}</p>
        <div class="url">
          <input type="text" readonly value={stream.url} aria-label="{stream.method.toUpperCase()} address of {stream.title}" onfocus={(e) => e.currentTarget.select()} />
          <button type="button" class="btn" onclick={(e) => copy(stream, e)}>{#if copied === stream.id}<Check size={14} />Copied{:else}<Copy size={14} />Copy{/if}</button>
        </div>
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
    color: var(--muted);
    font-size: 12px;
  }
</style>
