<script lang="ts">
  import { onMount } from "svelte";
  import { invoke } from "@tauri-apps/api/core";
  import { Check, Copy, RefreshCw } from "@lucide/svelte";
  import { player } from "./player.svelte";

  // Shown in place of the library when libVLC can't start.
  let details = $state("");
  let copied = $state(false);
  let restarting = $state(false);

  onMount(() => {
    // Asked for now: copying only works in the click itself.
    invoke<string>("engine_details").then((d) => (details = d), () => (details = player.engineError ?? ""));
  });

  async function copy() {
    try {
      await navigator.clipboard.writeText(details);
      copied = true;
      setTimeout(() => (copied = false), 1500);
    } catch {
      player.notify("error", "The details couldn't be copied. You can select the text instead");
    }
  }

  function retry() {
    restarting = true;
    invoke("engine_retry").catch((e) => {
      restarting = false;
      player.notify("error", String(e));
    });
  }
</script>

<div class="engine">
  <h2>The playback engine couldn't start</h2>
  <p>
    Nothing can play until it does. Trying again restarts ReVLC.
    If that doesn't help, install ReVLC again: one of its files may be missing or damaged.
  </p>
  <div class="acts">
    <button class="btn pri" disabled={restarting} onclick={retry}><RefreshCw size={15} />{restarting ? "Restarting…" : "Try again"}</button>
    <button class="btn" disabled={!details} onclick={copy}>{#if copied}<Check size={15} />Copied{:else}<Copy size={15} />Copy details{/if}</button>
  </div>
  <details>
    <summary>Technical details</summary>
    <pre>{player.engineError}</pre>
  </details>
</div>

<style>
  .engine {
    flex: 1;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 14px;
    min-height: 0;
    margin: 0 24px 24px;
    padding: 0 16px;
    border: 1.5px dashed rgb(255 255 255 / 0.14);
    border-radius: 18px;
    text-align: center;
  }
  h2 {
    margin: 0;
    font-size: 20px;
  }
  p {
    max-width: 480px;
    margin: 0;
    font-size: 14px;
    line-height: 1.5;
    color: var(--muted);
  }
  details {
    max-width: min(560px, 100%);
    font-size: 13px;
    color: var(--muted);
  }
  summary {
    cursor: pointer;
  }
  pre {
    box-sizing: border-box;
    max-height: 120px;
    margin: 10px 0 0;
    padding: 9px 12px;
    overflow-y: auto;
    border-radius: 9px;
    background: var(--hover);
    color: var(--muted);
    font-size: 12px;
    line-height: 1.45;
    text-align: left;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    user-select: text;
    -webkit-user-select: text;
  }
  .acts {
    display: flex;
    gap: 10px;
  }
</style>
