<script lang="ts">
  import { onMount, tick } from "svelte";
  import { open as openDialog } from "@tauri-apps/plugin-dialog";
  import { ChevronDown, ChevronRight, Download, FolderOpen, Link, Plus, Puzzle, RotateCw, Search, Upload, X } from "@lucide/svelte";
  import AddonAsk from "./AddonAsk.svelte";
  import AddonPower from "./AddonPower.svelte";
  import AddonRow from "./AddonRow.svelte";
  import ExtensionIcon from "./ExtensionIcon.svelte";
  import Page from "./Page.svelte";
  import { AddonControls } from "./addonControls.svelte";
  import { extensions, type CatalogItem, type ExtensionInfo, type Listing, type LogLine } from "./extensions.svelte";
  import { shown } from "./shown.svelte";

  type Tab = "explore" | "installed";

  let tab = $state<Tab>("explore");
  let query = $state("");
  let category = $state("All");
  let catalog = $state<CatalogItem[]>([]);
  let listing = $state<Listing | null>(null);
  let log = $state<LogLine[]>([]);
  // What's being installed: a catalog id, or an address or file.
  let installing = $state<string | null>(null);
  let installOpen = $state(false);
  let installUrl = $state("");
  let urlInput = $state<HTMLInputElement>();
  let logsOpen = $state(false);
  const controls = new AddonControls(load);

  const CATEGORIES = ["All", "Sync", "Social", "Downloads"];

  const categories = $derived.by(() => {
    const extra = catalog.map((c) => c.category).filter((c) => c && !CATEGORIES.includes(c));
    return [...CATEGORIES, ...new Set(extra)];
  });

  const q = $derived(query.trim().toLowerCase());

  const filteredCatalog = $derived(
    catalog.filter((item) => {
      if (category !== "All" && item.category !== category) return false;
      if (!q) return true;
      return [item.title, item.description, item.category, item.author, item.file].some((s) => s.toLowerCase().includes(q));
    }),
  );

  const filteredInstalled = $derived(
    (listing?.extensions ?? []).filter((x) => {
      if (!q) return true;
      return [x.title, x.name, x.description ?? "", x.shortdesc ?? "", x.author ?? ""].some((s) => s.toLowerCase().includes(q));
    }),
  );

  const installedByFile = $derived(new Map(listing?.extensions.map((x) => [x.name, x])));
  // An add-on's own error shows with it, so isn't repeated above the list.
  const error = $derived(listing?.extensions.some((x) => x.error === controls.error) ? null : controls.error);

  /** The catalog's icon for an add-on, or that of the page it added. */
  const iconOf = (file: string) => catalog.find((c) => c.file === file)?.icon ?? (shown.pages.find((p) => p.extension === file)?.icon || "puzzle");

  async function load() {
    try {
      [catalog, listing, log] = await Promise.all([extensions.catalog(), extensions.list(), extensions.log()]);
    } catch (e) {
      controls.error = String(e);
    }
  }

  /** Installs an add-on, then asks whether to trust it. */
  async function install(what: string, work: () => Promise<ExtensionInfo>) {
    installing = what;
    controls.error = null;
    controls.cancel();
    try {
      const installed = await work();
      await load();
      if (!installed.allowed) controls.question(installed);
      return true;
    } catch (e) {
      controls.error = String(e);
      return false;
    } finally {
      installing = null;
    }
  }

  const installItem = (item: CatalogItem) => {
    const { url, id } = item;
    void install(id, () => (url ? extensions.installUrl(url) : extensions.installBundled(id)));
  };

  /** Installs one that isn't in the catalog, and shows it in the list. */
  async function installCustom(what: string, work: () => Promise<ExtensionInfo>) {
    if (!(await install(what, work))) return;
    installUrl = "";
    installOpen = false;
    query = "";
    tab = "installed";
  }

  function submitInstallUrl(e: SubmitEvent) {
    e.preventDefault();
    const url = installUrl.trim();
    if (url) void installCustom(url, () => extensions.installUrl(url));
  }

  async function pickInstallFile() {
    const picked = await openDialog({
      multiple: false,
      title: "Install Lua add-on",
      filters: [{ name: "Lua add-on", extensions: ["lua"] }],
    });
    if (typeof picked === "string") await installCustom(picked, () => extensions.installFile(picked));
  }

  async function toggleInstaller(open: boolean) {
    installOpen = open;
    if (!open) return;
    await tick();
    urlInput?.focus();
  }

  onMount(() => {
    void load();
    const off = extensions.onChanged(() => void load());
    return () => {
      void off.then((f) => f());
    };
  });
</script>

<Page title="Add-ons">
  {#snippet actions()}
    <div class="search">
      <Search size={15} />
      <input type="search" aria-label="Search add-ons" placeholder="Search add-ons" bind:value={query} spellcheck="false" />
    </div>
    <button class="btn head" aria-expanded={installOpen} onclick={() => toggleInstaller(!installOpen)}><Plus size={16} />Install…</button>
    <button class="btn head icon" aria-label="Open add-ons folder" data-tip="Open add-ons folder" onclick={() => extensions.openFolder().catch((e) => (controls.error = String(e)))}>
      <FolderOpen size={16} />
    </button>
    <button class="btn head icon" aria-label="Reload add-ons" data-tip="Reload" onclick={load}><RotateCw size={15} /></button>
  {/snippet}

  <div class="scroll">
    {#if installOpen}
      <div class="installer" role="region" aria-label="Install add-on">
        <div class="installer-head">
          <strong>Install a custom .lua add-on</strong>
          <button class="icon-close" aria-label="Close installer" onclick={() => toggleInstaller(false)}><X size={15} /></button>
        </div>
        <form class="installer-row" onsubmit={submitInstallUrl}>
          <div class="url-field">
            <Link size={14} />
            <input type="url" aria-label="Add-on URL" placeholder="https://example.org/my-addon.lua" bind:this={urlInput} bind:value={installUrl} spellcheck="false" />
          </div>
          <button class="btn pri" type="submit" disabled={installing !== null || !installUrl.trim()}>Install URL</button>
          <span class="or">or <button class="btn" type="button" disabled={installing !== null} onclick={pickInstallFile}><Upload size={14} />Choose .lua file…</button></span>
        </form>
        <p class="installer-note">Only plain Lua source files (.lua, up to 2 MB) are accepted. New add-ons stay off until you allow them.</p>
      </div>
    {/if}

    {#if error}<p class="banner" role="alert">{error}</p>{/if}

    <div class="tabs" role="tablist" aria-label="Add-ons sections">
      <button class="tab" class:on={tab === "explore"} role="tab" aria-selected={tab === "explore"} onclick={() => (tab = "explore")}>
        Explore
      </button>
      <button class="tab" class:on={tab === "installed"} role="tab" aria-selected={tab === "installed"} onclick={() => (tab = "installed")}>
        Installed <span class="count">{listing?.extensions.length ?? 0}</span>
      </button>
    </div>

    {#if !listing}
      {#if !error}<p class="empty-msg">Loading…</p>{/if}
    {:else if tab === "explore"}
      <div class="chips" role="group" aria-label="Filter by category">
        {#each categories as cat (cat)}
          <button class="chip" class:on={category === cat} aria-pressed={category === cat} onclick={() => (category = cat)}>{cat}</button>
        {/each}
      </div>

      {#if !filteredCatalog.length}
        <p class="empty-msg">No add-ons{category === "All" ? "" : ` in ${category}`} match “{query.trim()}”.</p>
      {:else}
        <div class="cards">
          {#each filteredCatalog as item (item.id)}
            {@const x = installedByFile.get(item.file)}
            <article class="card">
              <div class="card-top">
                <div class="card-icon"><ExtensionIcon name={item.icon} size={22} /></div>
                <div class="card-meta">
                  <div class="card-title">
                    <h3>{item.title}</h3>
                    <span class="cat">{item.category}</span>
                  </div>
                  <small>Version {item.version} · {item.author}</small>
                </div>
              </div>
              <!-- In place of the rest, so the other cards in its row stay as they are. -->
              {#if controls.ask?.name === item.file}
                {#key controls.ask}<AddonAsk ask={controls.ask} {controls} />{/key}
              {:else}
                <p class="card-desc">{item.description}</p>
                {#if x?.error}<p class="card-error">{x.error}</p>{/if}
                <div class="card-foot">
                  {#if x}
                    <span class="state" class:warn={x.changed}>{x.changed ? "Changed since you allowed it" : "Installed"}</span>
                    {#if item.updateAvailable && item.available}
                      <button class="btn pri" disabled={installing !== null} onclick={() => installItem(item)}>Update</button>
                    {/if}
                    <AddonPower {x} {controls} />
                  {:else if item.available}
                    <button class="btn pri" disabled={installing !== null} onclick={() => installItem(item)}>
                      <Download size={14} />{installing === item.id ? "Installing…" : "Install"}
                    </button>
                  {:else}
                    <span class="state">Not in this version of ReVLC</span>
                  {/if}
                </div>
              {/if}
            </article>
          {/each}
        </div>
      {/if}
    {:else}
      {#if !listing.extensions.length}
        <div class="blank-card">
          <Puzzle size={36} strokeWidth={1.4} />
          <h2>No add-ons installed yet</h2>
          <p>Install one from Explore, or put .lua files in <span class="path">{listing.folder}</span>.</p>
          <div class="blank-btns">
            <button class="btn pri" onclick={() => (tab = "explore")}>Explore add-ons</button>
            <button class="btn" onclick={() => toggleInstaller(true)}><Plus size={14} />Install .lua…</button>
          </div>
        </div>
      {:else if !filteredInstalled.length}
        <p class="empty-msg">No installed add-ons match “{query.trim()}”.</p>
      {:else}
        <div class="group">
          {#each filteredInstalled as x (x.name)}<AddonRow {x} {controls} icon={iconOf(x.name)} />{/each}
        </div>
      {/if}

      {#if listing.failed.length}
        <h3 class="sec">Couldn't be read</h3>
        <div class="group">
          {#each listing.failed as f (f.file)}
            <div class="failed"><strong>{f.file}</strong><p>{f.error}</p></div>
          {/each}
        </div>
      {/if}

      <button class="logs-toggle" aria-expanded={logsOpen} onclick={() => (logsOpen = !logsOpen)}>
        {#if logsOpen}<ChevronDown size={14} />{:else}<ChevronRight size={14} />{/if}
        Messages <span class="count">{log.length}</span>
      </button>
      {#if logsOpen}
        {#if log.length}
          <div class="group log">
            {#each log.slice(-100) as line, i (i)}
              <div class="line {line.level}"><span class="who">{line.extension}</span>{line.text}</div>
            {/each}
          </div>
        {:else}
          <p class="empty-msg">No messages from add-ons yet.</p>
        {/if}
      {/if}
    {/if}
  </div>
</Page>

<style>
  .search {
    position: relative;
    /* Gives way before the title does in a small window. */
    flex: 1000 1 110px;
    max-width: 260px;
    display: flex;
    align-items: center;
    color: var(--muted);
  }
  .search :global(svg) {
    position: absolute;
    left: 10px;
    pointer-events: none;
  }
  .search input {
    box-sizing: border-box;
    width: 100%;
    height: 34px;
    padding: 0 10px 0 32px;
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
  .search input:focus {
    border-color: var(--acc);
  }
  .btn {
    flex: none;
    white-space: nowrap;
  }
  .btn:not(.head) {
    height: 28px;
    padding: 0 11px;
    gap: 6px;
    font-size: 12px;
  }
  .btn.icon {
    justify-content: center;
    width: 34px;
    padding: 0;
  }
  .installer {
    margin: 0 0 16px;
    padding: 12px 14px;
    border-radius: 12px;
    background: var(--sidebar);
    border: 1px solid var(--border);
  }
  .installer-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    margin-bottom: 10px;
    font-size: 13px;
  }
  .icon-close {
    display: grid;
    place-items: center;
    width: 24px;
    height: 24px;
    border-radius: 6px;
    color: var(--muted);
  }
  .icon-close:hover {
    background: var(--hover);
    color: var(--text);
  }
  .installer-row {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 8px;
  }
  .url-field {
    flex: 1;
    min-width: 220px;
    display: flex;
    align-items: center;
    gap: 8px;
    height: 30px;
    padding: 0 10px;
    border-radius: 8px;
    border: 1px solid var(--border);
    background: rgb(255 255 255 / 0.05);
    color: var(--muted);
  }
  .url-field:focus-within {
    border-color: var(--acc);
  }
  .url-field input {
    flex: 1;
    border: none;
    background: transparent;
    color: var(--text);
    font: inherit;
    font-size: 12.5px;
    outline: none;
  }
  .or {
    display: inline-flex;
    align-items: center;
    gap: 8px;
    font-size: 12px;
    color: var(--faint);
  }
  .installer-note {
    margin: 8px 0 0;
    font-size: 12px;
    color: var(--muted);
  }
  .tabs {
    display: flex;
    gap: 4px;
    margin: 0 0 14px;
    border-bottom: 1px solid var(--border);
    padding-bottom: 8px;
  }
  .tab {
    display: inline-flex;
    align-items: center;
    gap: 7px;
    height: 32px;
    padding: 0 14px;
    border-radius: 8px;
    font-size: 13.5px;
    font-weight: 500;
    color: var(--muted);
  }
  .tab:hover {
    background: var(--hover);
    color: var(--text);
  }
  .tab.on {
    background: var(--acc-soft);
    color: var(--text);
    font-weight: 600;
  }
  .count {
    padding: 1px 7px;
    border-radius: 999px;
    font-size: 11px;
    font-weight: 600;
    background: rgb(255 255 255 / 0.09);
    color: var(--muted);
  }
  .banner {
    margin: 0 0 14px;
    padding: 9px 12px;
    border-radius: 9px;
    font-size: 12.5px;
    background: rgb(255 123 114 / 0.1);
    border: 1px solid rgb(255 123 114 / 0.25);
    color: #ff8f96;
    overflow-wrap: anywhere;
  }
  .cards {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(300px, 1fr));
    gap: 14px;
  }
  .card {
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: 14px 16px;
    border-radius: 12px;
    background: var(--sidebar);
    border: 1px solid var(--border);
  }
  .card-top {
    display: flex;
    align-items: center;
    gap: 12px;
  }
  .card-icon {
    flex: none;
    display: grid;
    place-items: center;
    width: 40px;
    height: 40px;
    border-radius: 10px;
    background: var(--acc-soft);
    color: var(--acc);
  }
  .card-meta {
    flex: 1;
    min-width: 0;
  }
  .card-title {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .card-title h3 {
    margin: 0;
    font-size: 14.5px;
    font-weight: 600;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .cat {
    flex: none;
    padding: 1px 7px;
    border-radius: 999px;
    font-size: 11px;
    background: rgb(255 255 255 / 0.07);
    color: var(--muted);
  }
  .card-meta small {
    display: block;
    margin-top: 2px;
    font-size: 11.5px;
    color: var(--faint);
  }
  .card-desc {
    flex: 1;
    margin: 0;
    font-size: 12.5px;
    line-height: 1.5;
    color: var(--muted);
  }
  .card-foot {
    display: flex;
    align-items: center;
    justify-content: flex-end;
    gap: 10px;
    min-height: 28px;
    padding-top: 4px;
  }
  .card-error {
    margin: 0;
    font-size: 12.5px;
    line-height: 1.45;
    color: #ff7b72;
    overflow-wrap: anywhere;
  }
  .state {
    margin-right: auto;
    font-size: 12px;
    color: var(--faint);
  }
  .state.warn {
    color: #ffb36b;
  }
  .group {
    border-radius: 12px;
    background: var(--sidebar);
    border: 1px solid var(--border);
  }
  .failed {
    padding: 12px 14px;
    font-size: 13.5px;
  }
  .failed + .failed {
    border-top: 1px solid var(--border);
  }
  .failed strong {
    font-weight: 600;
  }
  .failed p {
    margin: 3px 0 0;
    font-size: 12.5px;
    color: #ff7b72;
    overflow-wrap: anywhere;
    -webkit-user-select: text;
    user-select: text;
  }
  .sec {
    margin: 20px 4px 8px;
    font-size: 13px;
    font-weight: 600;
    color: var(--muted);
  }
  .logs-toggle {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    margin: 14px 0 6px -4px;
    padding: 6px 8px;
    border-radius: 8px;
    font-size: 12.5px;
    font-weight: 600;
    color: var(--muted);
  }
  .logs-toggle:hover {
    background: var(--hover);
    color: var(--text);
  }
  .log {
    max-height: 220px;
    overflow-y: auto;
    padding: 8px 0;
    font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
    font-size: 11.5px;
    user-select: text;
  }
  .line {
    padding: 2px 14px;
    color: var(--muted);
    word-break: break-word;
  }
  .line.warning {
    color: #ffb36b;
  }
  .line.error {
    color: #ff7b72;
  }
  .who {
    margin-right: 8px;
    color: var(--faint);
  }
  .empty-msg {
    margin: 14px 4px;
    font-size: 13px;
    color: var(--muted);
  }
  .blank-card {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 8px;
    padding: 36px 20px;
    border-radius: 14px;
    border: 1.5px dashed rgb(255 255 255 / 0.14);
    text-align: center;
    color: var(--faint);
  }
  .blank-card h2 {
    margin: 4px 0 0;
    font-size: 17px;
    color: var(--text);
  }
  .blank-card p {
    margin: 0;
    max-width: 420px;
    font-size: 13px;
    color: var(--muted);
  }
  .blank-btns {
    display: flex;
    gap: 8px;
    margin-top: 10px;
  }
  .path {
    user-select: text;
    word-break: break-all;
  }
</style>
