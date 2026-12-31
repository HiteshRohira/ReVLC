<script lang="ts">
  import { tick } from "svelte";
  import { open as openDialog } from "@tauri-apps/plugin-dialog";
  import { ChevronDown, ChevronRight, FolderOpen, Link, Search, Upload, X } from "@lucide/svelte";
  import AddonAsk from "./AddonAsk.svelte";
  import { AddonControls } from "./addonControls.svelte";
  import AddonRow from "./AddonRow.svelte";
  import ExtensionIcon from "./ExtensionIcon.svelte";
  import { extensions, type ExtensionInfo } from "./extensions.svelte";
  import Page from "./Page.svelte";

  let query = $state("");
  // The address or file being installed.
  let installing = $state(false);
  let installOpen = $state(false);
  let installUrl = $state("");
  // It didn't work: why is said there, not at the top of the page.
  let installFailed = $state(false);
  let urlInput = $state<HTMLInputElement>();
  let logsOpen = $state(false);
  const controls = new AddonControls();

  const q = $derived(query.trim().toLowerCase());
  const matches = (...texts: (string | null | undefined)[]) => !q || texts.some((s) => s?.toLowerCase().includes(q));

  const yours = $derived((controls.listing?.extensions ?? []).filter((x) => matches(x.title, x.name, x.description, x.shortdesc, x.author, x.official?.description)));
  const more = $derived(controls.catalog.filter((c) => !c.installed && matches(c.title, c.description, c.category, c.author, c.file)));

  /** Installs one that isn't on the list. */
  async function install(what: string, work: () => Promise<ExtensionInfo>) {
    installing = true;
    installFailed = false;
    const installed = await controls.install(what, work);
    installFailed = !installed;
    if (installed) {
      installUrl = "";
      installOpen = false;
      query = "";
    }
    installing = false;
  }

  function submitInstallUrl(e: SubmitEvent) {
    e.preventDefault();
    const url = installUrl.trim();
    if (url) void install(url, () => extensions.installUrl(url));
  }

  async function pickInstallFile() {
    const picked = await openDialog({
      multiple: false,
      title: "Install Lua add-on",
      filters: [{ name: "Lua add-on", extensions: ["lua"] }],
    });
    if (typeof picked === "string") await install(picked, () => extensions.installFile(picked));
  }

  async function openInstaller() {
    installOpen = true;
    await tick();
    urlInput?.focus();
  }
</script>

<Page title="Add-ons">
  {#snippet actions()}
    <div class="search">
      <Search size={15} />
      <input type="search" aria-label="Search add-ons" placeholder="Search" bind:value={query} spellcheck="false" />
    </div>
  {/snippet}

  <div class="scroll">
    <p class="early"><span>Experimental</span>Add-ons are new, so they may change or need an update after ReVLC does.</p>
    {#if controls.error && !(installOpen && installFailed)}<p class="banner" role="alert">{controls.error}</p>{/if}

    {#if !controls.listing}
      {#if !controls.error}<p class="empty-msg">Loading…</p>{/if}
    {:else}
      {#if yours.length}
        <h2 class="sec">Yours</h2>
        <div class="group">
          {#each yours as x (x.name)}<AddonRow {x} {controls} />{/each}
        </div>
      {/if}

      {#if more.length}
        <h2 class="sec">{controls.listing.extensions.length ? "More add-ons" : "Add-ons to get"}</h2>
        <div class="group">
          {#each more as item (item.id)}
            <div class="item">
              <div class="icon"><ExtensionIcon name={item.icon} size={20} /></div>
              <div class="info"><strong>{item.title}</strong><p>{item.description}</p></div>
              {#if item.available}
                <button class="btn small pri" aria-label="Get {item.title}" disabled={controls.isBusy(item.file)} onclick={() => controls.askToGet(item)}>
                  {controls.isBusy(item.file) ? "Getting…" : "Get"}
                </button>
              {:else}
                <span class="state">Update ReVLC to get it</span>
              {/if}
            </div>
          {/each}
        </div>
      {/if}

      {#if q && !yours.length && !more.length}<p class="empty-msg">No add-ons match “{query.trim()}”.</p>{/if}

      {#if !installOpen}
        <p class="own">Have a .lua file or a link to one? <button onclick={openInstaller}>Install it…</button></p>
      {:else}
        <div class="installer" role="region" aria-label="Install add-on">
          <div class="installer-head">
            <strong>Install a .lua add-on</strong>
            <button class="icon-close" aria-label="Close installer" onclick={() => (installOpen = installFailed = false)}><X size={15} /></button>
          </div>
          <form class="installer-row" novalidate onsubmit={submitInstallUrl}>
            <div class="url-field">
              <Link size={14} />
              <input type="url" aria-label="Add-on URL" placeholder="https://example.org/my-addon.lua" bind:this={urlInput} bind:value={installUrl} spellcheck="false" />
            </div>
            <button class="btn small pri" type="submit" disabled={installing || !installUrl.trim()}>{installing ? "Installing…" : "Install"}</button>
            <button class="btn small" type="button" disabled={installing} onclick={pickInstallFile}><Upload size={14} />Choose file…</button>
            <button class="btn small" type="button" onclick={() => extensions.openFolder().catch(controls.fail)}><FolderOpen size={14} />Open add-ons folder</button>
          </form>
          {#if installFailed && controls.error}<p class="banner inside" role="alert">{controls.error}</p>{/if}
          <p class="installer-note">ReVLC will ask for your permission before turning it on.</p>
        </div>
      {/if}

      {#if controls.listing.failed.length}
        <h2 class="sec">Couldn't be read</h2>
        <div class="group">
          {#each controls.listing.failed as f (f.file)}
            <div class="failed"><strong>{f.file}</strong><p>{f.error}</p></div>
          {/each}
        </div>
      {/if}

      {#if controls.log.length}
        <button class="logs-toggle" aria-expanded={logsOpen} onclick={() => (logsOpen = !logsOpen)}>
          {#if logsOpen}<ChevronDown size={14} />{:else}<ChevronRight size={14} />{/if}
          Messages <span class="count">{controls.log.length}</span>
        </button>
        {#if logsOpen}
          <!-- svelte-ignore a11y_no_noninteractive_tabindex (it scrolls) -->
          <div class="group log" tabindex="0" role="region" aria-label="Messages">
            {#each controls.log.slice(-100) as line, i (i)}
              <div class="line {line.level}"><span class="who">{line.extension}</span>{line.text}</div>
            {/each}
          </div>
        {/if}
      {/if}
    {/if}
  </div>
</Page>

{#if controls.ask}{#key controls.ask}<AddonAsk ask={controls.ask} {controls} />{/key}{/if}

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
  .early {
    display: flex;
    align-items: baseline;
    gap: 9px;
    margin: 0 4px 16px;
    font-size: 12.5px;
    line-height: 1.45;
    color: var(--muted);
  }
  .early span {
    flex: none;
    padding: 1px 8px;
    border-radius: 99px;
    background: var(--acc-soft);
    color: var(--acc);
    font-size: 11.5px;
    font-weight: 600;
  }
  .scroll .sec.sec {
    margin: 22px 4px 8px;
    font-size: 12px;
    font-weight: 600;
    color: var(--muted);
  }
  .scroll .sec.sec:first-child {
    margin-top: 4px;
  }
  .item {
    display: flex;
    align-items: center;
    gap: 14px;
    padding: 12px 14px;
  }
  .item + .item {
    border-top: 1px solid var(--border);
  }
  .icon {
    flex: none;
    display: grid;
    place-items: center;
    width: 40px;
    height: 40px;
    border-radius: 10px;
    background: var(--acc-soft);
    color: var(--acc);
  }
  .info {
    flex: 1;
    min-width: 0;
    font-size: 13.5px;
    overflow-wrap: anywhere;
  }
  .info strong {
    font-weight: 600;
  }
  .info p {
    margin: 3px 0 0;
    font-size: 12.5px;
    line-height: 1.45;
    color: var(--muted);
  }
  .btn.small {
    flex: none;
    height: 28px;
    padding: 0 13px;
    gap: 6px;
    font-size: 12px;
    white-space: nowrap;
  }
  .state {
    flex: none;
    font-size: 12px;
    color: var(--faint);
  }
  .own {
    margin: 14px 4px 0;
    font-size: 12.5px;
    color: var(--muted);
  }
  .own button {
    display: inline;
    border-radius: 4px;
    font-weight: 600;
    color: var(--text);
  }
  .own button:hover {
    text-decoration: underline;
  }
  .installer {
    margin: 14px 0 0;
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
  .installer-note {
    margin: 8px 0 0;
    font-size: 12px;
    color: var(--muted);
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
  .banner.inside {
    margin: 10px 0 0;
  }
  .group {
    border-radius: 12px;
    background: var(--sidebar);
    border: 1px solid var(--border);
  }
  .failed {
    padding: 12px 14px;
    font-size: 13.5px;
    overflow-wrap: anywhere;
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
    -webkit-user-select: text;
    user-select: text;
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
</style>
