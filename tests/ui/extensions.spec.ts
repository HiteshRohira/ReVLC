import { test, expect, open, calls } from "./fixtures";
import type { Page } from "@playwright/test";

/** A dialog as an extension shows it, in the main window. */
const dialog = (widgets: object[], more: object = {}) => ({
  window: "main",
  extension: "now_playing.lua",
  dialog: { id: 1, title: "Now Playing", visible: true, widgets, ...more },
});
const widget = (id: number, kind: string, more: object = {}) => ({
  id, kind, text: "", col: 1, row: id, colSpan: 1, rowSpan: 1, checked: false, values: [], selected: [], animating: false, rev: 1, ...more,
});
const show = async (page: Page, d: object) => {
  // Asked for right after the page starts listening for them.
  await expect.poll(() => calls(page, "extensions_dialogs")).not.toEqual([]);
  await page.evaluate((d) => window.__mock.emit("extensions://dialog", d), d);
};

test.describe("the Extensions panel", () => {
  test.beforeEach(async ({ page }) => {
    await open(page, "playing");
    await page.getByRole("button", { name: "Settings" }).click();
    await page.getByRole("button", { name: /^Extensions…/ }).click();
    await expect(page.getByRole("dialog", { name: "Extensions" })).toBeVisible();
  });

  test("lists allowed extensions with their entries", async ({ page }) => {
    const panel = page.getByRole("dialog", { name: "Extensions" });
    await expect(panel.getByText("Now Playing")).toBeVisible();
    await expect(panel.getByRole("button", { name: "Show details" })).toBeVisible();
    await expect(panel.getByText("Note Timestamp")).toBeVisible();
    // Not allowed: not offered.
    await expect(panel.getByText("Wikipedia Lookup")).toHaveCount(0);
  });

  test("an entry runs and closes the panel", async ({ page }) => {
    await page.getByRole("button", { name: "Show details" }).click();
    expect(await calls(page, "extension_menu_item")).toEqual([{ name: "now_playing.lua", id: 1 }]);
    await expect(page.getByRole("dialog", { name: "Extensions" })).toHaveCount(0);
  });

  test("a switch turns an extension off, and its entries go", async ({ page }) => {
    await page.getByRole("switch", { name: "Now Playing on" }).click();
    expect(await calls(page, "extension_set_active")).toEqual([{ name: "now_playing.lua", active: false }]);
    await expect(page.getByRole("button", { name: "Show details" })).toHaveCount(0);
    await expect(page.getByRole("switch", { name: "Now Playing on" })).toHaveAttribute("aria-checked", "false");
  });

  test("a run-once extension has a Run button", async ({ page }) => {
    await page.getByRole("button", { name: "Run" }).click();
    expect(await calls(page, "extension_trigger")).toEqual([{ name: "note_timestamp.lua" }]);
  });

  test("Manage opens Settings on the Extensions tab", async ({ page }) => {
    await page.getByRole("button", { name: "Manage extensions…" }).click();
    await expect(page.getByRole("heading", { name: "Extensions", exact: true })).toBeVisible();
  });

  test("Escape closes it", async ({ page }) => {
    await page.keyboard.press("Escape");
    await expect(page.getByRole("dialog", { name: "Extensions" })).toHaveCount(0);
  });
});

test.describe("Settings, Extensions tab", () => {
  test.beforeEach(async ({ page }) => {
    await open(page, "home", { settings: true });
    await page.getByRole("button", { name: "Extensions", exact: true }).click();
  });

  test("lists every extension, the ones that failed, and messages", async ({ page }) => {
    for (const title of ["Now Playing", "Wikipedia Lookup"]) await expect(page.getByRole("switch", { name: title })).toBeVisible();
    await expect(page.getByRole("button", { name: "Run Note Timestamp" })).toBeVisible();
    await expect(page.getByText("broken.lua:3: unexpected symbol")).toBeVisible();
    await expect(page.getByText("Now Playing is on")).toBeVisible();
  });

  test("turning on one that isn't allowed asks first, and Escape allows nothing", async ({ page }) => {
    await page.getByRole("switch", { name: "Wikipedia Lookup" }).click();
    const ask = page.getByRole("alertdialog", { name: "Turn on Wikipedia Lookup?" });
    await expect(ask).toContainText("runs with your permissions");
    // Escape closes the question, not Settings under it.
    await page.keyboard.press("Escape");
    await expect(ask).toHaveCount(0);
    await expect(page.getByRole("switch", { name: "Wikipedia Lookup" })).toBeVisible();
    expect(await calls(page, "extension_allow")).toEqual([]);
  });

  test("confirming allows it and turns it on", async ({ page }) => {
    const power = page.getByRole("switch", { name: "Wikipedia Lookup" });
    await power.click();
    await page.getByRole("alertdialog").getByRole("button", { name: "Turn on" }).click();
    await expect(power).toHaveAttribute("aria-checked", "true");
    expect(await calls(page, "extension_allow")).toEqual([{ name: "wikipedia_lookup.lua", allowed: true, hash: "hash-wikipedia_lookup.lua" }]);
    expect(await calls(page, "extension_set_active")).toEqual([{ name: "wikipedia_lookup.lua", active: true }]);
  });

  test("a version that can't be allowed isn't turned on", async ({ page }) => {
    await page.getByRole("switch", { name: "Wikipedia Lookup" }).click();
    await page.evaluate(() => (window.__mock.failing.extension_allow = "Wikipedia Lookup has changed since it was listed."));
    await page.getByRole("alertdialog").getByRole("button", { name: "Turn on" }).click();
    await expect(page.getByRole("alert")).toContainText("has changed since it was listed");
    await expect(page.getByRole("switch", { name: "Wikipedia Lookup" })).toHaveAttribute("aria-checked", "false");
    expect(await calls(page, "extension_set_active")).toEqual([]);
  });

  test("allowing sends the version the user was shown, though the list reloads meanwhile", async ({ page }) => {
    await page.getByRole("switch", { name: "Wikipedia Lookup" }).click();
    await page.evaluate(() => window.__mock.setExtension("wikipedia_lookup.lua", { hash: "hash-changed" }));
    await expect.poll(() => calls(page, "extensions_list").then((c) => c.length)).toBeGreaterThan(1);
    await page.getByRole("alertdialog").getByRole("button", { name: "Turn on" }).click();
    expect(await calls(page, "extension_allow")).toEqual([{ name: "wikipedia_lookup.lua", allowed: true, hash: "hash-wikipedia_lookup.lua" }]);
  });

  test("one that is on can be turned off after its file changed, and asks before it's on again", async ({ page }) => {
    await page.evaluate(() => window.__mock.setExtension("now_playing.lua", { allowed: false, changed: true }));
    const row = page.locator(".ext", { hasText: "Now Playing" });
    await expect(row.getByText("Changed since you allowed it")).toBeVisible();
    await row.getByRole("switch").click();
    await expect(row.getByRole("switch")).toHaveAttribute("aria-checked", "false");
    expect(await calls(page, "extension_set_active")).toEqual([{ name: "now_playing.lua", active: false }]);
    await row.getByRole("switch").click();
    await expect(page.getByRole("alertdialog", { name: "Turn on Now Playing?" })).toBeVisible();
    expect(await calls(page, "extension_set_active")).toHaveLength(1);
  });

  test("taking the permission back needs no confirmation", async ({ page }) => {
    await page.getByRole("button", { name: "More for Now Playing" }).click();
    await page.getByRole("menuitem", { name: "Remove permission" }).click();
    expect(await calls(page, "extension_allow")).toEqual([{ name: "now_playing.lua", allowed: false, hash: null }]);
  });
});

test.describe("extension dialogs", () => {
  test.beforeEach(async ({ page }) => {
    await open(page, "playing");
  });

  test("show their widgets, and a button sends what was typed", async ({ page }) => {
    await show(page, dialog([
      widget(1, "label", { text: "Skip the first" }),
      widget(2, "text", { text: "30" }),
      widget(3, "checkbox", { text: "On", checked: true }),
      widget(4, "dropdown", { values: [[1, "English"], [2, "French"]], selected: [1] }),
      widget(5, "button", { text: "Save" }),
    ]));
    const d = page.getByRole("dialog", { name: "Now Playing" });
    await expect(d.getByText("Skip the first")).toBeVisible();
    await d.getByRole("textbox").fill("45");
    await d.getByRole("checkbox").uncheck();
    await d.getByRole("combobox").selectOption("French");
    await d.getByRole("button", { name: "Save" }).click();
    expect(await calls(page, "extension_dialog_event")).toEqual([{
      extension: "now_playing.lua",
      dialog: 1,
      input: {
        kind: "pressed",
        button: 5,
        values: [[2, { kind: "text", value: "45" }], [3, { kind: "checked", value: false }], [4, { kind: "selected", value: [2] }]],
      },
    }]);
  });

  test("keep what was typed when the extension updates them", async ({ page }) => {
    await show(page, dialog([widget(1, "text", { text: "a" }), widget(2, "label", { text: "one" })]));
    const d = page.getByRole("dialog", { name: "Now Playing" });
    await d.getByRole("textbox").fill("typed");
    await show(page, dialog([widget(1, "text", { text: "a" }), widget(2, "label", { text: "two", rev: 2 })]));
    await expect(d.getByText("two")).toBeVisible();
    await expect(d.getByRole("textbox")).toHaveValue("typed");
    // The extension setting the field does replace it.
    await show(page, dialog([widget(1, "text", { text: "reset", rev: 3 }), widget(2, "label", { text: "two", rev: 2 })]));
    await expect(d.getByRole("textbox")).toHaveValue("reset");
    // Even back to a value it had before (a search box emptied after a search).
    await d.getByRole("textbox").fill("typed again");
    await show(page, dialog([widget(1, "text", { text: "a", rev: 4 }), widget(2, "label", { text: "two", rev: 2 })]));
    await expect(d.getByRole("textbox")).toHaveValue("a");
  });

  test("two extensions' dialogs keep their own fields, though their widgets share ids", async ({ page }) => {
    await show(page, dialog([widget(1, "text", { text: "90" })]));
    await show(page, { window: "main", extension: "queue_tools.lua", dialog: { id: 1, title: "Queue Tools", visible: true, widgets: [widget(1, "text")] } });
    await expect(page.getByRole("dialog", { name: "Queue Tools" }).getByRole("textbox")).toHaveValue("");
    await expect(page.getByRole("dialog", { name: "Now Playing" }).getByRole("textbox")).toHaveValue("90");
  });

  test("lists select one row, or more with Cmd or Ctrl", async ({ page }) => {
    await show(page, dialog([widget(1, "list", { values: [[1, "One"], [2, "Two"], [3, "Three"]] }), widget(2, "button", { text: "Go" })]));
    const d = page.getByRole("dialog", { name: "Now Playing" });
    await d.getByRole("option", { name: "One" }).click();
    await d.getByRole("option", { name: "Three" }).click({ modifiers: ["ControlOrMeta"] });
    await expect(d.getByRole("option", { name: "Three" })).toHaveAttribute("aria-selected", "true");
    await d.getByRole("button", { name: "Go" }).click();
    const [sent] = (await calls(page, "extension_dialog_event")) as { input: { values: unknown } }[];
    expect(sent.input.values).toEqual([[1, { kind: "selected", value: [1, 3] }]]);
  });

  test("rows that share an id are all shown", async ({ page }) => {
    await show(page, dialog([
      widget(1, "list", { values: [[0, "One"], [0, "Two"]] }),
      widget(2, "dropdown", { values: [[0, "Red"], [0, "Blue"]], selected: [0] }),
    ]));
    const d = page.getByRole("dialog", { name: "Now Playing" });
    await expect(d.getByRole("option", { name: "Two" })).toBeVisible();
    await expect(d.getByRole("combobox").locator("option")).toHaveText(["Red", "Blue"]);
  });

  test("HTML keeps formatting and loses scripts, links and attributes", async ({ page }) => {
    await show(page, dialog([widget(1, "html", {
      text: `<b>Bold</b><script>window.hacked = 1</script><img src=x onerror="window.hacked = 2"><a href="https://example.com" style="color:red">link</a><p onclick="x()">para</p>`,
    })]));
    const html = page.getByRole("dialog", { name: "Now Playing" }).locator("div.html:not(.cell)");
    await expect(html.locator("b")).toHaveText("Bold");
    await expect(html).toContainText("link");
    expect(await html.evaluate((e) => e.innerHTML)).toBe("<b>Bold</b><span>link</span><p>para</p>");
    expect(await page.evaluate(() => (window as unknown as { hacked?: number }).hacked)).toBeUndefined();
  });

  test("close tells the extension, and a dialog for another window isn't shown", async ({ page }) => {
    await show(page, dialog([widget(1, "label", { text: "Hello" })], {}));
    await page.getByRole("button", { name: "Close Now Playing" }).click();
    await expect(page.getByRole("dialog", { name: "Now Playing" })).toHaveCount(0);
    expect(await calls(page, "extension_dialog_event")).toEqual([{ extension: "now_playing.lua", dialog: 1, input: { kind: "closed" } }]);
    await show(page, { ...dialog([widget(1, "label", { text: "Elsewhere" })]), window: "player-2" });
    await expect(page.getByText("Elsewhere")).toHaveCount(0);
  });

  test("hiding or deleting removes them", async ({ page }) => {
    await show(page, dialog([widget(1, "label", { text: "Hello" })]));
    await expect(page.getByRole("dialog", { name: "Now Playing" })).toBeVisible();
    await show(page, dialog([widget(1, "label", { text: "Hello" })], { visible: false }));
    await expect(page.getByRole("dialog", { name: "Now Playing" })).toHaveCount(0);
    await show(page, dialog([widget(1, "label", { text: "Hello" })]));
    await page.evaluate(() => window.__mock.emit("extensions://dialog-deleted", { extension: "now_playing.lua", id: 1 }));
    await expect(page.getByRole("dialog", { name: "Now Playing" })).toHaveCount(0);
  });
});

test.describe("what extensions add to the window", () => {
  const button = { title: "", icon: "", tip: "", disabled: false, copy: "", confirm: "", pressed: null };
  const tile = (title: string) => ({ title, sub: "2008", rating: "", picture: "", progress: 0.4 });
  const tiles = { title: "", items: [], busy: false, error: "", open: null, near: null, more: null, retry: null };
  const item = (title: string, more: object = {}) => ({
    picture: "", icon: "", label: "", title, sub: "", text: title, small: "", end: "", status: "", bad: false, busy: false, current: false, dim: false, switch: null, buttons: [], ...more,
  });
  const view = (blocks: object[], more: object = {}) => ({ back: "", subtitle: "", backdrop: "", search: null, buttons: [], blocks, ...more });
  const films = view([{ id: "top", kind: "row", ...tiles, title: "Popular", items: [tile("Big Buck Bunny"), tile("Sintel")], open: 1 }], { search: { placeholder: "Search films", text: "", submit: 2 } });

  let rev = 0;
  /** Makes changes as the app announces them. */
  const change = async (page: Page, ...changes: object[]) => {
    await expect.poll(() => calls(page, "extensions_shown")).not.toEqual([]);
    for (const c of changes) await page.evaluate((c) => window.__mock.emit("extensions://shown", c), { extension: "films.lua", window: "main", rev: ++rev, ...c });
  };
  const addPage = (page: Page) => change(page, { do: "page", page: 1, title: "Films", icon: "film" }, { do: "push", page: 1, id: 2, view: films });
  const links = (items: object[]) => ({ do: "panel", panel: 9, title: "Links", icon: "layers", tip: "Other links", view: view([{ id: "links", kind: "list", label: "Links", look: "cards", open: 7, items }]) });
  const used = async (page: Page) => (await calls(page, "extension_used")).map((c) => (c as { event: unknown }).event);

  test("a page is in the sidebar while its extension is on, and its parts call it", async ({ page }) => {
    await open(page, "home");
    const nav = page.getByRole("navigation");
    await expect(nav.getByRole("button", { name: "Home", exact: true })).toBeVisible();
    await expect(nav.getByRole("button", { name: "Films" })).toHaveCount(0);
    await addPage(page);
    await nav.getByRole("button", { name: "Films" }).click();
    await page.getByRole("button", { name: /Sintel/ }).click();
    const search = page.getByRole("textbox", { name: "Search films" });
    await search.fill("buck");
    await search.press("Enter");
    expect(await used(page)).toEqual([{ kind: "opened", page: 1 }, { kind: "call", function: 1, args: [2] }, { kind: "call", function: 2, args: ["buck"] }]);

    // It goes on to a view, which Escape leaves.
    await change(page, { do: "push", page: 1, id: 3, view: view([{ id: "n", kind: "note", text: "Loading Sintel…", busy: true, error: false, button: null }], { back: "Films" }) });
    await expect(page.getByRole("status")).toHaveText("Loading Sintel…");
    await change(page, { do: "block", page: 1, id: 3, block: { id: "n", kind: "note", text: "Couldn't load it", busy: false, error: true, button: null } });
    await expect(page.getByRole("alert")).toHaveText("Couldn't load it");
    await page.keyboard.press("Escape");
    expect((await used(page)).at(-1)).toEqual({ kind: "back", page: 1 });
    await change(page, { do: "back", page: 1, keep: 1 });
    await expect(page.getByRole("heading", { name: "Popular" })).toBeVisible();

    await change(page, { do: "gone" });
    await expect(nav.getByRole("button", { name: "Films" })).toHaveCount(0);
    await expect(nav.getByRole("button", { name: "Home", exact: true })).toHaveAttribute("aria-current", "page");
  });

  test("settings on a page have switches, and buttons that ask first", async ({ page }) => {
    await open(page, "home");
    await addPage(page);
    await page.getByRole("button", { name: "Films" }).click();
    const rows = [item("Example", { switch: { on: true, tip: "Use Example", changed: 4 }, buttons: [{ ...button, title: "Remove", icon: "trash", tip: "Remove Example", confirm: "Remove Example?", pressed: 5 }] })];
    await change(page, { do: "view", page: 1, id: 2, view: view([
      { id: "add", kind: "form", label: "Address", placeholder: "https://", button: "Add", secret: false, busy: false, error: "", submit: 6 },
      { id: "l", kind: "list", label: "Services", look: "rows", open: null, items: rows },
    ]) });
    await page.getByRole("switch", { name: "Use Example" }).click();
    await page.getByRole("button", { name: "Remove Example" }).click();
    await page.getByRole("alertdialog").getByRole("button", { name: "Remove" }).click();
    await page.getByRole("textbox", { name: "Address" }).fill("https://example.com");
    await page.getByRole("button", { name: "Add", exact: true }).click();
    expect((await used(page)).slice(1)).toEqual([{ kind: "call", function: 4, args: [false] }, { kind: "call", function: 5, args: [] }, { kind: "call", function: 6, args: ["https://example.com"] }]);
  });

  test("a panel has a button in the player, and only then", async ({ page }) => {
    await open(page, "playing");
    await page.mouse.move(600, 500);
    await expect(page.getByRole("button", { name: "Up next" })).toBeVisible();
    await expect(page.getByRole("button", { name: "Links", exact: true })).toHaveCount(0);
    // Another window's isn't shown here.
    await change(page, { ...links([item("other")]), window: "player-2" });
    await expect(page.getByRole("button", { name: "Links", exact: true })).toHaveCount(0);

    await change(page, links([item("first", { current: true }), item("second"), item("dead", { status: "Didn't answer", bad: true })]));
    await page.getByRole("button", { name: "Links", exact: true }).click();
    const panel = page.getByRole("complementary", { name: "Links" });
    await expect(panel.getByRole("button", { name: "first" })).toHaveAttribute("aria-current", "true");
    await expect(panel.getByRole("alert")).toHaveText("Didn't answer");
    await panel.getByRole("button", { name: "second" }).click();
    expect(await used(page)).toEqual([{ kind: "panelOpened", panel: 9 }, { kind: "call", function: 7, args: [2] }]);
    await change(page, { do: "panelOpen", panel: 9, open: false });
    await expect(panel).toHaveCount(0);
    await change(page, { do: "panelGone", panel: 9 });
    await expect(page.getByRole("button", { name: "Links", exact: true })).toHaveCount(0);
  });

  test("a link that doesn't play says so in the player, with the panel to pick another", async ({ page }) => {
    await open(page, "playing");
    await change(page, links([item("first")]));
    await page.evaluate(() => window.__mock.setState({ state: "error", time: 0, length: 0, hasVideo: false, linkFailed: "Couldn't connect to cdn.example" }));
    await expect(page.getByRole("heading", { name: "This link didn't play" })).toBeVisible();
    await expect(page.getByText("Couldn't connect to cdn.example.")).toBeVisible();
    await page.getByRole("button", { name: "Other links" }).click();
    await expect(page.getByRole("complementary", { name: "Links" })).toBeVisible();
    // The next one is tried in the same place.
    await page.evaluate(() => window.__mock.setState({ linkTrying: true }));
    await expect(page.getByRole("heading", { name: "This link didn't play" })).toHaveCount(0);
    await page.evaluate(() => window.__mock.setState({ state: "playing", hasVideo: true, linkFailed: null, linkTrying: false }));
    await expect(page.getByRole("button", { name: "Pause" })).toBeVisible();
  });
});
