<script lang="ts">
  import Select from "./Select.svelte";
  import { AUDIO_CODECS, VIDEO_CODECS, type Container, type ContainerInfo, type Mode, type Profile } from "./jobs.svelte";

  // The settings behind a profile. Every change makes a new `profile`.
  let { profile, containers, onchange }: { profile: Profile; containers: ContainerInfo[]; onchange: (p: Profile) => void } = $props();

  const info = $derived(containers.find((c) => c.id === profile.container)!);
  const MODES: [Mode, string][] = [["encode", "Convert"], ["keep", "Keep as is"], ["off", "Leave out"]];

  const video = (patch: Partial<Profile["video"]>) => onchange({ ...profile, video: { ...profile.video, ...patch } });
  const audio = (patch: Partial<Profile["audio"]>) => onchange({ ...profile, audio: { ...profile.audio, ...patch } });

  function setContainer(container: Container) {
    const to = containers.find((c) => c.id === container)!;
    const { video: v, audio: a } = profile;
    onchange({
      container,
      video: { ...v, mode: to.video.length ? (info.video.length ? v.mode : "encode") : "off", codec: to.video.includes(v.codec) ? v.codec : (to.video[0] ?? v.codec) },
      audio: { ...a, codec: to.audio.includes(a.codec) ? a.codec : to.audio[0] },
    });
  }

  const number = (e: Event, max: number) => Math.min(max, Math.max(0, Number.parseFloat((e.target as HTMLInputElement).value.replace(",", ".")) || 0));
  const has = (value: number, list: [number, string][]): [number, string][] => (list.some(([v]) => v === value) ? list : [...list, [value, String(value)]]);
  const lossless = $derived(profile.audio.codec === "flac" || profile.audio.codec === "pcm");
  // x264 and x265 pick a sensible bitrate themselves; others need one.
  const auto = $derived(profile.video.codec === "h264" || profile.video.codec === "h265");
  const SCALES: [number, string][] = [[0, "Original size"], [0.75, "¾ size"], [0.5, "½ size"], [0.25, "¼ size"]];
  const sized = $derived(profile.video.width > 0 || profile.video.height > 0);
</script>

<!-- Return starts the job, which has to have what was just typed. -->
{#snippet num(id: string, label: string, value: number, placeholder: string, max: number, set: (n: number) => void)}
  <div class="cell">
    <label for={id}>{label}</label>
    <input {id} type="text" inputmode="decimal" value={value || ""} {placeholder} onchange={(e) => set(number(e, max))} onkeydown={(e) => e.key === "Enter" && set(number(e, max))} />
  </div>
{/snippet}

{#snippet modes(label: string, value: Mode, set: (m: Mode) => void)}
  <div class="seg" role="radiogroup" aria-label={label}>
    {#each MODES as [id, text]}
      <button type="button" role="radio" aria-checked={value === id} class:on={value === id} onclick={() => set(id)}>{text}</button>
    {/each}
  </div>
{/snippet}

<div class="editor" role="group" aria-label="Profile settings">
  <label for="pf-container">Format</label>
  <Select id="pf-container" class="field" value={profile.container} onchange={setContainer} options={containers.map((c): [Container, string] => [c.id, c.name])} />

  {#if info.video.length}
    <h3>Video</h3>
    {@render modes("Video", profile.video.mode, (mode) => video({ mode, subtitles: mode === "encode" && profile.video.subtitles }))}
    {#if profile.video.mode === "encode"}
      <div class="grid">
        <div class="cell">
          <label for="pf-vcodec">Codec</label>
          <Select id="pf-vcodec" class="field" value={profile.video.codec} onchange={(codec) => video({ codec })} options={info.video.map((c) => [c, VIDEO_CODECS[c]])} />
        </div>
        {@render num("pf-vb", "Bitrate (kb/s)", profile.video.bitrate, auto ? "Automatic" : "2000", 200000, (bitrate) => video({ bitrate: Math.round(bitrate) }))}
        {#if profile.video.codec === "h264" && !profile.video.bitrate}
          {@render num("pf-crf", "Quality (1 best – 51)", profile.video.quality, "23", 51, (quality) => video({ quality: Math.round(quality) }))}
        {/if}
        {@render num("pf-fps", "Frame rate (fps)", profile.video.fps, "Original", 240, (fps) => video({ fps }))}
        <div class="cell">
          <label for="pf-scale">Scale</label>
          <Select id="pf-scale" class="field" value={sized ? 0 : profile.video.scale} disabled={sized} onchange={(scale) => video({ scale })} options={sized ? [[0, "Set by the size"]] : has(profile.video.scale, SCALES)} />
        </div>
        {@render num("pf-w", "Width", profile.video.width, "Automatic", 8192, (width) => video({ width: Math.round(width) }))}
        {@render num("pf-h", "Height", profile.video.height, "Automatic", 8192, (height) => video({ height: Math.round(height) }))}
      </div>
      <div class="checks">
        <label class="check"><input type="checkbox" checked={profile.video.deinterlace} onchange={(e) => video({ deinterlace: e.currentTarget.checked })} />Deinterlace</label>
        <label class="check"><input type="checkbox" checked={profile.video.denoise} onchange={(e) => video({ denoise: e.currentTarget.checked })} />Reduce noise</label>
        <label class="check"><input type="checkbox" checked={profile.video.sharpen} onchange={(e) => video({ sharpen: e.currentTarget.checked })} />Sharpen</label>
        {#if profile.video.codec === "h264"}
          <label class="check"><input type="checkbox" checked={profile.video.baseline} onchange={(e) => video({ baseline: e.currentTarget.checked })} />For older devices (baseline)</label>
        {/if}
      </div>
    {/if}
  {/if}

  <h3>Audio</h3>
  {@render modes("Audio", profile.audio.mode, (mode) => audio({ mode }))}
  {#if profile.audio.mode === "encode"}
    <div class="grid">
      <div class="cell">
        <label for="pf-acodec">Codec</label>
        <Select id="pf-acodec" class="field" value={profile.audio.codec} onchange={(codec) => audio({ codec })} options={info.audio.map((c) => [c, AUDIO_CODECS[c]])} />
      </div>
      {#if !lossless}{@render num("pf-ab", "Bitrate (kb/s)", profile.audio.bitrate, "Automatic", 1024, (bitrate) => audio({ bitrate: Math.round(bitrate) }))}{/if}
      <div class="cell">
        <label for="pf-ch">Channels</label>
        <Select id="pf-ch" class="field" value={profile.audio.channels} onchange={(channels) => audio({ channels })} options={has(profile.audio.channels, [[0, "Original"], [1, "Mono"], [2, "Stereo"], [6, "5.1"]])} />
      </div>
      <div class="cell">
        <label for="pf-rate">Sample rate</label>
        <Select id="pf-rate" class="field" value={profile.audio.rate} onchange={(rate) => audio({ rate })} options={has(profile.audio.rate, [[0, "Original"], [22050, "22.05 kHz"], [44100, "44.1 kHz"], [48000, "48 kHz"]])} />
      </div>
    </div>
    <div class="checks">
      <label class="check"><input type="checkbox" checked={profile.audio.normalize} onchange={(e) => audio({ normalize: e.currentTarget.checked })} />Even out the volume</label>
    </div>
  {/if}
</div>

<style>
  .editor {
    margin-top: 10px;
    padding: 2px 12px 12px;
    border-radius: 10px;
    background: rgb(255 255 255 / 0.03);
    border: 1px solid var(--border);
  }
  h3 {
    margin: 16px 0 8px;
    font-size: 13px;
  }
  .grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(150px, 1fr));
    column-gap: 10px;
  }
  .cell {
    min-width: 0;
  }
  .checks {
    display: flex;
    flex-wrap: wrap;
    gap: 0 18px;
  }
  .checks label.check.check {
    display: flex;
    align-items: center;
    font-weight: 400;
    font-size: 13px;
    color: var(--text);
    margin: 12px 0 0;
  }
</style>
