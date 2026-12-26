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
    await expect(page.getByRole("heading", { name: "VLC extensions" })).toBeVisible();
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
    for (const title of ["Now Playing", "Note Timestamp", "Wikipedia Lookup"]) await expect(page.getByRole("switch", { name: `Allow ${title}` })).toBeVisible();
    await expect(page.getByText("broken.lua:3: unexpected symbol")).toBeVisible();
    await expect(page.getByText("Now Playing is on")).toBeVisible();
  });

  test("allowing asks first, and Cancel allows nothing", async ({ page }) => {
    await page.getByRole("switch", { name: "Allow Wikipedia Lookup" }).click();
    const ask = page.getByRole("alertdialog", { name: "Allow Wikipedia Lookup?" });
    await expect(ask).toContainText("runs with your permissions");
    await ask.getByRole("button", { name: "Cancel" }).click();
    await expect(ask).toHaveCount(0);
    expect(await calls(page, "extension_allow")).toEqual([]);
  });

  test("confirming allows it, and it can then be turned on", async ({ page }) => {
    await page.getByRole("switch", { name: "Allow Wikipedia Lookup" }).click();
    await page.getByRole("button", { name: "Allow Wikipedia Lookup" }).click();
    expect(await calls(page, "extension_allow")).toEqual([{ name: "wikipedia_lookup.lua", allowed: true, hash: "hash-wikipedia_lookup.lua" }]);
    await expect(page.getByRole("switch", { name: "Allow Wikipedia Lookup" })).toHaveAttribute("aria-checked", "true");
    const row = page.locator(".ext", { hasText: "Wikipedia Lookup" });
    await row.getByRole("button", { name: "Turn on" }).click();
    expect(await calls(page, "extension_set_active")).toEqual([{ name: "wikipedia_lookup.lua", active: true }]);
    await expect(row.getByText("On", { exact: true })).toBeVisible();
  });

  test("allowing sends the version the user was shown, though the list reloads meanwhile", async ({ page }) => {
    await page.getByRole("switch", { name: "Allow Wikipedia Lookup" }).click();
    await page.evaluate(() => window.__mock.setExtension("wikipedia_lookup.lua", { hash: "hash-changed" }));
    await expect.poll(() => calls(page, "extensions_list").then((c) => c.length)).toBeGreaterThan(1);
    await page.getByRole("button", { name: "Allow Wikipedia Lookup" }).click();
    expect(await calls(page, "extension_allow")).toEqual([{ name: "wikipedia_lookup.lua", allowed: true, hash: "hash-wikipedia_lookup.lua" }]);
  });

  test("one that is on can be turned off after its file changed", async ({ page }) => {
    await page.evaluate(() => window.__mock.setExtension("now_playing.lua", { allowed: false, changed: true }));
    const row = page.locator(".ext", { hasText: "Now Playing" });
    await expect(row.getByText("Changed since you allowed it")).toBeVisible();
    await row.getByRole("button", { name: "Turn off" }).click();
    expect(await calls(page, "extension_set_active")).toEqual([{ name: "now_playing.lua", active: false }]);
  });

  test("disallowing needs no confirmation", async ({ page }) => {
    await page.getByRole("switch", { name: "Allow Now Playing" }).click();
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
