<script lang="ts">
  import { ShieldCheck, Trash2, TriangleAlert } from "@lucide/svelte";
  import type { AddonControls, Ask } from "./addonControls.svelte";
  import ExtensionIcon from "./ExtensionIcon.svelte";
  import { focusTrap } from "./focusTrap";

  // What needs an answer first: whether to trust an add-on, and with what,
  // or whether to delete it.
  let { ask, controls }: { ask: Ask; controls: AddonControls } = $props();

  const verb = $derived(ask.kind === "get" ? "Get" : ask.kind === "update" ? "Update" : ask.kind === "uninstall" ? "Uninstall" : ask.trigger ? "Run" : "Turn on");
  const heading = $derived(`${verb} ${ask.title}?`);

  /** Takes the focus while it's open. */
  function opened(dialog: HTMLElement) {
    const before = document.activeElement as HTMLElement | null;
    dialog.focus();
    return () => {
      if (before?.isConnected && before !== document.body) before.focus();
    };
  }

  function onKey(e: KeyboardEvent) {
    if (e.key !== "Escape") return;
    // Not Settings' too, if it's over that.
    e.preventDefault();
    e.stopPropagation();
    controls.cancel();
  }
</script>

<div class="backdrop" role="presentation" onpointerdown={(e) => e.target === e.currentTarget && controls.cancel()}>
  <div class="dialog" role="alertdialog" aria-modal="true" aria-label={heading} aria-describedby="addon-ask" tabindex="-1" onkeydown={onKey} {@attach opened} {@attach focusTrap}>
    <div class="icon" class:removing={ask.kind === "uninstall"}>
      {#if ask.kind === "uninstall"}<Trash2 size={24} strokeWidth={1.5} />{:else}<ExtensionIcon name={ask.icon} size={25} />{/if}
    </div>
    <h2>{heading}</h2>
    <div id="addon-ask">
      {#if ask.kind === "uninstall"}
        <p>This turns it off, deletes {ask.name} and forgets its permission. What it saved stays, in case you get it back.</p>
      {:else}
        {#if ask.uses}
          <div class="by"><ShieldCheck size={14} />Made by ReVLC, comes with the app</div>
        {:else}
          <div class="by"><TriangleAlert size={14} />Not from ReVLC · {ask.name}</div>
        {/if}
        {#if ask.changed}<p class="changed">Its file has changed since you last allowed it.</p>{/if}
        {#if ask.uses}
          <ul>
            {#each ask.uses as use (use.text)}<li><ExtensionIcon name={use.icon} />{use.text}</li>{/each}
          </ul>
          <p>Like every add-on, it runs with your permissions and could do more than this. ReVLC asks again if its file changes.</p>
        {:else}
          <p>
            An add-on runs with your permissions: it can read and change your files, start programs and use the network. Only turn on add-ons from
            people you trust. ReVLC asks again if its file changes.
          </p>
        {/if}
      {/if}
    </div>
    <div class="buttons">
      <button class="btn" onclick={controls.cancel}>Cancel</button>
      <button class="btn" class:pri={ask.kind !== "uninstall"} class:danger={ask.kind === "uninstall"} onclick={controls.confirm}>
        {ask.kind === "get" ? "Get and turn on" : verb}
      </button>
    </div>
  </div>
</div>

<style>
  .backdrop {
    position: fixed;
    inset: 0;
    display: grid;
    place-items: center;
    background: rgb(0 0 0 / 0.55);
    z-index: 60;
  }
  .dialog {
    box-sizing: border-box;
    width: min(400px, calc(100vw - 48px));
    max-height: calc(100vh - 32px);
    overflow-y: auto;
    padding: 22px;
    border-radius: 16px;
    background: linear-gradient(var(--panel), var(--panel)) var(--bg);
    border: 1px solid var(--border);
    box-shadow: 0 24px 64px rgb(0 0 0 / 0.65);
    outline: none;
  }
  .icon {
    display: grid;
    place-items: center;
    width: 48px;
    height: 48px;
    border-radius: 12px;
    background: var(--acc-soft);
    color: var(--acc);
  }
  .icon.removing {
    background: rgb(255 123 114 / 0.12);
    color: #ff8f96;
  }
  h2 {
    margin: 12px 0 2px;
    font-size: 17px;
    overflow-wrap: anywhere;
  }
  .by {
    display: flex;
    align-items: center;
    gap: 5px;
    font-size: 12px;
    color: var(--muted);
    overflow-wrap: anywhere;
  }
  .by :global(svg) {
    flex: none;
  }
  ul {
    margin: 16px 0 0;
    padding: 0;
    list-style: none;
    border-radius: 11px;
    background: rgb(255 255 255 / 0.04);
  }
  li {
    display: flex;
    align-items: center;
    gap: 11px;
    padding: 10px 12px;
    font-size: 13px;
    line-height: 1.35;
  }
  li + li {
    border-top: 1px solid var(--border);
  }
  li :global(svg) {
    flex: none;
    color: var(--muted);
  }
  p {
    margin: 14px 0 0;
    font-size: 12.5px;
    line-height: 1.5;
    color: var(--muted);
    overflow-wrap: anywhere;
  }
  h2 + div > p:first-child {
    margin-top: 6px;
  }
  .changed {
    color: #ffb36b;
  }
  .buttons {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
    margin-top: 18px;
  }
  .danger {
    background: rgb(190 40 52);
    color: #fff;
  }
  .danger:hover:not(:disabled) {
    background: rgb(205 48 60);
  }
</style>
