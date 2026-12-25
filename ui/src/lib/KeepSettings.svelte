<script lang="ts">
  import { player, STEREO_MODES, TRANSFORMS, ZOOMS } from "./player.svelte";

  // The player menu's "Remember for this video": what's kept, and forgetting it.

  const kept = $derived(player.kept);
  const s = $derived(player.state);
  const seconds = (ms: number) => `${ms > 0 ? "+" : ""}${(ms / 1000).toFixed(2)} s`;

  // Only what isn't the usual; the rest is as remembered, but not news.
  const list = $derived.by(() => {
    const e = player.effects;
    const filters = Object.values(e.filters).filter((f) => f.enabled).length;
    const more = [e.logo.enabled && "logo", e.marquee.enabled && "text"].filter(Boolean).join(", ");
    const rows: [string, string | false | null][] = [
      ["Speed", Math.abs(s.rate - 1) > 0.001 && `${Math.round(s.rate * 100) / 100}×`],
      ["Audio delay", s.audioDelay !== 0 && seconds(s.audioDelay)],
      ["Subtitle delay", s.subtitleDelay !== 0 && seconds(s.subtitleDelay)],
      ["Aspect ratio", player.aspect],
      ["Crop", player.crop],
      ["Zoom", e.zoom !== 0 && (ZOOMS.find(([z]) => z === e.zoom)?.[1] ?? `${Math.round(e.zoom * 100)}%`)],
      ["Deinterlace", player.deinterlaceChoice !== null && (player.deinterlaceChoice ? "On" : "Off")],
      ["Rotation", e.transform !== "none" && (TRANSFORMS.find(([t]) => t === e.transform)?.[1] ?? "On")],
      ["Colours", e.adjust.enabled && "Adjusted"],
      ["Filters", filters > 0 && `${filters} on`],
      ["Overlay", more],
      ["Equaliser", e.equalizer.enabled && "On"],
      ["Stereo mode", e.stereo !== "stereo" && (STEREO_MODES.find(([m]) => m === e.stereo)?.[1] ?? null)],
      ["Volume", kept.volume && `${s.volume}%`],
    ];
    return rows.filter((r): r is [string, string] => !!r[1]);
  });

  let options = $derived(kept.options);
  // One change at a time, in order: a click on a button here first leaves the
  // options field, which saves what was typed. Each builds on the one before.
  let volume = $derived(kept.volume);
  let saved = $derived(kept.options);
  let last: Promise<unknown> = Promise.resolve();
  const inTurn = (change: () => Promise<unknown>) => (last = last.then(change));
  function saveOptions() {
    const typed = options.trim();
    void inTurn(async () => {
      if (kept.on && typed !== saved && (await player.keepSettings(true, volume, typed))) saved = typed;
    });
  }
  const toggleVolume = () =>
    inTurn(async () => {
      const next = !volume;
      if (await player.keepSettings(true, next, saved)) volume = next;
    });
  const keep = (on: boolean) => inTurn(() => player.keepSettings(on));
</script>

<button class="it" role="menuitemcheckbox" aria-checked={kept.on} onclick={() => keep(!kept.on)}>
  <span class="lab">Remember for this video</span><span class="tog" class:on={kept.on}></span>
</button>
{#if kept.on}
  <p>Speed, delays, picture, effects and sound start this way whenever this video plays. Other videos keep the usual ones.</p>
  <hr />
  <dl>
    {#each list as [name, value]}<dt>{name}</dt><dd>{value}</dd>{:else}<p class="none">Everything is as usual so far. What you change now is kept.</p>{/each}
  </dl>
  <hr />
  <button class="it" role="menuitemcheckbox" aria-checked={kept.volume} onclick={toggleVolume}>
    <span class="lab">The volume too</span><span class="tog" class:on={kept.volume}></span>
  </button>
  <div class="opts">
    <label for="keep-options">libVLC options</label>
    <input id="keep-options" type="text" placeholder=":start-time=30 :network-caching=3000" bind:value={options} spellcheck="false" autocomplete="off"
      onkeydown={(e) => { e.stopPropagation(); if (e.key === "Enter") saveOptions(); }} onblur={saveOptions} />
  </div>
  <hr />
  <button class="it" onclick={() => keep(false)}><span class="lab">Forget</span></button>
{:else}
  <p>Keeps the speed, delays, picture, effects and sound you set now for this video only. The audio and subtitle tracks you pick are always remembered.</p>
{/if}

<style>
  .it {
    display: flex;
    align-items: center;
    gap: 12px;
    width: 100%;
    padding: 9px 16px;
    text-align: left;
  }
  .it:hover,
  .it:focus-visible {
    background: var(--hover);
    outline: none;
  }
  .lab {
    flex: 1;
  }
  p {
    margin: 4px 16px 8px;
    font-size: 12.5px;
    line-height: 1.4;
    color: var(--muted);
  }
  hr {
    border: 0;
    border-top: 1px solid var(--border);
    margin: 6px 0;
  }
  dl {
    display: grid;
    grid-template-columns: auto 1fr;
    gap: 6px 16px;
    margin: 8px 16px;
  }
  dt {
    color: var(--muted);
  }
  dd {
    margin: 0;
    text-align: right;
    font-variant-numeric: tabular-nums;
  }
  dl .none {
    grid-column: 1 / -1;
    margin: 0;
  }
  .opts {
    padding: 6px 16px;
  }
  .opts label {
    display: block;
    margin-bottom: 5px;
    font-size: 12px;
    color: var(--muted);
  }
  .opts input {
    box-sizing: border-box;
    width: 100%;
    height: 30px;
    padding: 0 10px;
    border: 1px solid var(--border);
    border-radius: 7px;
    background: rgb(0 0 0 / 0.3);
    color: var(--text);
    font: inherit;
    font-size: 12.5px;
  }
  .tog {
    position: relative;
    flex-shrink: 0;
    width: 30px;
    height: 18px;
    border-radius: 9px;
    background: rgb(255 255 255 / 0.22);
    transition: background 0.15s;
  }
  .tog::after {
    content: "";
    position: absolute;
    left: 2px;
    top: 2px;
    width: 14px;
    height: 14px;
    border-radius: 50%;
    background: #fff;
    transition: transform 0.15s;
  }
  .tog.on {
    background: var(--acc);
  }
  .tog.on::after {
    transform: translateX(12px);
    background: var(--on-acc);
  }
  @media (prefers-reduced-motion: reduce) {
    .tog,
    .tog::after {
      transition: none;
    }
  }
</style>
