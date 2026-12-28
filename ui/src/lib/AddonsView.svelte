<script lang="ts">
  import { onMount } from "svelte";
  import { open as openDialog } from "@tauri-apps/plugin-dialog";
  import {
    Check,
    ChevronDown,
    ChevronRight,
    Download,
    ExternalLink,
    FolderOpen,
    Link,
    Play,
    Plus,
    Puzzle,
    RotateCw,
    Search,
    Trash2,
    TriangleAlert,
    Upload,
    X,
  } from "@lucide/svelte";
  import ExtensionIcon from "./ExtensionIcon.svelte";
  import Page from "./Page.svelte";
  import { extensions, type CatalogItem, type ExtensionInfo, type Listing, type LogLine } from "./extensions.svelte";
  import { pageKey, shown, type ShownPage } from "./shown.svelte";
  import { ui } from "./ui.svelte";

  type Tab = "explore" | "installed";

  let tab = $state<Tab>("explore");
  let query = $state("");
  let category = $state("All");
  let catalog = $state<CatalogItem[]>([]);
  let listing = $state<Listing | null>(null);
  let log = $state<LogLine[]>([]);
  let error = $state<string | null>(null);
  let notice = $state<string | null>(null);
  let busy = $state(false);
  let installOpen = $state(false);
  let installUrl = $state("");
  let logsOpen = $state(false);
  // Extension waiting for explicit user trust confirmation, pinned to the file hash shown.
  let confirming = $state<{ name: string; title: string; hash: string; trigger: boolean } | null>(null);
  // Extension waiting for a second click to uninstall.
  let uninstalling = $state<string | null>(null);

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

  const installedCount = $derived(listing?.extensions.length ?? 0);
  const catalogByFile = $derived(new Map(catalog.map((c) => [c.file, c])));

  function pageFor(file: string): ShownPage | undefined {
    return shown.pages.find((p) => p.extension === file);
  }

  function openPage(p: ShownPage) {
    ui.homeView = pageKey(p);
  }

  const byline = (x: ExtensionInfo) => [x.version && `Version ${x.version}`, x.author].filter(Boolean).join(" · ");

  async function load() {
    try {
      const [cat, list, msgs] = await Promise.all([extensions.catalog(), extensions.list(), extensions.log()]);
      catalog = cat;
      listing = list;
      log = msgs;
    } catch (e) {
      error = String(e);
    }
  }

  async function act(work: () => Promise<unknown>) {
    busy = true;
    error = null;
    notice = null;
    try {
      await work();
    } catch (e) {
      error = String(e);
    } finally {
      busy = false;
      await load();
    }
  }

  function startConfirm(name: string, title: string, hash: string, trigger = false) {
    confirming = { name, title, hash, trigger };
    uninstalling = null;
  }

  async function confirmAllow(turnOn: boolean) {
    if (!confirming) return;
    const { name, hash, trigger } = confirming;
    confirming = null;
    await act(async () => {
      await extensions.allow(name, true, hash);
      if (turnOn && !trigger) {
        await extensions.setActive(name, true);
      }
    });
  }

  function toggleAllowed(x: ExtensionInfo) {
    if (x.allowed) {
      confirming = null;
      void act(() => extensions.allow(x.name, false));
    } else {
      startConfirm(x.name, x.title, x.hash, x.trigger);
    }
  }

  async function installCatalog(item: CatalogItem) {
    busy = true;
    error = null;
    notice = null;
    try {
      const installed = item.url ? await extensions.installUrl(item.url) : await extensions.installBundled(item.id);
      await load();
      if (!installed.allowed) {
        startConfirm(installed.name, installed.title, installed.hash, installed.trigger);
      }
      notice = `Installed ${installed.title}. Allow it below to turn it on.`;
    } catch (e) {
      error = String(e);
    } finally {
      busy = false;
    }
  }

  async function submitInstallUrl(e: SubmitEvent) {
    e.preventDefault();
    const url = installUrl.trim();
    if (!url) return;
    busy = true;
    error = null;
    notice = null;
    try {
      const installed = await extensions.installUrl(url);
      installUrl = "";
      installOpen = false;
      tab = "installed";
      await load();
      if (!installed.allowed) {
        startConfirm(installed.name, installed.title, installed.hash, installed.trigger);
      }
      notice = `Installed ${installed.title}. Allow it below to turn it on.`;
    } catch (err) {
      error = String(err);
    } finally {
      busy = false;
    }
  }

  async function pickInstallFile() {
    const picked = await openDialog({
      multiple: false,
      title: "Install Lua add-on",
      filters: [{ name: "Lua add-on", extensions: ["lua"] }],
    });
    if (typeof picked !== "string") return;
    busy = true;
    error = null;
    notice = null;
    try {
      const installed = await extensions.installFile(picked);
      installOpen = false;
      tab = "installed";
      await load();
      if (!installed.allowed) {
        startConfirm(installed.name, installed.title, installed.hash, installed.trigger);
      }
      notice = `Installed ${installed.title}. Allow it below to turn it on.`;
    } catch (err) {
      error = String(err);
    } finally {
      busy = false;
    }
  }

  async function uninstall(x: ExtensionInfo) {
    if (uninstalling !== x.name) {
      uninstalling = x.name;
      confirming = null;
      return;
    }
    uninstalling = null;
    await act(() => extensions.uninstall(x.name));
  }

  onMount(() => {
    void load();
    const off = extensions.onChanged(() => void load());
    return () => {
      void off.then((f) => f());
    };
  });
</script>

{#snippet trustBanner(name: string, title: string, trigger: boolean)}
  <div class="confirm" role="alertdialog" aria-label="Allow {title}?">
    <TriangleAlert size={16} />
    <div class="confirm-body">
      <p>
        An add-on runs with your permissions: it can read and change your files, start programs and use the network. Only allow add-ons from people
        you trust. If the file changes, ReVLC asks again.
      </p>
      <div class="confirm-btns">
        <button class="btn small" onclick={() => (confirming = null)}>Cancel</button>
        <button class="btn small" disabled={busy} onclick={() => confirmAllow(false)}>Allow {title}</button>
        {#if !trigger}
          <button class="btn pri small" disabled={busy} onclick={() => confirmAllow(true)}>Allow & Turn on</button>
        {/if}
      </div>
    </div>
  </div>
{/snippet}

<Page title="Add-ons">
  {#snippet actions()}
    <div class="search-box">
      <Search size={14} />
      <input type="search" aria-label="Search add-ons" placeholder="Search add-ons…" bind:value={query} spellcheck="false" />
    </div>
    <button class="btn" class:pri={installOpen} aria-expanded={installOpen} onclick={() => (installOpen = !installOpen)}>
      <Plus size={15} />Install…
    </button>
    <button class="btn" onclick={() => extensions.openFolder().catch((e) => (error = String(e)))}>
      <FolderOpen size={15} />Open folder
    </button>
    <button class="btn" disabled={busy} onclick={load}><RotateCw size={15} />Reload</button>
  {/snippet}

  <div class="scroll">
    {#if installOpen}
      <div class="installer" role="region" aria-label="Install add-on">
        <div class="installer-head">
          <strong>Install a custom .lua add-on</strong>
          <button class="icon-close" aria-label="Close installer" onclick={() => (installOpen = false)}><X size={15} /></button>
        </div>
        <form class="installer-row" onsubmit={submitInstallUrl}>
          <div class="url-field">
            <Link size={14} />
            <input
              type="url"
              aria-label="Add-on URL"
              placeholder="https://example.org/my-addon.lua"
              bind:value={installUrl}
              spellcheck="false"
            />
          </div>
          <button class="btn pri small" type="submit" disabled={busy || !installUrl.trim()}>Install URL</button>
          <span class="or">or</span>
          <button class="btn small" type="button" disabled={busy} onclick={pickInstallFile}>
            <Upload size={14} />Choose .lua file…
          </button>
        </form>
        <p class="installer-note">Only plain Lua source files (.lua, up to 2 MB) are accepted. New add-ons stay off until you allow them.</p>
      </div>
    {/if}

    <div class="tabs" role="tablist" aria-label="Add-ons sections">
      <button class="tab" class:on={tab === "explore"} role="tab" aria-selected={tab === "explore"} onclick={() => (tab = "explore")}>
        Explore
      </button>
      <button class="tab" class:on={tab === "installed"} role="tab" aria-selected={tab === "installed"} onclick={() => (tab = "installed")}>
        Installed <span class="count">{installedCount}</span>
      </button>
    </div>

    {#if error}<p class="banner error" role="alert">{error}</p>{/if}
    {#if notice}<p class="banner ok" role="status">{notice}</p>{/if}

    {#if tab === "explore"}
      <div class="chips" role="group" aria-label="Filter by category">
        {#each categories as cat (cat)}
          <button class="chip" class:on={category === cat} aria-pressed={category === cat} onclick={() => (category = cat)}>{cat}</button>
        {/each}
      </div>

      {#if !filteredCatalog.length}
        <p class="empty-msg">No add-ons match “{query.trim()}”.</p>
      {:else}
        <div class="cards">
          {#each filteredCatalog as item (item.id)}
            {@const shownPage = pageFor(item.file)}
            <article class="card">
              <div class="card-top">
                <div class="card-icon"><ExtensionIcon name={item.icon} size={22} /></div>
                <div class="card-meta">
                  <div class="card-title">
                    <h3>{item.title}</h3>
                    <span class="cat">{item.category}</span>
                  </div>
                  <small>v{item.version} · {item.author}</small>
                </div>
              </div>
              <p class="card-desc">{item.description}</p>
              <div class="card-foot">
                <div class="badges">
                  {#if item.installed}
                    <span class="badge installed"><Check size={12} />Installed</span>
                  {/if}
                  {#if item.active}
                    <span class="badge on">On</span>
                  {/if}
                </div>
                <div class="card-actions">
                  {#if !item.installed}
                    {#if item.available}
                      <button class="btn pri small" disabled={busy} onclick={() => installCatalog(item)}>
                        <Download size={14} />Install
                      </button>
                    {:else}
                      <button class="btn small" disabled title="Not bundled in this build yet">Unavailable</button>
                    {/if}
                  {:else}
                    {#if item.updateAvailable && item.available}
                      <button class="btn pri small" disabled={busy} onclick={() => installCatalog(item)}>Update</button>
                    {/if}
                    {#if shownPage}
                      <button class="btn small" onclick={() => openPage(shownPage)}><ExternalLink size={13} />Open</button>
                    {/if}
                    {#if !item.allowed}
                      <button
                        class="btn small"
                        disabled={busy || !item.hash}
                        onclick={() => item.hash && startConfirm(item.file, item.title, item.hash, false)}
                      >
                        Allow
                      </button>
                    {:else}
                      <button class="btn small" disabled={busy} onclick={() => act(() => extensions.setActive(item.file, !item.active))}>
                        {item.active ? "Turn off" : "Turn on"}
                      </button>
                    {/if}
                  {/if}
                </div>
              </div>
              {#if confirming?.name === item.file}
                {@render trustBanner(item.file, item.title, confirming.trigger)}
              {/if}
            </article>
          {/each}
        </div>
      {/if}
    {:else}
      {#if !listing}
        <p class="empty-msg">Loading…</p>
      {:else if !listing.extensions.length}
        <div class="blank-card">
          <Puzzle size={36} strokeWidth={1.4} />
          <h2>No add-ons installed yet</h2>
          <p>Install an add-on from Explore, or place .lua files in <span class="path">{listing.folder}</span>.</p>
          <div class="blank-btns">
            <button class="btn pri small" onclick={() => (tab = "explore")}>Browse Explore</button>
            <button class="btn small" onclick={() => (installOpen = true)}><Plus size={14} />Install .lua…</button>
          </div>
        </div>
      {:else if !filteredInstalled.length}
        <p class="empty-msg">No installed add-ons match “{query.trim()}”.</p>
      {:else}
        <div class="group">
          {#each filteredInstalled as x (x.name)}
            {@const cat = catalogByFile.get(x.name)}
            {@const shownPage = pageFor(x.name)}
            <div class="ext">
              <div class="ext-icon"><ExtensionIcon name={cat?.icon ?? "puzzle"} size={18} /></div>
              <div class="info">
                <div class="name">
                  {x.title}
                  {#if x.active}<span class="badge on">On</span>{/if}
                  {#if x.changed}<span class="badge warn">Changed since you allowed it</span>{/if}
                </div>
                {#if byline(x)}<small>{byline(x)}</small>{/if}
                {#if x.description || x.shortdesc}<p class="desc">{x.description || x.shortdesc}</p>{/if}
                <small class="file">{x.name}{x.trigger ? " · runs each time you choose it" : ""}</small>
                {#if x.error}<p class="err-line">{x.error}</p>{/if}
                {#if confirming?.name === x.name}
                  {@render trustBanner(x.name, x.title, x.trigger)}
                {/if}
              </div>
              <div class="ctl">
                {#if shownPage}
                  <button class="btn small" onclick={() => openPage(shownPage)}><ExternalLink size={13} />Open page</button>
                {/if}
                {#if x.trigger && x.allowed}
                  <button class="btn small" disabled={busy} onclick={() => act(() => extensions.trigger(x.name))}>
                    <Play size={13} />Run
                  </button>
                {:else if (x.allowed || x.active) && !x.trigger}
                  <button class="btn small" disabled={busy} onclick={() => act(() => extensions.setActive(x.name, !x.active))}>
                    {x.active ? "Turn off" : "Turn on"}
                  </button>
                {/if}
                <button
                  class="switch"
                  class:on={x.allowed}
                  role="switch"
                  aria-checked={x.allowed}
                  aria-label="Allow {x.title}"
                  disabled={busy}
                  onclick={() => toggleAllowed(x)}
                ></button>
                <button
                  class="btn small"
                  class:danger={uninstalling === x.name}
                  disabled={busy}
                  aria-label={uninstalling === x.name ? `Confirm uninstall ${x.title}` : `Uninstall ${x.title}`}
                  onclick={() => uninstall(x)}
                  onblur={() => (uninstalling = null)}
                >
                  <Trash2 size={13} />{uninstalling === x.name ? "Confirm?" : "Uninstall"}
                </button>
              </div>
            </div>
          {/each}
        </div>
      {/if}

      {#if listing?.failed.length}
        <h2 class="sec">Couldn't be read</h2>
        <div class="group">
          {#each listing.failed as f (f.file)}
            <div class="ext">
              <div class="info">
                <div class="name">{f.file}</div>
                <p class="err-line">{f.error}</p>
              </div>
            </div>
          {/each}
        </div>
      {/if}

      <div class="logs-section">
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
      </div>
    {/if}
  </div>
</Page>

<style>
  .search-box {
    display: flex;
    align-items: center;
    gap: 6px;
    height: 30px;
    padding: 0 10px;
    border-radius: 8px;
    border: 1px solid var(--border);
    background: rgb(255 255 255 / 0.05);
    color: var(--muted);
  }
  .search-box:focus-within {
    border-color: var(--acc);
  }
  .search-box input {
    width: 170px;
    border: none;
    background: transparent;
    color: var(--text);
    font: inherit;
    font-size: 12.5px;
    outline: none;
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
  }
  .banner.error {
    background: rgb(255 123 114 / 0.1);
    border: 1px solid rgb(255 123 114 / 0.25);
    color: #ff8f96;
  }
  .banner.ok {
    background: var(--acc-soft);
    color: var(--text);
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
    justify-content: space-between;
    gap: 8px;
    padding-top: 4px;
  }
  .badges,
  .card-actions {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 6px;
  }
  .group {
    border-radius: 12px;
    background: var(--sidebar);
    border: 1px solid var(--border);
  }
  .ext {
    display: flex;
    align-items: flex-start;
    gap: 14px;
    padding: 12px 14px;
  }
  .ext + .ext {
    border-top: 1px solid var(--border);
  }
  .ext-icon {
    flex: none;
    display: grid;
    place-items: center;
    width: 34px;
    height: 34px;
    border-radius: 9px;
    background: rgb(255 255 255 / 0.06);
    color: var(--muted);
  }
  .info {
    flex: 1;
    min-width: 0;
  }
  .name {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
    font-size: 13.5px;
    font-weight: 600;
  }
  small {
    display: block;
    margin-top: 2px;
    font-size: 11.5px;
    color: var(--faint);
  }
  .desc {
    margin: 5px 0 0;
    font-size: 12.5px;
    color: var(--muted);
    line-height: 1.45;
  }
  .err-line {
    margin: 6px 0 0;
    font-size: 12.5px;
    color: #ff7b72;
  }
  .badge {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    padding: 1px 7px;
    border-radius: 999px;
    font-size: 11px;
    font-weight: 600;
  }
  .badge.on {
    background: var(--acc-soft);
    color: var(--text);
  }
  .badge.installed {
    background: rgb(63 185 80 / 0.14);
    color: #7ee787;
  }
  .badge.warn {
    color: #ffb36b;
    background: rgb(255 179 107 / 0.12);
  }
  .ctl {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 8px;
    flex-shrink: 0;
  }
  .switch {
    position: relative;
    width: 38px;
    height: 22px;
    border-radius: 11px;
    background: rgb(255 255 255 / 0.18);
    transition: background 0.15s;
  }
  .switch::after {
    content: "";
    position: absolute;
    left: 2px;
    top: 2px;
    width: 18px;
    height: 18px;
    border-radius: 50%;
    background: #fff;
    box-shadow: 0 1px 2px rgb(0 0 0 / 0.4);
    transition: transform 0.15s;
  }
  .switch.on {
    background: var(--acc);
  }
  .switch.on::after {
    transform: translateX(16px);
    background: var(--on-acc);
  }
  .confirm {
    display: flex;
    gap: 10px;
    margin-top: 10px;
    padding: 10px 12px;
    border-radius: 10px;
    background: rgb(255 179 107 / 0.08);
    border: 1px solid rgb(255 179 107 / 0.25);
    color: #ffcf9e;
  }
  .confirm-body {
    flex: 1;
    min-width: 0;
  }
  .confirm p {
    margin: 0 0 10px;
    font-size: 12.5px;
    line-height: 1.45;
    color: var(--text);
  }
  .confirm-btns {
    display: flex;
    justify-content: flex-end;
    flex-wrap: wrap;
    gap: 6px;
  }
  .sec {
    margin: 20px 4px 8px;
    font-size: 13px;
    font-weight: 600;
    color: var(--muted);
  }
  .logs-section {
    margin-top: 18px;
  }
  .logs-toggle {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    padding: 6px 8px;
    margin-bottom: 8px;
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
