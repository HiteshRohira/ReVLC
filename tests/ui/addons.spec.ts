import AxeBuilder from "@axe-core/playwright";
import type { Page } from "@playwright/test";
import { test, expect, open, calls } from "./fixtures";

test.describe("Add-ons sidebar page", () => {
  test.beforeEach(async ({ page }) => {
    await open(page, "home");
    const nav = page.locator("aside");
    await nav.getByRole("button", { name: /^Add-ons/ }).click();
    await expect(page.getByRole("heading", { level: 1, name: "Add-ons", exact: true })).toBeVisible();
  });

  const yours = (page: Page, title: string) => page.locator(".ext", { hasText: title });
  const more = (page: Page, title: string) => page.locator(".item", { hasText: title });
  const choose = async (page: Page, title: string, what: string) => {
    await page.getByRole("button", { name: `More for ${title}` }).click();
    await page.getByRole("menuitem", { name: what }).click();
  };

  test("lists the user's add-ons, then the others, and search looks in both", async ({ page }) => {
    for (const title of ["Discover", "Now Playing", "Wikipedia Lookup"]) await expect(yours(page, title)).toBeVisible();
    for (const title of ["Trakt Sync", "Watch Party", "Discord Rich Presence", "Torrent Downloader"]) await expect(more(page, title)).toBeVisible();
    await expect(page.getByText("broken.lua:3: unexpected symbol")).toBeVisible();
    await page.getByRole("button", { name: /^Messages/ }).click();
    await expect(page.getByText("Now Playing is on")).toBeVisible();

    const search = page.getByRole("searchbox", { name: "Search add-ons" });
    await search.fill("disco");
    await expect(yours(page, "Discover")).toBeVisible();
    await expect(more(page, "Discord")).toBeVisible();
    await expect(page.locator(".ext, .item")).toHaveCount(2);
    await search.fill("nothing like it");
    await expect(page.getByText("No add-ons match “nothing like it”.")).toBeVisible();
  });

  test("getting one says what it does first, then turns it on and says what's left to set up", async ({ page }) => {
    await page.getByRole("button", { name: "Get Trakt Sync" }).click();
    const ask = page.getByRole("alertdialog", { name: "Get Trakt Sync?" });
    await expect(ask).toContainText("Made by ReVLC");
    await expect(ask.getByRole("listitem")).toHaveText(["Sees what you play and how far you got", "Connects to trakt.tv", "Reads and updates your watch history"]);
    // Nothing is installed until it's agreed to.
    await ask.getByRole("button", { name: "Cancel" }).click();
    expect(await calls(page, "extension_install_bundled")).toEqual([]);

    await page.getByRole("button", { name: "Get Trakt Sync" }).click();
    await ask.getByRole("button", { name: "Get and turn on" }).click();
    await expect(page.getByRole("switch", { name: "Trakt Sync" })).toHaveAttribute("aria-checked", "true");
    expect(await calls(page, "extension_install_bundled")).toEqual([{ id: "trakt-sync" }]);
    expect(await calls(page, "extension_allow")).toEqual([{ name: "trakt-sync.lua", allowed: true, hash: "hash-trakt-sync.lua" }]);
    expect(await calls(page, "extension_set_active")).toEqual([{ name: "trakt-sync.lua", active: true }]);
    await expect(more(page, "Trakt Sync")).toHaveCount(0);

    await expect(yours(page, "Trakt Sync")).toContainText("One more step: sign in to Trakt to start syncing.");
    await page.evaluate(() => window.__mock.emit("extensions://shown", { extension: "trakt-sync.lua", window: "main", rev: 1, do: "page", page: 1, title: "Trakt", icon: "tv" }));
    await page.getByRole("button", { name: "Set up Trakt Sync" }).click();
    await expect(page.getByRole("heading", { level: 1, name: "Trakt", exact: true })).toBeVisible();
    // Signed in: nothing is left to do.
    await page.evaluate(() => window.__mock.setExtension("trakt-sync.lua", { setup: null }));
    await page.locator("aside").getByRole("button", { name: /^Add-ons/ }).click();
    await expect(yours(page, "Trakt Sync")).toBeVisible();
    await expect(page.getByText("One more step")).toHaveCount(0);
  });

  test("another file by a built-in add-on's name isn't said to be ReVLC's", async ({ page }) => {
    await page.getByRole("button", { name: "Install it…" }).click();
    await page.getByRole("textbox", { name: "Add-on URL" }).fill("https://example.org/trakt-sync.lua");
    await page.getByRole("button", { name: "Install", exact: true }).click();
    await page.getByRole("alertdialog").getByRole("button", { name: "Cancel" }).click();
    await page.evaluate(() => window.__mock.setExtension("trakt-sync.lua", { hash: "another" }));
    await page.getByRole("switch", { name: "trakt sync" }).click();
    const ask = page.getByRole("alertdialog");
    await expect(ask).toContainText("Not from ReVLC");
    await expect(ask.getByRole("listitem")).toHaveCount(0);
  });

  test("Install it… installs one from an address, then asks whether to trust it", async ({ page }) => {
    await page.getByRole("button", { name: "Install it…" }).click();
    await page.getByRole("textbox", { name: "Add-on URL" }).fill("https://example.org/addons/my-custom.lua");
    await page.getByRole("button", { name: "Install", exact: true }).click();

    expect(await calls(page, "extension_install_url")).toEqual([{ url: "https://example.org/addons/my-custom.lua" }]);
    const ask = page.getByRole("alertdialog", { name: "Turn on my custom?" });
    await expect(ask).toContainText("Not from ReVLC · my-custom.lua");
    await ask.getByRole("button", { name: "Cancel" }).click();
    await expect(page.getByRole("switch", { name: "my custom" })).toHaveAttribute("aria-checked", "false");
    expect(await calls(page, "extension_allow")).toEqual([]);
  });

  test("one switch asks for trust only when it has to, and the menu uninstalls", async ({ page }) => {
    await page.getByRole("switch", { name: "Wikipedia Lookup" }).click();
    const ask = page.getByRole("alertdialog", { name: "Turn on Wikipedia Lookup?" });
    await expect(ask).toBeVisible();
    expect(await calls(page, "extension_allow")).toEqual([]);
    await ask.getByRole("button", { name: "Turn on" }).click();
    await expect(page.getByRole("switch", { name: "Wikipedia Lookup" })).toHaveAttribute("aria-checked", "true");
    expect(await calls(page, "extension_allow")).toEqual([{ name: "wikipedia_lookup.lua", allowed: true, hash: "hash-wikipedia_lookup.lua" }]);

    // Discover is allowed already, so nothing is asked.
    await page.getByRole("switch", { name: "Discover" }).click();
    await expect(page.getByRole("alertdialog")).toHaveCount(0);
    await expect.poll(() => calls(page, "extension_set_active")).toEqual([
      { name: "wikipedia_lookup.lua", active: true },
      { name: "discover.lua", active: true },
    ]);

    // Uninstalling asks first; Escape answers no.
    const remove = page.getByRole("alertdialog", { name: "Uninstall Wikipedia Lookup?" });
    await choose(page, "Wikipedia Lookup", "Uninstall…");
    await expect(remove).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(remove).toHaveCount(0);
    expect(await calls(page, "extension_uninstall")).toEqual([]);
    await choose(page, "Wikipedia Lookup", "Uninstall…");
    await remove.getByRole("button", { name: "Uninstall" }).click();
    expect(await calls(page, "extension_uninstall")).toEqual([{ name: "wikipedia_lookup.lua" }]);
    await expect(yours(page, "Wikipedia Lookup")).toHaveCount(0);
  });

  test("a run-once add-on that isn't allowed asks before it runs", async ({ page }) => {
    await page.evaluate(() => window.__mock.setExtension("note_timestamp.lua", { allowed: false, changed: true }));
    await page.getByRole("button", { name: "Run Note Timestamp" }).click();
    const ask = page.getByRole("alertdialog", { name: "Run Note Timestamp?" });
    await expect(ask).toContainText("changed since you last allowed it");
    expect(await calls(page, "extension_trigger")).toEqual([]);
    await ask.getByRole("button", { name: "Run" }).click();
    expect(await calls(page, "extension_allow")).toEqual([{ name: "note_timestamp.lua", allowed: true, hash: "hash-note_timestamp.lua" }]);
    await expect.poll(() => calls(page, "extension_trigger")).toEqual([{ name: "note_timestamp.lua" }]);
  });

  test("nothing is cut off or overlaps in the smallest window", async ({ page }) => {
    await page.setViewportSize({ width: 720, height: 450 });
    for (const row of await page.locator(".ext").all()) {
      const info = (await row.locator(".info").boundingBox())!;
      const controls = (await row.locator(".ctl").boundingBox())!;
      expect(info.width).toBeGreaterThan(200);
      expect(info.x + info.width).toBeLessThanOrEqual(controls.x);
      expect(controls.x + controls.width).toBeLessThanOrEqual(720);
    }
    // The question fits, buttons and all.
    await page.getByRole("button", { name: "Get Watch Party" }).click();
    const buttons = (await page.getByRole("alertdialog").getByRole("button", { name: "Get and turn on" }).boundingBox())!;
    expect(buttons.y + buttons.height).toBeLessThanOrEqual(450);
  });

  for (const accent of ["white", "orange"]) {
    test(`no accessibility problems, ${accent} accent`, async ({ page }) => {
      await page.addInitScript((id) => localStorage.setItem("revlc.accent", id), accent);
      await page.reload();
      await page.locator("aside").getByRole("button", { name: /^Add-ons/ }).click();
      const check = async (where: string, part = "body") => {
        const { violations } = await new AxeBuilder({ page }).include(part).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa"]).analyze();
        expect(violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.target.join(" ")).join(", ")}`), where).toEqual([]);
      };
      await page.evaluate(() => {
        window.__mock.setExtension("now_playing.lua", { allowed: false, changed: true, error: "now_playing.lua:4: oh no" });
        window.__mock.setExtension("discover.lua", { active: true, setup: "choose a source" });
      });
      await expect(page.getByText("One more step")).toBeVisible();
      await page.getByRole("button", { name: "Install it…" }).click();
      await page.getByRole("button", { name: /^Messages/ }).click();
      await check("the list");
      await page.getByRole("button", { name: "More for Now Playing" }).click();
      await check("the menu");
      await page.getByRole("menuitem", { name: "Uninstall…" }).click();
      await check("asking to uninstall", "[role=alertdialog]");
      await page.keyboard.press("Escape");
      await page.getByRole("button", { name: "Get Trakt Sync" }).click();
      await check("asking to trust", "[role=alertdialog]");
    });
  }
});
