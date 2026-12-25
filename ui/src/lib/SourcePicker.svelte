<script lang="ts">
  import { onMount, untrack } from "svelte";
  import { invoke } from "@tauri-apps/api/core";
  import { open as openDialog } from "@tauri-apps/plugin-dialog";
  import { FileVideo, FolderOpen, Plus, X } from "@lucide/svelte";
  import Select from "./Select.svelte";
  import { player, cleanTitle, type Disc, type DiscKind } from "./player.svelte";
  import { jobs, type Source } from "./jobs.svelte";

  // What to convert or stream: files, an address, a disc, or what's playing.
  // `sources` is empty until something is chosen.
  let { sources = $bindable([]), multiple = false }: { sources: Source[]; multiple?: boolean } = $props();

  type Kind = "current" | "files" | "url" | "disc";
  // What's playing first, as it's the likeliest: the dialog was opened from it.
  const current = $derived(player.active ? player.current : null);
  const kinds = $derived<[Kind, string][]>([...(current ? [["current", "Playing now"] as [Kind, string]] : []), ["files", multiple ? "Files" : "File"], ["url", "Address"], ["disc", "Disc"]]);
  let kind = $state<Kind>(untrack(() => (player.active && player.current ? "current" : "files")));

  let files = $state<string[]>([]);
  let url = $state("");
  let discs = $state<Disc[]>([]);
  let disc = $state("");
  let title = $state("");
  const DISC_NAMES: Record<DiscKind, string> = { dvd: "DVD", bluray: "Blu-ray", cd: "Audio CD", vcd: "VCD" };
  const name = (p: string) => p.split(/[\\/]/).filter(Boolean).pop() ?? p;

  const chosen = $derived.by<Source[]>(() => {
    if (kind === "current") return current ? [{ kind: "current" }] : [];
    if (kind === "files") return files.map((uri) => ({ kind: "media", uri }));
    if (kind === "url") return /^[a-z][a-z0-9+.-]*:\/\/\S+$/i.test(url.trim()) ? [{ kind: "media", uri: url.trim() }] : [];
    const d = discs.find((d) => d.path === disc);
    return d ? [{ kind: "disc", disc: d.kind, path: d.path, title: Number.parseInt(title) || null }] : [];
  });
  $effect(() => {
    sources = chosen;
  });
  // What was playing ended: its tab goes too.
  $effect(() => {
    if (kind === "current" && !current) kind = "files";
  });

  function add(paths: string[]) {
    kind = "files";
    files = multiple ? [...new Set([...files, ...paths])] : paths.slice(0, 1);
  }

  $effect(() => {
    if (!jobs.dropped.length) return;
    const paths = jobs.dropped;
    untrack(() => {
      jobs.dropped = [];
      add(paths);
    });
  });

  async function choose() {
    const picked = await openDialog({ multiple, title: multiple ? "Choose files" : "Choose a file" });
    if (picked) add(Array.isArray(picked) ? picked : [picked]);
  }

  async function chooseDisc() {
    const dir = await openDialog({ directory: true, title: "Choose a DVD, Blu-ray or CD folder" });
    if (typeof dir !== "string") return;
    // A folder's own kind isn't known here; a DVD's is by far the commonest.
    const lower = name(dir).toLowerCase();
    discs = [{ kind: lower.includes("bdmv") ? "bluray" : "dvd", name: name(dir), path: dir }, ...discs.filter((d) => d.path !== dir)];
    disc = dir;
  }

  onMount(async () => {
    const found = (await invoke<Disc[]>("disc_list").catch(() => [])) ?? [];
    discs = [...discs, ...found];
    disc ||= discs[0]?.path ?? "";
  });
  const picked = $derived(discs.find((d) => d.path === disc));
</script>

<div class="seg" role="radiogroup" aria-label="Source">
  {#each kinds as [id, label]}
    <button type="button" role="radio" aria-checked={kind === id} class:on={kind === id} onclick={() => (kind = id)}>{label}</button>
  {/each}
</div>

<div class="source">
  {#if kind === "current" && current}
    <div class="files"><div class="file"><FileVideo size={15} /><span>{cleanTitle(current.title)}</span></div></div>
  {:else if kind === "files"}
    {#if files.length}
      <ul class="files" aria-label="Chosen files">
        {#each files as file (file)}
          <li class="file" data-tip={file}>
            <FileVideo size={15} /><span>{name(file)}</span>
            <button type="button" aria-label="Remove {name(file)}" onclick={() => (files = files.filter((f) => f !== file))}><X size={14} /></button>
          </li>
        {/each}
      </ul>
    {/if}
    {#if multiple || !files.length}
      <button type="button" class="btn" onclick={choose}><Plus size={15} />{multiple ? "Add files…" : "Choose a file…"}</button>
      {#if !files.length}<span class="hint">or drop {multiple ? "them" : "one"} here</span>{/if}
    {/if}
  {:else if kind === "url"}
    <input type="text" bind:value={url} placeholder="https://example.com/video.mp4" aria-label="Address" spellcheck="false" autocapitalize="off" autocomplete="off" {@attach (el) => el.focus()} />
  {:else}
    <div class="row">
      <div class="grow">
        <Select class="field" label="Disc" bind:value={disc} disabled={!discs.length}
          options={discs.length ? discs.map((d): [string, string] => [d.path, `${d.name} (${DISC_NAMES[d.kind]})`]) : [["", "No disc found"]]} />
      </div>
      <button type="button" class="btn" onclick={chooseDisc}><FolderOpen size={15} />Folder…</button>
      {#if picked?.kind === "dvd" || picked?.kind === "bluray"}
        <input class="title" type="text" inputmode="numeric" maxlength="4" bind:value={() => title, (v) => (title = v.replace(/\D/g, ""))} placeholder="Main title" aria-label="Title number (empty for the main one)" />
      {/if}
    </div>
  {/if}
</div>

<style>
  .source {
    margin-top: 10px;
  }
  .files {
    margin: 0 0 8px;
    padding: 4px;
    max-height: 132px;
    overflow-y: auto;
    list-style: none;
    border-radius: 9px;
    background: rgb(0 0 0 / 0.2);
  }
  .file {
    display: flex;
    align-items: center;
    gap: 8px;
    min-height: 30px;
    padding: 0 4px 0 8px;
    font-size: 13px;
  }
  .file :global(svg) {
    flex: none;
    color: var(--muted);
  }
  .file span {
    flex: 1;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .file button {
    display: grid;
    place-items: center;
    width: 24px;
    height: 24px;
    border-radius: 6px;
  }
  .file button:hover {
    background: var(--hover);
  }
  .btn {
    display: inline-flex;
    align-items: center;
    gap: 6px;
  }
  .hint {
    margin-left: 10px;
    color: var(--muted);
    font-size: 13px;
  }
  .row {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .grow {
    flex: 1;
    min-width: 0;
  }
  .row .title {
    width: 104px;
  }
</style>
