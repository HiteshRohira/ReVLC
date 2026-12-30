<script lang="ts">
  import { onMount } from "svelte";
  import { player, type Notice, type NoticeAction } from "./player.svelte";

  // A notice's button, such as Undo. The notice goes after a while, but not
  // from under the pointer or the keyboard.
  let { id, action }: { id: Notice["id"]; action: NoticeAction } = $props();

  const SHOWN_MS = 8000;
  let button: HTMLButtonElement;
  let timer: ReturnType<typeof setTimeout> | undefined;

  const hold = () => clearTimeout(timer);
  function release() {
    hold();
    timer = setTimeout(() => player.dismiss(id), SHOWN_MS);
  }

  onMount(() => {
    release();
    // What was pressed with a key is gone or off now, so the focus comes here.
    if (action.focus) button.focus();
    return hold;
  });

  function onKey(e: KeyboardEvent) {
    // The player's own keys otherwise.
    if (e.key === "Enter" || e.key === " ") e.stopPropagation();
    else if (e.key === "Escape") {
      e.stopPropagation();
      player.dismiss(id);
    }
  }
</script>

<button bind:this={button} onclick={() => (player.dismiss(id), action.run())} onkeydown={onKey} onfocus={hold} onblur={release} onpointerenter={hold}
  onpointerleave={() => document.activeElement !== button && release()}>{action.label}</button>

<style>
  button {
    flex: none;
    height: 26px;
    padding: 0 11px;
    border-radius: 7px;
    background: var(--hover-strong);
    font-weight: 600;
    pointer-events: auto;
  }
  button:hover {
    background: rgb(255 255 255 / 0.22);
  }
</style>
