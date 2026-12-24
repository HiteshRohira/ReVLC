<script lang="ts">
  import { onMount } from "svelte";
  import { invoke } from "@tauri-apps/api/core";
  import Row from "./Row.svelte";
  import SubtitleForm from "./SubtitleForm.svelte";
  import { problem, type Account } from "./opensubtitles";

  // The OpenSubtitles account and API key, in Settings → Subtitles.
  let account = $state<Account | null>(null);
  let form = $state<"login" | "key" | null>(null);
  let error = $state<string | null>(null);

  async function run(cmd: "subtitle_account" | "subtitle_sign_out" | "subtitle_set_key", args = {}) {
    error = null;
    try {
      account = await invoke<Account>(cmd, args);
    } catch (e) {
      error = problem(e).text;
    }
  }

  onMount(() => run("subtitle_account"));

  function done(changed: Account) {
    account = changed;
    form = null;
  }
</script>

<h3>Find subtitles online</h3>
<div class="group">
  {#if account}
    <Row label="OpenSubtitles account" help={account.user ? `Signed in as ${account.user}` : "Optional. Signing in gets you more downloads a day."}>
      {#if account.user}
        <button class="btn" onclick={() => run("subtitle_sign_out")}>Sign out</button>
      {:else if form !== "login"}
        <button class="btn" disabled={!account.builtIn && !account.ownKey} onclick={() => (form = "login")}>Sign in…</button>
      {/if}
    </Row>
    {#if form === "login"}<SubtitleForm mode="login" place={account.place} ondone={done} oncancel={() => (form = null)} />{/if}
    {#if !account.builtIn || account.ownKey}
      <Row label="OpenSubtitles API key" help={account.ownKey ? "Using your own key" : "Needed to search: this copy of ReVLC doesn't come with one."}>
        {#if account.ownKey}
          <button class="btn" onclick={() => run("subtitle_set_key", { key: "" })}>Remove</button>
        {:else if form !== "key"}
          <button class="btn" onclick={() => (form = "key")}>Enter key…</button>
        {/if}
      </Row>
      {#if form === "key"}<SubtitleForm mode="key" place={account.place} ondone={done} oncancel={() => (form = null)} />{/if}
    {/if}
  {/if}
  {#if error}<p role="alert">{error}</p>{/if}
</div>

<style>
  p {
    margin: 0;
    padding: 10px 14px;
    font-size: 12.5px;
    color: #ff7b72;
  }
  .btn {
    height: 28px;
    padding: 0 12px;
    font-size: 12.5px;
  }
</style>
