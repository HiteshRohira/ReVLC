<script lang="ts">
  import { onMount, untrack } from "svelte";
  import { invoke } from "@tauri-apps/api/core";
  import { open as openDialog } from "@tauri-apps/plugin-dialog";
  import Dialog from "./Dialog.svelte";
  import ProfilePicker from "./ProfilePicker.svelte";
  import Select from "./Select.svelte";
  import SourcePicker from "./SourcePicker.svelte";
  import { MANY_AUDIO, type ConvertOptions, type Inspected, type NamedProfile, type Source } from "./jobs.svelte";
  import { SUBTITLE_EXTENSIONS, player } from "./player.svelte";
  import { ui } from "./ui.svelte";

  let options = $state<ConvertOptions | null>(null);
  let chosen = $state<NamedProfile | null>(null);
  let sources = $state<Source[]>([]);
  let folder = $state("");
  let name = $state("");
  let allAudio = $state(true);
  /** A subtitle track's place, or "file". */
  let subtitle = $state("0");
  let subtitleFile = $state<string | null>(null);
  let textTracks = $state<string[]>([]);
  let error = $state<string | null>(null);
  let starting = $state(false);

  const video = $derived(chosen?.profile.video);
  const base = (p: string) => p.split(/[\\/]/).filter(Boolean).pop() ?? p;
  const single = $derived(sources.length === 1 && !(sources[0].kind === "disc" && sources[0].disc === "cd") ? sources[0] : null);

  // Subtitles picked for one video aren't another's.
  const source = $derived(single && JSON.stringify([single, single.kind === "current" && player.current?.uri]));
  $effect(() => {
    void source;
    subtitle = "0";
    subtitleFile = null;
  });

  /** Whether an address looks typed to its end, not still halfway its host. */
  function complete(url: string) {
    const [, host, path] = /^[a-z][a-z0-9+.-]*:\/\/(?:[^/?#\s]*@)?(\[[^\]\s]+\]|[^/?#:\s]+)(?::\d+)?([/?#].*)?$/i.exec(url) ?? [];
    return !!host && (!!path || host === "localhost" || host.startsWith("[") || /^\d+(\.\d+){3}$|\.[a-z][a-z0-9-]+$/i.test(host));
  }

  // The subtitle tracks of a single source, to pick from by name.
  const drawing = $derived(!!video?.subtitles);
  $effect(() => {
    void source;
    textTracks = [];
    const from = untrack(() => single);
    if (!from || !drawing) return;
    const typed = from.kind === "media" && from.uri.includes("://");
    if (typed && !complete(from.uri)) return;
    let old = false;
    // Not at every key: looking connects to the address.
    const timer = setTimeout(async () => {
      const found = await invoke<Inspected>("convert_inspect", { source: from }).catch(() => null);
      if (old || !found) return;
      textTracks = found.tracks.filter((t) => t.kind === "text").map((t, i) => [`Track ${i + 1}`, t.language, t.description].filter(Boolean).join(" · "));
      if (Number(subtitle) >= textTracks.length) subtitle = "0";
    }, typed ? 800 : 0);
    return () => {
      old = true;
      clearTimeout(timer);
    };
  });
  const subtitleOptions = $derived<[string, string][]>([
    ...(textTracks.length ? textTracks.map((t, i): [string, string] => [String(i), t]) : [["0", single ? "First track, if it has one" : "First track of each"] as [string, string]]),
    ...(single && subtitleFile ? [["file", base(subtitleFile)] as [string, string]] : []),
    ...(single ? [["pick", subtitleFile ? "Another file…" : "From a file…"] as [string, string]] : []),
  ]);

  async function pickSubtitle(value: string) {
    if (value !== "pick") return;
    // Until another one is chosen.
    subtitle = subtitleFile ? "file" : "0";
    const file = await openDialog({ multiple: false, title: "Choose subtitles", filters: [{ name: "Subtitles", extensions: SUBTITLE_EXTENSIONS }] });
    if (typeof file !== "string") return;
    subtitleFile = file;
    subtitle = "file";
  }

  /** In a copy: the profile itself is one of the list's. */
  function drawSubtitles(subtitles: boolean) {
    if (chosen) chosen = { ...chosen, profile: { ...chosen.profile, video: { ...chosen.profile.video, subtitles } } };
  }

  async function chooseFolder() {
    const dir = await openDialog({ directory: true, title: "Save in", defaultPath: folder });
    if (typeof dir === "string") folder = dir;
  }

  async function submit() {
    if (!chosen || starting) return;
    starting = true;
    error = null;
    try {
      const picked = subtitle === "file" ? (subtitleFile && single ? { file: subtitleFile } : null) : { track: Number(subtitle) };
      await invoke("convert_start", {
        request: {
          sources, profileId: chosen.id, profileName: chosen.name, profile: chosen.profile, allAudio,
          subtitle: chosen.profile.video.subtitles ? picked : null, folder, name: single && name.trim() ? name.trim() : null,
        },
      });
      ui.dialog = "jobs";
    } catch (e) {
      error = String(e);
    }
    starting = false;
  }

  onMount(async () => {
    try {
      const o = await invoke<ConvertOptions>("convert_options");
      options = o;
      folder = o.folder;
      chosen = [...o.saved, ...o.profiles].find((p) => p.id === o.last) ?? o.profiles[0];
    } catch (e) {
      error = String(e);
    }
  });
</script>

<Dialog title="Convert / save" tall submitLabel={sources.length > 1 ? `Convert ${sources.length} files` : "Convert"} canSubmit={!!sources.length && !!chosen && !!folder && !starting} onsubmit={submit}>
  <SourcePicker bind:sources multiple />

  {#if options && chosen}
    <ProfilePicker bind:options bind:chosen />
    {#if chosen.profile.audio.mode !== "off" && MANY_AUDIO.includes(chosen.profile.container) && !chosen.profile.video.subtitles}
      <label class="check"><input type="checkbox" bind:checked={allAudio} />Keep every audio track</label>
    {/if}
    {#if chosen.profile.video.mode === "encode"}
      <label class="check"><input type="checkbox" checked={chosen.profile.video.subtitles} onchange={(e) => drawSubtitles(e.currentTarget.checked)} />Draw subtitles into the picture</label>
      {#if chosen.profile.video.subtitles}
        <Select class="field" label="Subtitles to draw" bind:value={subtitle} options={subtitleOptions} onchange={pickSubtitle} />
      {/if}
    {/if}

    <label for="convert-folder">Save in</label>
    <div class="row">
      <input id="convert-folder" type="text" readonly value={folder} data-tip={folder} />
      <button type="button" class="btn" onclick={chooseFolder}>Choose…</button>
    </div>
    {#if single}
      <label for="convert-name">File name</label>
      <input id="convert-name" type="text" bind:value={name} placeholder="Same as the original" spellcheck="false" autocomplete="off" />
    {/if}
    <p class="note">Files already there are never replaced: a number is added to the name.</p>
  {/if}
  {#if error}<p class="error" role="alert">{error}</p>{/if}
</Dialog>

<style>
  label.check.check {
    display: flex;
    align-items: center;
    font-size: 13px;
    font-weight: 400;
    color: var(--text);
  }
  .check + :global(.select) {
    margin-top: 8px;
  }
  .row {
    display: flex;
    gap: 8px;
  }
  .row input {
    flex: 1;
    min-width: 0;
    text-overflow: ellipsis;
  }
  .row .btn {
    height: auto;
  }
  .note {
    margin: 8px 0 0;
    color: var(--muted);
    font-size: 12px;
  }
  .error {
    margin: 12px 0 0;
    color: #ff7b72;
    font-size: 13px;
  }
</style>
