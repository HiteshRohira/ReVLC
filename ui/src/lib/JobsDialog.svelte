<script lang="ts">
  import { invoke } from "@tauri-apps/api/core";
  import { Check, FolderOpen, Play, TriangleAlert, X } from "@lucide/svelte";
  import Dialog from "./Dialog.svelte";
  import { jobs, timeLeft, type Job } from "./jobs.svelte";
  import { formatTime, player } from "./player.svelte";
  import { ui } from "./ui.svelte";

  // Seeing how they ended is what the pill in the corner asks for.
  $effect(() => jobs.look());

  const file = (p: string) => p.split(/[\\/]/).pop();
  const stop = (job: Job, keep: boolean) => invoke("convert_stop", { id: job.id, keep }).catch(() => {});

  function open(job: Job) {
    ui.dialog = null;
    player.open([job.output!]);
  }

  function reveal(job: Job) {
    invoke("convert_reveal", { id: job.id }).catch((e) => player.notify("error", String(e)));
  }

  function status(job: Job) {
    if (job.state === "queued") return "Waiting";
    if (job.state === "cancelled") return "Cancelled";
    if (job.state === "failed") return job.error ?? "It couldn't be converted";
    if (job.state === "done") return [`Saved as ${file(job.output ?? "")}`, job.note].filter(Boolean).join(". ");
    if (job.progress === null) return job.time > 0 ? `${formatTime(job.time)} converted` : "Starting…";
    return [`${Math.floor(job.progress * 100)}%`, job.left !== null && timeLeft(job.left)].filter(Boolean).join(" · ");
  }
</script>

<Dialog title="Conversions" tall closeLabel="Close" submitLabel={jobs.list.length ? "Convert more…" : "Convert a file…"} onsubmit={() => (ui.dialog = "convert")}>
  {#if !jobs.list.length}<p class="none">No conversions yet. Files you convert show up here.</p>{/if}
  <ul>
    {#each jobs.list as job (job.id)}
      <li>
        <div class="top">
          <span class="title">{job.title}</span>
          {#if job.state === "running" || job.state === "queued"}
            {#if job.state === "running" && job.progress === null && job.time > 0}
              <button type="button" class="btn small" data-not-first onclick={() => stop(job, true)}>Stop and save</button>
            {/if}
            <button type="button" class="tool" aria-label="Cancel {job.title}" data-tip="Cancel" data-not-first onclick={() => stop(job, false)}><X size={15} /></button>
          {:else if job.state === "done"}
            <button type="button" class="tool" aria-label="Play {job.title}" data-tip="Play" onclick={() => open(job)}><Play size={15} /></button>
            <button type="button" class="tool" aria-label="Show {job.title} in its folder" data-tip="Show in folder" onclick={() => reveal(job)}><FolderOpen size={15} /></button>
          {/if}
        </div>
        {#if job.state === "running"}
          <div class="bar" class:unknown={job.progress === null} role="progressbar" aria-label="Converting {job.title}" aria-valuemin="0" aria-valuemax="100" aria-valuenow={job.progress === null ? undefined : Math.floor(job.progress * 100)}>
            <div style="width: {(job.progress ?? 1) * 100}%"></div>
          </div>
        {/if}
        <div class="status tnum" class:bad={job.state === "failed"}>
          {#if job.state === "done"}<Check size={13} />{:else if job.state === "failed"}<TriangleAlert size={13} />{/if}
          <span>{status(job)}</span><span class="profile">{job.profile}</span>
        </div>
      </li>
    {/each}
  </ul>
  {#if jobs.finished.length}
    <button type="button" class="btn small" onclick={() => invoke("convert_clear").catch(() => {})}>Clear finished</button>
  {/if}
</Dialog>

<style>
  .none {
    color: var(--muted);
    font-size: 13px;
  }
  ul {
    margin: 10px 0;
    padding: 0;
    list-style: none;
  }
  li {
    padding: 10px 0;
    border-top: 1px solid var(--border);
  }
  li:first-child {
    border-top: 0;
  }
  .top {
    display: flex;
    align-items: center;
    gap: 4px;
    min-height: 28px;
  }
  .title {
    flex: 1;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: 14px;
    font-weight: 600;
  }
  .tool {
    display: grid;
    place-items: center;
    width: 28px;
    height: 28px;
    border-radius: 7px;
    color: var(--muted);
  }
  .tool:hover {
    background: var(--hover);
    color: var(--text);
  }
  .small {
    height: 28px;
    padding: 0 10px;
    font-size: 12px;
  }
  .bar {
    height: 4px;
    margin: 6px 0;
    overflow: hidden;
    border-radius: 2px;
    background: var(--hover-strong);
  }
  .bar div {
    height: 100%;
    background: var(--acc);
    transition: width 0.4s linear;
  }
  .bar.unknown div {
    opacity: 0.5;
  }
  .status {
    display: flex;
    align-items: flex-start;
    gap: 5px;
    color: var(--muted);
    font-size: 12px;
  }
  .status :global(svg) {
    flex: none;
    margin-top: 1px;
  }
  .status.bad {
    color: #ff7b72;
  }
  .profile {
    flex: none;
    margin-left: auto;
    padding-left: 12px;
    color: var(--muted);
  }
  @media (prefers-reduced-motion: reduce) {
    .bar div {
      transition: none;
    }
  }
</style>
