<script lang="ts">
  import { invoke } from "@tauri-apps/api/core";
  import { Trash2 } from "@lucide/svelte";
  import Select from "./Select.svelte";
  import ProfileEditor from "./ProfileEditor.svelte";
  import { type ContainerInfo, type ConvertOptions, type NamedProfile, type Profile } from "./jobs.svelte";

  // VLC's profiles and the user's own, with their settings to change.
  // `fits` limits them to the formats that can be used here.
  let {
    options = $bindable(),
    chosen = $bindable(),
    fits = () => true,
  }: { options: ConvertOptions; chosen: NamedProfile; fits?: (c: ContainerInfo) => boolean } = $props();

  /** The id of a profile changed here and not saved. */
  const CUSTOM = "custom";

  let editing = $state(false);
  let naming = $state(false);
  let name = $state("");
  let error = $state<string | null>(null);

  const containers = $derived(options.containers.filter(fits));
  const usable = $derived([...options.saved, ...options.profiles].filter((p) => containers.some((c) => c.id === p.profile.container)));
  const list = $derived<[string, string][]>([...(chosen.id === CUSTOM ? [[CUSTOM, chosen.name] as [string, string]] : []), ...usable.map((p): [string, string] => [p.id, p.name])]);
  const mine = $derived(options.saved.some((p) => p.id === chosen.id));

  // One that can't be used any more (another way of streaming was picked)
  // gives way to the first that can.
  $effect(() => {
    if (!containers.some((c) => c.id === chosen.profile.container) && usable.length) chosen = usable[0];
  });

  function pick(id: string) {
    const p = usable.find((p) => p.id === id);
    if (!p) return;
    // Drawing subtitles is asked for apart from the profile.
    const subtitles = chosen.profile.video.subtitles && p.profile.video.mode === "encode";
    chosen = { ...p, profile: { ...p.profile, video: { ...p.profile.video, subtitles: subtitles || p.profile.video.subtitles } } };
    naming = false;
  }

  function change(profile: Profile) {
    const base = chosen.id === CUSTOM ? chosen.name : `Custom (from ${chosen.name})`;
    chosen = { id: CUSTOM, name: base, profile };
  }

  async function save() {
    error = null;
    try {
      const saved = await invoke<NamedProfile>("convert_profile_save", { name, profile: chosen.profile });
      options = { ...options, saved: [...options.saved.filter((p) => p.id !== saved.id), saved] };
      chosen = saved;
      naming = false;
    } catch (e) {
      error = String(e);
    }
  }

  async function remove() {
    const id = chosen.id;
    await invoke("convert_profile_delete", { id }).catch(() => {});
    options = { ...options, saved: options.saved.filter((p) => p.id !== id) };
    chosen = usable[0];
  }

  function onNameKey(e: KeyboardEvent) {
    // Return saves the profile rather than starting the job, and Escape
    // leaves the dialog open.
    if (e.key !== "Enter" && e.key !== "Escape") return;
    e.preventDefault();
    e.stopPropagation();
    if (e.key === "Enter") save();
    else naming = false;
  }
</script>

<label for="profile">Profile</label>
<div class="row">
  <div class="grow"><Select id="profile" class="field" value={chosen.id} options={list} onchange={pick} /></div>
  {#if mine}
    <button type="button" class="btn icon" aria-label="Delete this profile" data-tip="Delete this profile" onclick={remove}><Trash2 size={15} /></button>
  {/if}
  <button type="button" class="btn" aria-expanded={editing} onclick={() => (editing = !editing)}>{editing ? "Hide settings" : "Customise…"}</button>
</div>

{#if editing}
  <ProfileEditor profile={chosen.profile} {containers} onchange={change} />
  {#if naming}
    <div class="row save">
      <input type="text" bind:value={name} aria-label="Profile name" placeholder="Profile name" onkeydown={onNameKey} {@attach (el) => el.focus()} />
      <button type="button" class="btn" disabled={!name.trim()} onclick={save}>Save</button>
    </div>
  {:else if chosen.id === CUSTOM}
    <div class="row save">
      <button type="button" class="btn" onclick={() => { naming = true; name = ""; }}>Save as a profile…</button>
    </div>
  {/if}
  {#if error}<p class="error" role="alert">{error}</p>{/if}
{/if}

<style>
  .row {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .grow {
    flex: 1;
    min-width: 0;
  }
  .icon {
    padding: 0 10px;
  }
  .save {
    margin-top: 10px;
  }
  .error {
    margin: 8px 0 0;
    color: #ff7b72;
    font-size: 13px;
  }
</style>
