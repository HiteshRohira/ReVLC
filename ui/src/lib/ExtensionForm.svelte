<script lang="ts">
  import { untrack } from "svelte";
  import { shown, type Form } from "./shown.svelte";

  // `centred`: under text that says what it's for, so its label isn't shown.
  let { extension, form, centred = false }: { extension: string; form: Form; centred?: boolean } = $props();
  const id = $props.id();
  let typed = $state("");

  // What was typed stays while it's looked at, if it's wrong, and if it was
  // changed since.
  let sent = "";
  let looking = false;
  $effect(() => {
    if (form.busy) looking = true;
    else if (looking) {
      looking = false;
      if (!form.error && untrack(() => typed) === sent) typed = "";
    }
  });
  function submit(e: SubmitEvent) {
    e.preventDefault();
    if (form.busy || !typed.trim()) return;
    sent = typed;
    void shown.call(extension, form.submit, typed.trim());
  }
</script>

<form class:centred onsubmit={submit}>
  {#if form.label && !centred}<label for={id}>{form.label}</label>{/if}
  <input {id} type={form.secret ? "password" : "text"} bind:value={typed} placeholder={form.placeholder} aria-label={form.label || form.placeholder} spellcheck="false" autocapitalize="off" autocomplete="off" />
  <button class="btn pri" disabled={form.busy || !typed.trim()}>{form.button || "OK"}</button>
</form>
{#if form.error}<div class="wrong" role="alert">{form.error}</div>{/if}

<style>
  form {
    display: grid;
    /* Fields under each other are as wide, whatever their buttons say. */
    grid-template-columns: minmax(0, 1fr) minmax(88px, auto);
    gap: 6px 8px;
    width: min(560px, 100%);
    margin: 14px 0 12px;
  }
  .centred {
    width: min(560px, 100% - 32px);
  }
  label {
    grid-column: 1 / -1;
    font-size: 12.5px;
    font-weight: 600;
    text-align: left;
    color: var(--muted);
  }
  input {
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
    justify-content: center;
  }
  .wrong {
    margin: 0 0 12px;
    font-size: 13px;
    color: #ff8f96;
  }
</style>
