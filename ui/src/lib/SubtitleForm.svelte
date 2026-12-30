<script lang="ts">
  import { onMount } from "svelte";
  import { invoke } from "@tauri-apps/api/core";
  import { openSite, problem, type Account } from "./opensubtitles";
  import { sentence } from "./sentence";

  // Signs in to OpenSubtitles, or takes the user's own API key. Shown in the
  // subtitle search window and in Settings.
  let { mode, account, ondone, oncancel }: { mode: "login" | "key"; account: Account; ondone: (account: Account) => void; oncancel?: () => void } = $props();

  // svelte-ignore state_referenced_locally (only what it starts with)
  let user = $state(account.lastUser ?? "");
  let secret = $state("");
  let busy = $state(false);
  let error = $state<string | null>(null);
  let first = $state<HTMLInputElement>();

  const ready = $derived(!busy && secret.trim() !== "" && (mode === "key" || user.trim() !== ""));

  onMount(() => first?.focus());

  async function submit(e: SubmitEvent) {
    e.preventDefault();
    if (!ready) return;
    busy = true;
    error = null;
    try {
      const changed = mode === "key" ? await invoke<Account>("subtitle_set_key", { key: secret }) : await invoke<Account>("subtitle_sign_in", { user, password: secret });
      secret = "";
      ondone(changed);
    } catch (e) {
      error = problem(e).text;
    } finally {
      busy = false;
    }
  }
</script>

<form onsubmit={submit} aria-label={mode === "key" ? "OpenSubtitles API key" : "Sign in to OpenSubtitles"}>
  {#if mode === "key"}
    <p>
      This copy of ReVLC doesn't come with an OpenSubtitles API key, so it needs yours. Sign in at opensubtitles.com, add an API consumer
      (it's free) with “Allow anonymous downloads” on, and paste its key here. It's kept in {account.place}.
    </p>
    <div class="fields">
      <input bind:this={first} bind:value={secret} type="text" aria-label="API key" placeholder="API key" spellcheck="false" autocomplete="off" autocapitalize="off" />
    </div>
  {:else}
    <p>Optional: a free account gets more downloads a day. {account.keepsPassword ? `Your password is kept in ${account.place}.` : "Your password isn't saved, so signing in lasts a day."}</p>
    <div class="fields">
      <input bind:this={first} bind:value={user} type="text" aria-label="User name" placeholder="User name" spellcheck="false" autocomplete="off" autocapitalize="off" />
      <input bind:value={secret} type="password" aria-label="Password" placeholder="Password" autocomplete="off" />
    </div>
  {/if}
  {#if error}<p class="error" role="alert">{sentence(error)}</p>{/if}
  <div class="buttons">
    <button type="button" class="btn small" onclick={() => openSite(mode === "key" ? "key" : "account")}>{mode === "key" ? "Get a key…" : "Create an account…"}</button>
    <span class="gap"></span>
    {#if oncancel}<button type="button" class="btn small" onclick={oncancel}>Cancel</button>{/if}
    <button type="submit" class="btn small primary" disabled={!ready}>{mode === "key" ? (busy ? "Saving…" : "Save key") : busy ? "Signing in…" : "Sign in"}</button>
  </div>
</form>

<style>
  form {
    padding: 12px var(--form-pad, 14px);
    font-size: 13px;
  }
  p {
    margin: 0 0 10px;
    font-size: 12.5px;
    line-height: 1.45;
    color: var(--muted);
  }
  .error {
    margin: 10px 0 0;
    color: #ff7b72;
  }
  .fields,
  .buttons {
    display: flex;
    gap: 8px;
  }
  .buttons {
    margin-top: 10px;
  }
  .gap {
    flex: 1;
  }
  input {
    box-sizing: border-box;
    flex: 1;
    min-width: 0;
    height: 32px;
    padding: 0 10px;
    border-radius: 8px;
    border: 1px solid var(--border);
    background: rgb(0 0 0 / 0.3);
    color: var(--text);
    font: inherit;
    outline: none;
    -webkit-user-select: text;
    user-select: text;
  }
  input:focus {
    border-color: var(--acc);
  }
  .small {
    height: 28px;
    padding: 0 12px;
    font-size: 12.5px;
  }
</style>
