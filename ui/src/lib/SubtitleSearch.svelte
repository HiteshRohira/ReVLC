<script module lang="ts">
  import type { FoundSubtitles, Start } from "./opensubtitles";

  // Kept while the window is closed, so opening it again on the same video
  // (the first pick was out of sync, say) shows the same results.
  const at = $state({
    start: null as Start | null,
    title: "",
    season: "",
    episode: "",
    /** The languages last searched in; null until the first search. */
    languages: null as string[] | null,
    found: null as { items: FoundSubtitles[]; page: number; pages: number; exact: boolean } | null,
    /** Files added to this video, by id. */
    added: [] as number[],
    /** Downloads left today, as of the last one. */
    remaining: null as number | null,
  });
  /** The newest search: an answer to an older one, or to one from before the
   *  window was closed, is dropped. */
  let request = 0;
</script>

<script lang="ts">
  import { onMount, tick } from "svelte";
  import { invoke } from "@tauri-apps/api/core";
  import { BadgeCheck, Check, Download, Ear, Languages, Search, X } from "@lucide/svelte";
  import Select from "./Select.svelte";
  import SubtitleForm from "./SubtitleForm.svelte";
  import { player } from "./player.svelte";
  import { focusFirst, focusTrap } from "./focusTrap";
  import { sentence } from "./sentence";
  import { covered, ui } from "./ui.svelte";
  import { hasKey, openSite, problem, type Account, type Added, type Problem, type Results } from "./opensubtitles";

  let loading = $state<"search" | "more" | null>(null);
  /** The file being downloaded. */
  let adding = $state<number | null>(null);
  let failed = $state<Problem | null>(null);
  /** Signing in, or replacing a key of the user's that was turned down. */
  let form = $state<"login" | "key" | null>(null);
  let another = $state("");
  /** Closed: what's still on its way isn't for the next window's results. */
  let closed = false;

  const names = $derived(new Map(at.start?.allLanguages ?? []));
  const languages = $derived(at.languages ?? []);
  const ready = $derived(!!at.start && hasKey(at.start.account));
  const others = $derived<[string, string][]>([["", "Add a language…"], ...(at.start?.allLanguages ?? []).filter(([code]) => !languages.includes(code))]);

  const close = () => (ui.dialog = null);

  let dialog: HTMLElement;
  let titleInput = $state<HTMLInputElement>();

  onMount(() => {
    void open();
    return () => {
      closed = true;
      request++;
    };
  });

  // The fields come once the backend has answered: the dialog itself has the
  // focus until then.
  $effect(() => {
    if (titleInput && document.activeElement === dialog) titleInput.focus();
  });

  const onKey = (e: KeyboardEvent) => e.key === "Escape" && !covered(e) && close();

  function fail(e: unknown) {
    failed = problem(e);
    // The count was from before.
    if (failed.kind === "limit") at.remaining = null;
    if (failed.kind === "login") {
      if (at.start?.account.user) {
        at.start.account = { ...at.start.account, lastUser: at.start.account.user, user: null };
        at.remaining = null;
      }
      form = "login";
    }
    if (failed.kind === "key" && at.start?.account.ownKey) form = "key";
  }

  /** Opening the window is the request to search: by the video's hash if it has one. */
  async function open() {
    try {
      const start = await invoke<Start>("subtitle_search_start");
      if (closed) return;
      const same = at.start?.uri === start.uri;
      if (at.start?.account.user !== start.account.user) at.remaining = null;
      at.start = start;
      at.languages ??= start.languages;
      if (!same) {
        at.title = start.title;
        at.season = start.season === null ? "" : String(start.season);
        at.episode = start.episode === null ? "" : String(start.episode);
        at.found = null;
        at.added = [];
      }
      if (ready && !at.found) await search(start.exact);
    } catch (e) {
      failed = problem(e);
    }
  }

  const number = (text: string) => (/^\d{1,4}$/.test(text.trim()) ? Number(text) : null);

  async function search(exact: boolean, page = 1) {
    if (!at.start || (!exact && !at.title.trim())) return;
    const id = ++request;
    loading = page > 1 ? "more" : "search";
    failed = null;
    if (page === 1) at.found = null;
    try {
      const query = { uri: at.start.uri, exact, title: at.title, season: number(at.season), episode: number(at.episode), languages, page };
      const got = await invoke<Results>("subtitle_search", { query });
      if (id !== request) return;
      const before = at.found?.items ?? [];
      const seen = new Set(before.map((i) => i.fileId));
      const fresh = got.items.filter((i) => !seen.has(i.fileId) && seen.add(i.fileId));
      at.found = { items: [...before, ...fresh], page, pages: got.pages, exact: got.exact };
      // The key works after all.
      if (form === "key") await closeForm();
    } catch (e) {
      if (id === request) fail(e);
    } finally {
      if (id === request) loading = null;
    }
  }

  function submit(e: SubmitEvent) {
    e.preventDefault();
    if (ready) void search(false);
  }

  /** Changes the languages, and searches again if there was a search. */
  function setLanguages(list: string[]) {
    at.languages = list;
    another = "";
    if (ready && (at.found || loading)) void search(at.found?.exact ?? at.start!.exact);
  }

  async function add(item: FoundSubtitles) {
    if (adding !== null || !at.start) return;
    adding = item.fileId;
    failed = null;
    const { uri, account } = at.start;
    try {
      const added = await invoke<Added>("subtitle_download", { uri, fileId: item.fileId, language: item.language });
      // Meanwhile the window may have been closed, and opened for another
      // video or after signing in as someone else.
      if (at.start.uri === uri && !at.added.includes(item.fileId)) at.added = [...at.added, item.fileId];
      if (at.start.account.user === account.user) at.remaining = added.remaining;
      const where = added.besideVideo ? "" : ", kept in ReVLC's data folder";
      player.notify("info", added.already ? "You already have these: pick them in the Subtitles menu" : added.loaded ? `Subtitles added${where}` : `Saved as ${added.name} for the video you searched for`);
      if (!closed) close();
    } catch (e) {
      // Asked for, so it's said even with the window closed.
      if (closed) player.notify("error", problem(e).text);
      else fail(e);
    } finally {
      adding = null;
    }
  }

  async function changed(account: Account) {
    if (closed) return;
    const newKey = !ready || form === "key";
    at.start!.account = account;
    // It was the other account's.
    at.remaining = null;
    failed = null;
    if (newKey) void search(at.start!.exact);
    await closeForm();
  }

  /** If focus was in the form it goes to the search, not to the page behind. */
  async function closeForm() {
    form = null;
    await tick();
    const now = document.activeElement;
    if (!now || now === document.body || now === dialog) titleInput?.focus();
  }

  const count = new Intl.NumberFormat();
  const detail = (i: FoundSubtitles) =>
    [names.get(i.language) ?? i.language, i.title, `${count.format(i.downloads)} downloads`, i.rating > 0 ? `rated ${Math.round(i.rating * 10) / 10} of 10` : ""].filter(Boolean).join(" · ");
</script>

<svelte:window onkeydown={onKey} />

<div class="backdrop" role="presentation" onpointerdown={(e) => e.target === e.currentTarget && close()}>
  <div class="dialog" role="dialog" aria-modal="true" aria-label="Find subtitles online" bind:this={dialog} {@attach focusFirst} {@attach focusTrap}>
    <header>
      <h2>Find subtitles online</h2>
      <button class="icon" data-tip="Close" aria-label="Close" data-not-first onclick={close}><X size={18} /></button>
    </header>

    {#if at.start && !ready}
      <SubtitleForm mode="key" account={at.start.account} ondone={changed} />
    {:else if at.start}
      <div class="body">
        <form class="query" role="search" onsubmit={submit}>
          <label class="title">Title<input type="text" bind:this={titleInput} bind:value={at.title} placeholder="Film or show" spellcheck="false" autocomplete="off" /></label>
          <label class="n">Season<input type="text" inputmode="numeric" maxlength="4" bind:value={at.season} autocomplete="off" /></label>
          <label class="n">Episode<input type="text" inputmode="numeric" maxlength="4" bind:value={at.episode} autocomplete="off" /></label>
          <button class="btn primary" disabled={!at.title.trim()}><Search size={15} />Search</button>
        </form>
        <div class="languages" role="group" aria-label="Languages">
          <Languages size={15} />
          {#each languages as code (code)}
            <button class="chip" aria-label="Remove {names.get(code)}" data-tip="Remove" onclick={() => setLanguages(languages.filter((l) => l !== code))}>{names.get(code)}<X size={12} /></button>
          {:else}
            <span class="any">Every language</span>
          {/each}
          <Select bind:value={another} options={others} label="Add a language" onchange={(code) => code && setLanguages([...languages, code])} />
        </div>

        {#if failed}
          <p class="note error" role="alert">
            {sentence(failed.text)}{#if failed.kind === "limit" && !at.start.account.user}{" "}Signing in to a free OpenSubtitles account gets you more.{/if}
          </p>
        {/if}
        {#if form}
          <SubtitleForm mode={form} account={at.start.account} ondone={changed} oncancel={closeForm} />
        {/if}

        <div class="results" aria-busy={loading !== null}>
          {#if loading === "search"}
            <p class="note" role="status">Searching OpenSubtitles…</p>
          {:else if at.found && !at.found.items.length}
            <p class="note" role="status">No subtitles found. Try a shorter title, or another language.</p>
          {:else if at.found}
            {#if at.found.exact}
              <p class="note" role="status">Made for exactly this file, so they should be in sync. Search by title for others.</p>
            {/if}
            <ul aria-label="Subtitles found">
              {#each at.found.items as item (item.fileId)}
                {@const done = at.added.includes(item.fileId)}
                <li>
                  <button class="row" disabled={adding !== null} onclick={() => add(item)}>
                    <span class="get">{#if done}<Check size={17} />{:else}<Download size={17} />{/if}</span>
                    <span class="t">{item.release || item.title || "Untitled"}</span>
                    <span class="tags">
                      {#if adding === item.fileId}<em>Downloading…</em>{:else if done}<em>Added</em>{/if}
                      {#if item.hashMatch}<em class="good">Exact match</em>{/if}
                      {#if item.trusted}<em><BadgeCheck size={12} />Trusted</em>{/if}
                      {#if item.hearingImpaired}<em><Ear size={12} />Hearing impaired</em>{/if}
                      {#if item.foreignParts}<em>Foreign parts only</em>{/if}
                      {#if item.machine}<em>Machine translated</em>{/if}
                    </span>
                    <span class="d">{detail(item)}</span>
                  </button>
                </li>
              {/each}
            </ul>
            {#if at.found.page < at.found.pages}
              <button class="btn more" disabled={loading !== null} onclick={() => search(at.found!.exact, at.found!.page + 1)}>{loading ? "Searching…" : "More results"}</button>
            {/if}
          {/if}
        </div>
      </div>

      <footer>
        <!-- The credit their terms ask for, word for word. -->
        <p>Subtitles provided by <button class="link" onclick={() => openSite("home")}>OpenSubtitles.com</button>. Searching sends it {at.start.exact ? "a fingerprint of this file, " : ""}the title and your languages.</p>
        {#if at.start.account.user}
          <span class="who">{at.start.account.user}{at.remaining !== null ? ` · ${at.remaining} left today` : ""}</span>
        {:else}
          {#if at.remaining !== null}<span class="who">{at.remaining} left today</span>{/if}
          {#if !form}<button class="btn small" onclick={() => (form = "login")}>Sign in…</button>{/if}
        {/if}
      </footer>
    {:else if failed}
      <p class="note error" role="alert">{sentence(failed.text)}</p>
    {/if}
  </div>
</div>

<style>
  .backdrop {
    position: fixed;
    inset: 0;
    display: grid;
    place-items: center;
    background: rgb(0 0 0 / 0.5);
    z-index: 50;
  }
  .dialog {
    --form-pad: 20px;
    display: flex;
    flex-direction: column;
    width: min(680px, calc(100vw - 48px));
    max-height: min(640px, 100%);
    overflow-y: auto;
    border-radius: 14px;
    background: var(--panel);
    border: 1px solid var(--border);
    box-shadow: 0 20px 60px rgb(0 0 0 / 0.6);
    font-size: 13px;
  }
  /* The results scroll by themselves; all of this does in a short window. */
  .body {
    display: flex;
    flex: 1;
    flex-direction: column;
    min-height: 0;
    overflow-y: auto;
  }
  .body > :global(*) {
    flex-shrink: 0;
  }
  header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 14px 12px 6px 20px;
  }
  h2 {
    margin: 0;
    font-size: 16px;
  }
  .icon {
    width: 30px;
    height: 30px;
    border-radius: 8px;
  }
  .icon:hover {
    background: var(--hover-strong);
  }
  .query {
    display: flex;
    align-items: flex-end;
    gap: 8px;
    padding: 4px 20px 0;
  }
  .query label {
    font-size: 12px;
    color: var(--muted);
  }
  .query input {
    display: block;
    box-sizing: border-box;
    width: 100%;
    margin-top: 5px;
    height: 34px;
    padding: 0 10px;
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
  .query input:focus {
    border-color: var(--acc);
  }
  .title {
    flex: 1;
    min-width: 0;
  }
  .n {
    width: 76px;
  }
  .languages {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
    padding: 10px 20px;
    color: var(--muted);
  }
  .chip {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    height: 28px;
    padding: 0 8px 0 11px;
    border-radius: 14px;
    background: var(--hover-strong);
    color: var(--text);
    font-size: 12.5px;
  }
  .chip:hover {
    background: rgb(255 255 255 / 0.18);
  }
  .any {
    font-size: 12.5px;
  }
  .note {
    margin: 4px 20px 10px;
    font-size: 12.5px;
    color: var(--muted);
  }
  .error {
    color: #ff7b72;
  }
  .body > .results {
    flex: 1;
    min-height: 120px;
    overflow-y: auto;
    border-top: 1px solid var(--border);
    padding: 8px 0;
  }
  ul {
    margin: 0;
    padding: 0 10px;
    list-style: none;
  }
  .row {
    display: grid;
    grid-template-columns: 26px minmax(0, 1fr) auto;
    align-items: center;
    gap: 2px 8px;
    width: 100%;
    padding: 8px 10px;
    border-radius: 9px;
    text-align: left;
  }
  .row:hover:not(:disabled) {
    background: var(--hover);
  }
  /* The one being downloaded stays readable while the rest wait. */
  .row:disabled:has(em) {
    opacity: 0.7;
  }
  .get {
    display: grid;
    grid-row: span 2;
    color: var(--muted);
  }
  .t {
    justify-self: start;
    max-width: 100%;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .tags {
    display: flex;
    gap: 5px;
  }
  em {
    display: inline-flex;
    align-items: center;
    gap: 3px;
    padding: 1px 7px;
    border-radius: 5px;
    background: var(--hover);
    font-size: 11px;
    font-style: normal;
    white-space: nowrap;
    color: var(--muted);
  }
  .good {
    background: var(--acc);
    color: var(--on-acc);
  }
  .d {
    grid-column: 2 / -1;
    justify-self: start;
    max-width: 100%;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: 12px;
    color: var(--muted);
  }
  .more {
    margin: 8px 20px;
  }
  footer {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 10px 20px 14px;
    border-top: 1px solid var(--border);
  }
  footer p {
    flex: 1;
    margin: 0;
    font-size: 12px;
    color: var(--faint);
  }
  .link {
    padding: 0;
    border: 0;
    background: none;
    font: inherit;
    color: var(--muted);
    text-decoration: underline;
    cursor: pointer;
  }
  .who {
    font-size: 12px;
    color: var(--muted);
    white-space: nowrap;
  }
  .small {
    height: 28px;
    padding: 0 12px;
    font-size: 12.5px;
  }
</style>
