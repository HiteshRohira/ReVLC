<script lang="ts">
  import { onDestroy, onMount } from "svelte";
  import { Channel, invoke } from "@tauri-apps/api/core";
  import Dialog from "./Dialog.svelte";
  import ProfilePicker from "./ProfilePicker.svelte";
  import SourcePicker from "./SourcePicker.svelte";
  import { type ConvertOptions, type NamedProfile, type Source, type Stream, type StreamMethod } from "./jobs.svelte";
  import { player } from "./player.svelte";
  import { ui } from "./ui.svelte";

  // VLC's default ports. None needs an administrator.
  const METHODS: { id: StreamMethod; label: string; port: number; text: string }[] = [
    { id: "http", label: "HTTP", port: 8080, text: "Anyone who can reach this computer can open the address below in ReVLC, another player or a browser that knows the format." },
    { id: "rtsp", label: "RTSP", port: 8554, text: "Anyone who can reach this computer can open the address below in ReVLC and other players." },
    { id: "rtp", label: "RTP", port: 5004, text: "Sent to one computer, or to everyone who listens to a group address like 239.0.0.1." },
    { id: "udp", label: "UDP", port: 1234, text: "Sent to one computer, or to everyone who listens to a group address like 239.0.0.1." },
  ];

  let options = $state<ConvertOptions | null>(null);
  let chosen = $state<NamedProfile | null>(null);
  let sources = $state<Source[]>([]);
  let method = $state<StreamMethod>("http");
  let port = $state("8080");
  let path = $state("/");
  let address = $state("");
  let alsoPlay = $state(false);
  let preview = $state<{ sout: string; url: string; online: boolean } | null>(null);
  let problem = $state<string | null>(null);
  let error = $state<string | null>(null);
  let starting = $state(false);

  const about = $derived(METHODS.find((m) => m.id === method)!);
  const serves = $derived(method === "http" || method === "rtsp");
  const target = $derived(chosen && { method, address, port: /^\d{1,5}$/.test(port.trim()) && Number(port) <= 65535 ? Number(port) : 0, path, profile: chosen.profile });

  function setMethod(m: StreamMethod) {
    // A port typed in stays; the last method's default doesn't.
    if (Number(port) === about.port) port = String(METHODS.find((o) => o.id === m)!.port);
    method = m;
  }

  // The address and libVLC's description of the stream, as they change.
  $effect(() => {
    if (!target) return;
    let old = false;
    const asked = $state.snapshot(target);
    invoke<typeof preview>("stream_preview", { target: asked })
      .then((p) => !old && ([preview, problem] = [p, null]))
      .catch((e) => !old && ([preview, problem] = [null, String(e)]));
    return () => (old = true);
  });

  // Why it couldn't start is about what was set then.
  $effect(() => {
    void JSON.stringify([target, sources]);
    error = null;
  });

  // Closing the dialog while the stream starts cancels it, whether or not
  // it has an id yet. Not $state: teardown would read the value from before
  // the change that closed the dialog, and stop a stream that did start.
  let id: number | null = null;
  let begun = false;
  let closed = false;
  const cancel = () => id !== null && invoke("stream_stop", { id }).catch(() => {});
  onDestroy(() => {
    closed = true;
    if (!begun) cancel();
  });

  async function submit() {
    if (!target || starting) return;
    starting = true;
    error = null;
    id = null;
    const onid = new Channel<number>((n) => {
      id = n;
      if (closed) cancel();
    });
    try {
      const stream = await invoke<Stream>("stream_start", { request: { source: sources[0], target, subtitle: null, alsoPlay }, begun: onid });
      if (closed) return;
      begun = true;
      ui.dialog = "streams";
      if (alsoPlay) player.playStream(stream.id);
    } catch (e) {
      error = String(e);
    }
    starting = false;
  }

  onMount(async () => {
    try {
      const o = await invoke<ConvertOptions>("convert_options");
      options = o;
      chosen = o.profiles.find((p) => p.id === "h264-ts") ?? o.profiles[0];
    } catch (e) {
      error = String(e);
    }
  });
</script>

<Dialog title="Stream to the network" tall submitLabel={starting ? "Starting…" : "Stream"} canSubmit={!!sources.length && !!preview && !starting} onsubmit={submit}>
  <SourcePicker bind:sources />

  <label for="stream-method">Send by</label>
  <div class="seg" id="stream-method" role="radiogroup" aria-label="Send by">
    {#each METHODS as m}
      <button type="button" role="radio" aria-checked={method === m.id} class:on={method === m.id} onclick={() => setMethod(m.id)}>{m.label}</button>
    {/each}
  </div>
  <p class="note">{about.text}</p>

  <div class="row">
    {#if !serves}
      <div class="grow">
        <label for="stream-address">Address</label>
        <input id="stream-address" type="text" bind:value={address} placeholder="192.168.1.20 or 239.0.0.1" spellcheck="false" autocapitalize="off" autocomplete="off" />
      </div>
    {/if}
    <div class="port">
      <label for="stream-port">Port</label>
      <input id="stream-port" type="text" inputmode="numeric" bind:value={port} autocomplete="off" />
    </div>
    {#if serves}
      <div class="grow">
        <label for="stream-path">Path</label>
        <input id="stream-path" type="text" bind:value={path} placeholder="/" spellcheck="false" autocapitalize="off" autocomplete="off" />
      </div>
    {/if}
  </div>

  {#if options && chosen}
    <ProfilePicker bind:options bind:chosen fits={(c) => (method === "http" ? c.http : c.network)} />
    {#if chosen.profile.video.mode === "encode"}
      <label class="check"><input type="checkbox" bind:checked={chosen.profile.video.subtitles} />Draw subtitles into the picture</label>
    {/if}
  {/if}
  <label class="check"><input type="checkbox" bind:checked={alsoPlay} />Play it here too</label>

  {#if preview}
    <label for="stream-url">Address to open</label>
    <input id="stream-url" type="text" readonly value={preview.url} />
    {#if !preview.online}<p class="note">This computer isn't on a network, so only it can open the stream.</p>{/if}
    <details>
      <summary>Stream output string</summary>
      <code>{preview.sout}</code>
    </details>
  {:else if problem}
    <p class="note" role="status">{problem}</p>
  {/if}
  <p class="note warn">{serves
      ? "There's no password: anyone who can reach this computer can watch, usually the devices on your network. Your system's firewall may ask whether to allow it."
      : "The stream isn't encrypted: others on the same network may be able to watch."}</p>
  {#if error}<p class="error" role="alert">{error}</p>{/if}
</Dialog>

<style>
  .row {
    display: flex;
    gap: 10px;
  }
  .grow {
    flex: 1;
    min-width: 0;
  }
  .port {
    width: 96px;
  }
  .note {
    margin: 8px 0 0;
    color: var(--muted);
    font-size: 12px;
  }
  .warn {
    margin-top: 14px;
  }
  label.check.check {
    display: flex;
    align-items: center;
    font-size: 13px;
    font-weight: 400;
    color: var(--text);
  }
  details {
    margin-top: 12px;
    font-size: 12px;
    color: var(--muted);
  }
  code {
    display: block;
    margin-top: 6px;
    padding: 8px 10px;
    border-radius: 8px;
    background: rgb(0 0 0 / 0.3);
    font-size: 11.5px;
    overflow-wrap: anywhere;
    user-select: text;
    -webkit-user-select: text;
  }
  .error {
    margin: 12px 0 0;
    color: #ff7b72;
    font-size: 13px;
  }
</style>
