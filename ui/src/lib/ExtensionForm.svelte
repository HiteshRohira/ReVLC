<script lang="ts">
  import { shown, type Form } from "./shown.svelte";

  let { extension, form }: { extension: string; form: Form } = $props();
  let typed = $state("");

  // What was typed stays while it's looked at, and if it's wrong.
  let sent = false;
  $effect(() => {
    if (form.busy) sent = true;
    else if (sent) {
      sent = false;
      if (!form.error) typed = "";
    }
  });
  function submit(e: SubmitEvent) {
    e.preventDefault();
    if (!form.busy && typed.trim()) void shown.call(extension, form.submit, typed.trim());
  }
</script>

<form onsubmit={submit}>
  <input type={form.secret ? "password" : "text"} bind:value={typed} placeholder={form.placeholder} aria-label={form.label} spellcheck="false" autocapitalize="off" autocomplete="off" />
  <button class="btn pri" disabled={form.busy || !typed.trim()}>{form.button || "OK"}</button>
</form>
{#if form.error}<p class="wrong" role="alert">{form.error}</p>{/if}

<style>
  form {
    display: flex;
    gap: 8px;
    width: min(560px, 100%);
    margin: 14px 0 12px;
  }
  input {
    flex: 1;
    min-width: 0;
    box-sizing: border-box;
    height: 34px;
    padding: 0 12px;
    border-radius: 9px;
    border: 1px solid var(--border);
    background: rgb(0 0 0 / 0.3);
    color: var(--text);
    font: inherit;
    font-size: 13px;
    outline: none;
    -webkit-user-select: text;
    user-select: text;
  }
  input:focus {
    border-color: var(--acc);
  }
  .btn {
    flex: none;
  }
  .wrong {
    margin: 0 0 12px;
    font-size: 13px;
    color: #ff8f96;
  }
</style>
