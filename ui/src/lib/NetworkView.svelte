<script module lang="ts">
  import type { Listing } from "./player.svelte";

  // Kept while the player has the window, so coming back lands in the same folder.
  const at = $state({
    /** The way here: each folder opened, with the name it was opened under. */
    trail: [] as { name: string; location: string }[],
    listing: null as Listing | null,
  });
  /** The newest request: an answer to an older one is dropped. Shared, so a
   *  view that's gone can't put its late answer under a newer view's path. */
  let request = 0;
</script>

<script lang="ts">
  import { onMount } from "svelte";
  import { invoke } from "@tauri-apps/api/core";
  import { ChevronRight, Film, Folder, FolderPlus, HardDrive, LogIn, Music2, Play, Plus, RefreshCw, Server, Wifi, X } from "@lucide/svelte";
  import { contextMenu, playMenu } from "./menus.svelte";
  import Dialog from "./Dialog.svelte";
  import Page from "./Page.svelte";
  import { isMac, isWindows } from "./platform";
  import { player, type BrowseEntry, type Places } from "./player.svelte";
  import { ui } from "./ui.svelte";

  const AUDIO = /\.(mp3|m4a|m4b|aac|flac|wav|ogg|oga|opus|wma|aiff?|ape|mka|wv)$/i;

  let places = $state<Places>({ mounted: [], servers: [], found: [], problem: null });
  /** Servers answer within a few seconds, if they do. */
  const SEARCH_MS = 12_000;
  const ASKED = "revlc.networkSearched";
  let searching = $state(true);
  let problem = $state<string | null>(null);
  let searchTimer: ReturnType<typeof setTimeout> | undefined;
  // Windows' firewall asks the first time ReVLC looks around.
  let firewallAsks = $state(isWindows && !localStorage.getItem(ASKED));
  let loading = $state(false);
  let error = $state<string | null>(null);

  // The "Connect to server" box.
  let address = $state("");
  let user = $state("");
  let password = $state("");
  let remember = $state(false);
  let input = $state<HTMLInputElement>();

  const here = $derived(at.trail[at.trail.length - 1] ?? null);
  const files = $derived(at.listing?.entries.filter((e) => !e.dir) ?? []);
  const scheme = $derived(address.trim().match(/^([a-z0-9]+):\/\//i)?.[1].toLowerCase() ?? "smb");
  // The system signs in to these itself, with its own window and keychain.
  const systemSignIn = $derived((isMac && (scheme === "smb" || scheme === "afp")) || (isWindows && scheme === "smb"));
  const signsIn = $derived(!systemSignIn && scheme !== "upnp" && scheme !== "nfs");

  async function loadPlaces(again = false) {
    try {
      places = await invoke<Places>("network_places", { again });
      problem = places.problem;
    } catch (e) {
      problem = `ReVLC couldn't search your network: ${e}`;
    }
  }

  /** Looks for servers, from the start if `again`. Late ones still turn up after. */
  function search(again = false) {
    searching = true;
    problem = null;
    clearTimeout(searchTimer);
    searchTimer = setTimeout(() => {
      searching = false;
      firewallAsks = false;
      localStorage.setItem(ASKED, "1");
    }, SEARCH_MS);
    loadPlaces(again);
  }

  onMount(() => {
    search();
    // Left while a folder was opening or had failed: open it again, so the
    // page isn't blank with nothing to press.
    if (here && !at.listing) browse(at.trail);
    // Servers turn up over a few seconds, and shares get mounted and ejected.
    const timer = setInterval(() => !here && loadPlaces(), 3000);
    return () => {
      clearInterval(timer);
      clearTimeout(searchTimer);
      invoke("network_leave").catch(() => {});
    };
  });

  $effect(() => {
    if (ui.dialog === "server") input?.focus();
  });

  /** Opens a folder. `trail` is the way to it, itself included. */
  async function browse(trail: { name: string; location: string }[], sign?: { user: string; password: string }) {
    const target = trail[trail.length - 1];
    const id = ++request;
    loading = true;
    error = null;
    at.trail = trail;
    at.listing = null;
    try {
      const listing = await invoke<Listing>("network_browse", { location: target.location, user: sign?.user ?? null, password: sign?.password ?? null });
      if (id !== request) return;
      at.listing = listing;
    } catch (e) {
      if (id !== request) return;
      // Cancelling the system's sign-in window isn't a failure to report.
      if (String(e) === "Cancelled") home();
      else error = String(e);
    } finally {
      if (id === request) loading = false;
    }
  }

  function home() {
    request++;
    loading = false;
    error = null;
    at.trail = [];
    at.listing = null;
    loadPlaces();
  }

  function open(entry: BrowseEntry) {
    if (entry.dir) return browse([...at.trail, { name: entry.name, location: entry.uri }]);
    // This file, then the rest of the folder after it.
    const from = files.findIndex((f) => f.uri === entry.uri);
    return player.playFrom(files.slice(from).map((f) => f.uri));
  }

  function connect(url = "", name = "") {
    address = url;
    user = name;
    password = "";
    remember = false;
    ui.dialog = "server";
  }

  async function submit() {
    const url = address.trim();
    ui.dialog = null;
    if (remember) {
      try {
        places.servers = await invoke<Places["servers"]>("network_save",{ url, name: "", user: signsIn && user.trim() ? user.trim() : null });
      } catch (e) {
        player.notify("error", String(e));
      }
    }
    const name = url.replace(/^[a-z0-9]+:\/\/([^/@]*@)?/i, "").replace(/\/+$/, "") || url;
    await browse([{ name, location: url }], signsIn ? { user, password } : undefined);
    password = "";
  }

  async function forget(url: string) {
    try {
      places.servers = await invoke<Places["servers"]>("network_forget",{ url });
    } catch (e) {
      player.notify("error", String(e));
    }
  }

  async function addToLibrary() {
    if (!at.listing) return;
    if ((await player.addFolder(at.listing.location)) !== null) player.notify("info", "Added to your library");
  }
</script>

<Page title="Network shares">
  {#snippet actions()}
    <button class="btn pri" onclick={() => connect()}><Plus size={16} />Connect to server…</button>
  {/snippet}

  {#if here}
    <div class="scroll">
      <div class="crumbs" aria-label="Path">
        <button onclick={home}>Network shares</button>
        {#each at.trail as step, i (i)}
          <ChevronRight size={13} />
          {#if i === at.trail.length - 1}<b>{step.name}</b>{:else}<button onclick={() => browse(at.trail.slice(0, i + 1))}>{step.name}</button>{/if}
        {/each}
      </div>
      {#if loading}
        <p class="note" role="status">Opening {here.name}…</p>
      {:else if error}
        <p class="note error" role="alert">{error}</p>
        <div class="tools">
          <button class="btn small" onclick={() => browse(at.trail)}><RefreshCw size={13} />Try again</button>
          {#if here.location.includes("://")}<button class="btn small" onclick={() => connect(here.location)}><LogIn size={13} />Sign in…</button>{/if}
        </div>
      {:else if at.listing}
        <div class="tools">
          <button class="btn small" disabled={!files.length} onclick={() => player.open(files.map((f) => f.uri))}><Play size={13} fill="currentColor" />Play all</button>
          {#if at.listing.local}<button class="btn small" onclick={addToLibrary}><FolderPlus size={13} />Add to library</button>{/if}
        </div>
        <ul class="rows" aria-label="Contents of {here.name}">
          {#each at.listing.entries as entry (entry.uri)}
            <li class="row" class:picked={contextMenu.isFor(entry.uri)}
              {...entry.dir ? {} : contextMenu.on(entry.uri, entry.name, () => playMenu(() => open(entry), () => player.enqueue([entry.uri]), entry.uri))}>
              <button class="main" data-tip={entry.dir ? null : entry.name} onclick={() => open(entry)}>
                {#if entry.dir}<Folder size={17} />{:else if AUDIO.test(entry.name)}<Music2 size={17} />{:else}<Film size={17} />{/if}
                <span class="t">{entry.name}</span>
              </button>
            </li>
          {:else}
            <li class="note">Nothing to play in this folder.</li>
          {/each}
        </ul>
      {/if}
    </div>
  {:else}
    <div class="scroll">
      {#if places.mounted.length}
        <div class="label">Mounted shares</div>
        <ul class="rows" aria-label="Mounted shares">
          {#each places.mounted as place (place.path)}
            <li class="row">
              <button class="main" onclick={() => browse([{ name: place.name, location: place.path }])}><HardDrive size={17} /><span class="t">{place.name}</span><span class="d">{place.path}</span></button>
            </li>
          {/each}
        </ul>
      {/if}

      {#if places.servers.length}
        <div class="label">Saved servers</div>
        <ul class="rows" aria-label="Saved servers">
          {#each places.servers as server (server.url)}
            <li class="row">
              <!-- One with a user name needs its password first: those aren't saved. -->
              <button class="main" onclick={() => (server.user ? connect(server.url, server.user) : browse([{ name: server.name, location: server.url }]))}>
                <Server size={17} /><span class="t">{server.name}</span><span class="d">{server.url}</span>
              </button>
              <button class="act" aria-label="Forget {server.name}" data-tip="Forget this server" onclick={() => forget(server.url)}><X size={15} /></button>
            </li>
          {/each}
        </ul>
      {/if}

      <div class="label">On this network</div>
      <ul class="rows" aria-label="On this network">
        {#each places.found as found (found.uri)}
          <li class="row" class:picked={contextMenu.isFor(found.uri)}
            {...found.dir ? {} : contextMenu.on(found.uri, found.name, () => playMenu(() => player.open([found.uri]), () => player.enqueue([found.uri])))}>
            <button class="main" onclick={() => (found.dir ? browse([{ name: found.name, location: found.uri }]) : player.open([found.uri]))}>
              <Wifi size={17} /><span class="t">{found.name}</span><span class="d">{found.uri.split("://")[0].toUpperCase()}</span>
            </button>
          </li>
        {/each}
      </ul>
      {#if firewallAsks && !problem}<p class="note">Windows may ask whether ReVLC can use your network. Allow it, so ReVLC can find servers and shared folders.</p>{/if}
      <div class="search">
        <p class="note" class:error={problem} role="status">
          {#if problem}{problem}
          {:else if searching}<span class="spin"></span>{places.found.length ? "Looking for more…" : "Looking for servers and shared folders on your network…"}
          {:else}{places.found.length ? "That's everything found so far." : "No servers or shared folders were found."}{/if}
        </p>
        {#if problem || !searching}<button class="btn small" onclick={() => search(true)}><RefreshCw size={13} />Search again</button>{/if}
      </div>
      <p class="note">A share that doesn't show up can be opened by its address with Connect to server.</p>
    </div>
  {/if}
</Page>

{#if ui.dialog === "server"}
  <Dialog title="Connect to server" text="A shared folder or media server: smb://, ftp://, sftp://, nfs:// or upnp://." submitLabel="Connect" canSubmit={!!address.trim()} onsubmit={submit}>
    <input bind:this={input} bind:value={address} type="text" placeholder="smb://server/folder" spellcheck="false" autocomplete="off" autocapitalize="off" aria-label="Server address" />
    {#if signsIn}
      <label for="server-user">User name (leave empty if it doesn't need one)</label>
      <input id="server-user" bind:value={user} type="text" spellcheck="false" autocomplete="off" autocapitalize="off" />
      <label for="server-password">Password</label>
      <input id="server-password" bind:value={password} type="password" autocomplete="off" />
    {:else if systemSignIn}
      <p class="hint">{isMac ? "macOS" : "Windows"} asks for the user name and password itself if the share needs them.</p>
    {/if}
    <label class="check"><input type="checkbox" bind:checked={remember} /> Remember this server{signsIn ? " (never its password)" : ""}</label>
  </Dialog>
{/if}

<style>
  .tools {
    display: flex;
    gap: 8px;
    margin: 0 0 12px;
  }
  .search {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
  }
  .search .btn {
    margin-left: 10px;
  }
  .search .note {
    display: flex;
    align-items: center;
    gap: 9px;
  }
  .spin {
    flex: none;
    width: 13px;
    height: 13px;
    box-sizing: border-box;
    border: 2px solid rgb(255 255 255 / 0.2);
    border-top-color: var(--text);
    border-radius: 50%;
    animation: spin 0.8s linear infinite;
  }
  @keyframes spin {
    to {
      transform: rotate(360deg);
    }
  }
  .hint {
    margin: 12px 0 0;
    font-size: 12.5px;
    color: var(--muted);
  }
  .check {
    display: flex !important;
    align-items: center;
    margin-top: 16px !important;
    font-size: 13px !important;
    font-weight: 400 !important;
    color: var(--text) !important;
  }
</style>
