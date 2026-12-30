<script lang="ts">
  import { X } from "@lucide/svelte";
  import { extensions, safeHtml, type ShownDialog, type Widget, type WidgetValue } from "./extensions.svelte";

  // What each field holds now, and the revision of the extension's value
  // it was last set from: when the extension changes the widget (even back
  // to a value it had), its value replaces what was typed. Keyed by
  // extension and widget id, since each extension numbers its widgets from 1.
  let fields = $state<Record<string, string | boolean | number[]>>({});
  let seen: Record<string, number> = {};
  const at = (d: ShownDialog, w: Widget) => `${d.extension}:${w.id}`;

  function serverValue(w: Widget): string | boolean | number[] | undefined {
    if (w.kind === "text" || w.kind === "password") return w.text;
    if (w.kind === "checkbox") return w.checked;
    if (w.kind === "dropdown" || w.kind === "list") return w.selected;
    return undefined;
  }

  $effect(() => {
    for (const d of Object.values(extensions.dialogs)) {
      for (const w of d.dialog.widgets) {
        const value = serverValue(w);
        if (value === undefined) continue;
        const k = at(d, w);
        if (seen[k] !== w.rev) {
          seen[k] = w.rev;
          fields[k] = Array.isArray(value) ? [...value] : value;
        }
      }
    }
  });

  function values(d: ShownDialog): [number, WidgetValue][] {
    const out: [number, WidgetValue][] = [];
    for (const w of d.dialog.widgets) {
      const v = fields[at(d, w)];
      if (v === undefined) continue;
      if (w.kind === "text" || w.kind === "password") out.push([w.id, { kind: "text", value: v as string }]);
      else if (w.kind === "checkbox") out.push([w.id, { kind: "checked", value: v as boolean }]);
      else if (w.kind === "dropdown" || w.kind === "list") out.push([w.id, { kind: "selected", value: v as number[] }]);
    }
    return out;
  }

  function pick(k: string, id: number, e: MouseEvent) {
    const current = (fields[k] as number[]) ?? [];
    // Cmd- or Ctrl-click adds to the selection, as in VLC's lists.
    if (e.metaKey || e.ctrlKey) fields[k] = current.includes(id) ? current.filter((x) => x !== id) : [...current, id];
    else fields[k] = [id];
  }

  /** What a field is called: the label left of it, or else right above it. */
  function nameOf(d: ShownDialog, w: Widget, otherwise: string): string {
    const labels = d.dialog.widgets.filter((l) => l.kind === "label" && l.text.trim());
    const left = labels.filter((l) => l.row <= w.row && w.row < l.row + l.rowSpan && l.col < w.col).sort((a, b) => b.col - a.col);
    const above = labels.filter((l) => l.row + l.rowSpan === w.row && l.col <= w.col && w.col < l.col + l.colSpan);
    return (left[0] ?? above[0])?.text.trim().replace(/:$/, "") ?? otherwise;
  }

  const area = (w: Widget) => `grid-column: ${w.col} / span ${w.colSpan}; grid-row: ${w.row} / span ${w.rowSpan}`;
  const fileName = (path: string) => path.split(/[\\/]/).pop() ?? path;
  const shown = $derived(Object.values(extensions.dialogs));
</script>

{#if shown.length}
  <div class="stack">
    {#each shown as d (`${d.extension}:${d.dialog.id}`)}
      <div class="ext" role="dialog" aria-label={d.dialog.title}>
        <header>
          <h2>{d.dialog.title}</h2>
          <button class="close" data-tip="Close" aria-label="Close {d.dialog.title}" onclick={() => extensions.close(d)}><X size={16} /></button>
        </header>
        <div class="grid">
          {#each d.dialog.widgets as w (w.id)}
            {@const k = at(d, w)}
            <div class="cell {w.kind}" style={area(w)}>
              {#if w.kind === "label"}
                <span>{w.text}</span>
              {:else if w.kind === "html"}
                <div class="html" use:safeHtml={w.text}></div>
              {:else if w.kind === "button"}
                <button class="btn" onclick={() => extensions.press(d, w.id, values(d))}>{w.text}</button>
              {:else if w.kind === "text" || w.kind === "password"}
                <input type={w.kind} aria-label={nameOf(d, w, w.kind === "password" ? "Password" : "Text")} spellcheck="false" autocomplete="off" value={(fields[k] as string) ?? ""}
                  oninput={(e) => (fields[k] = e.currentTarget.value)} onkeydown={(e) => e.stopPropagation()} />
              {:else if w.kind === "checkbox"}
                <label><input type="checkbox" checked={!!fields[k]} onchange={(e) => (fields[k] = e.currentTarget.checked)} />{w.text}</label>
              {:else if w.kind === "dropdown"}
                <select aria-label={nameOf(d, w, "Choice")} value={String(((fields[k] as number[]) ?? [])[0] ?? "")} onchange={(e) => (fields[k] = [Number(e.currentTarget.value)])}>
                  {#each w.values as [id, text], i (i)}<option value={String(id)}>{text}</option>{/each}
                </select>
              {:else if w.kind === "list"}
                <div class="list" role="listbox" aria-label={nameOf(d, w, "List")} aria-multiselectable="true">
                  <!-- By position: a script may give rows the same id. -->
                  {#each w.values as [id, text], i (i)}
                    {@const on = ((fields[k] as number[]) ?? []).includes(id)}
                    <button class="row" class:on role="option" aria-selected={on} onclick={(e) => pick(k, id, e)}>{text}</button>
                  {/each}
                </div>
              {:else if w.kind === "image"}
                <span class="muted">Image: {fileName(w.text)}</span>
              {:else if w.kind === "spin"}
                <span class="spin" class:on={w.animating} aria-label={w.animating ? "Working" : ""}></span>
              {/if}
            </div>
          {/each}
        </div>
        <footer>{d.extension}</footer>
      </div>
    {/each}
  </div>
{/if}

<style>
  .stack {
    position: fixed;
    top: 56px;
    right: 16px;
    z-index: 40;
    display: flex;
    flex-direction: column;
    gap: 12px;
    max-height: calc(100vh - 140px);
    overflow-y: auto;
  }
  .ext {
    width: min(440px, calc(100vw - 32px));
    padding: 14px 16px 10px;
    border-radius: 14px;
    background: var(--panel);
    border: 1px solid var(--border);
    box-shadow: 0 16px 48px rgb(0 0 0 / 0.55);
    font-size: 13px;
  }
  header {
    display: flex;
    align-items: center;
    gap: 8px;
    margin-bottom: 10px;
  }
  h2 {
    flex: 1;
    margin: 0;
    font-size: 15px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .close {
    display: grid;
    place-items: center;
    width: 26px;
    height: 26px;
    border-radius: 7px;
    color: var(--muted);
  }
  .close:hover {
    background: var(--hover);
    color: var(--text);
  }
  .grid {
    display: grid;
    gap: 8px 10px;
    align-items: center;
    grid-auto-columns: minmax(0, 1fr);
  }
  .cell {
    min-width: 0;
  }
  .cell.html {
    max-height: 320px;
    overflow-y: auto;
    line-height: 1.45;
    user-select: text;
  }
  .html :global(p) {
    margin: 0 0 6px;
  }
  input[type="text"],
  input[type="password"],
  select {
    box-sizing: border-box;
    width: 100%;
    padding: 7px 10px;
    border-radius: 8px;
    border: 1px solid var(--border);
    background: rgb(0 0 0 / 0.3);
    color: var(--text);
    font: inherit;
    outline: none;
  }
  input:focus,
  select:focus {
    border-color: var(--acc);
  }
  label {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .btn {
    width: 100%;
  }
  .list {
    max-height: 180px;
    overflow-y: auto;
    border-radius: 8px;
    border: 1px solid var(--border);
    background: rgb(0 0 0 / 0.2);
  }
  .list .row {
    display: block;
    width: 100%;
    padding: 6px 10px;
    text-align: left;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .list .row:hover {
    background: var(--hover);
  }
  .list .row.on {
    background: var(--acc-soft);
    font-weight: 600;
  }
  .muted {
    color: var(--muted);
  }
  .spin {
    display: inline-block;
    width: 16px;
    height: 16px;
    border-radius: 50%;
    border: 2px solid var(--border);
    visibility: hidden;
  }
  .spin.on {
    visibility: visible;
    border-top-color: var(--acc);
    animation: turn 0.8s linear infinite;
  }
  @keyframes turn {
    to {
      transform: rotate(360deg);
    }
  }
  footer {
    margin-top: 10px;
    color: var(--faint);
    font-size: 11px;
  }
</style>
