import AxeBuilder from "@axe-core/playwright";
import { test, expect, open, calls } from "./fixtures";

test.describe("Add-ons sidebar page", () => {
  test.beforeEach(async ({ page }) => {
    await open(page, "home");
    const nav = page.locator("aside");
    await nav.getByRole("button", { name: /^Add-ons/ }).click();
    await expect(page.getByRole("heading", { level: 1, name: "Add-ons", exact: true })).toBeVisible();
  });

  test("Explore lists all 4 catalog add-ons and filters by category and search", async ({ page }) => {
    for (const title of ["Trakt Sync", "Watch Party", "Discord Rich Presence", "Torrent Downloader"]) {
      await expect(page.getByRole("heading", { level: 3, name: title })).toBeVisible();
    }

    await page.getByRole("button", { name: "Social", exact: true }).click();
    await expect(page.getByRole("heading", { level: 3, name: "Watch Party" })).toBeVisible();
    await expect(page.getByRole("heading", { level: 3, name: "Discord Rich Presence" })).toBeVisible();
    await expect(page.getByRole("heading", { level: 3, name: "Trakt Sync" })).toHaveCount(0);

    await page.getByRole("button", { name: "Downloads", exact: true }).click();
    await expect(page.getByRole("heading", { level: 3, name: "Torrent Downloader" })).toBeVisible();
    await expect(page.getByRole("heading", { level: 3, name: "Trakt Sync" })).toHaveCount(0);

    await page.getByRole("button", { name: "All", exact: true }).click();
    await page.getByRole("searchbox", { name: "Search add-ons" }).fill("discord");
    await expect(page.getByRole("heading", { level: 3, name: "Discord Rich Presence" })).toBeVisible();
    await expect(page.getByRole("heading", { level: 3, name: "Trakt Sync" })).toHaveCount(0);
  });

  test("installing a catalog add-on prompts trust confirmation and can allow and turn on", async ({ page }) => {
    const card = page.locator("article.card", { hasText: "Trakt Sync" });
    await card.getByRole("button", { name: "Install" }).click();
    expect(await calls(page, "extension_install_bundled")).toEqual([{ id: "trakt-sync" }]);

    // After install, an inline trust prompt appears with Allow & Turn on.
    const confirm = card.getByRole("alertdialog", { name: "Allow Trakt Sync?" });
    await expect(confirm).toBeVisible();
    await confirm.getByRole("button", { name: "Allow & Turn on" }).click();

    expect(await calls(page, "extension_allow")).toEqual([{ name: "trakt-sync.lua", allowed: true, hash: "hash-trakt-sync.lua" }]);
    expect(await calls(page, "extension_set_active")).toEqual([{ name: "trakt-sync.lua", active: true }]);
    await expect(card.getByRole("switch", { name: "Trakt Sync" })).toHaveAttribute("aria-checked", "true");
  });

  test("Install… bar installs a custom add-on from a .lua URL", async ({ page }) => {
    await page.getByRole("button", { name: "Install…" }).click();
    const urlInput = page.getByRole("textbox", { name: "Add-on URL" });
    await urlInput.fill("https://example.org/addons/my-custom.lua");
    await page.getByRole("button", { name: "Install URL" }).click();

    expect(await calls(page, "extension_install_url")).toEqual([{ url: "https://example.org/addons/my-custom.lua" }]);
    await expect(page.getByRole("tab", { name: /^Installed/ })).toHaveAttribute("aria-selected", "true");
    await expect(page.getByText("my-custom.lua", { exact: true })).toBeVisible();
    await expect(page.getByRole("alertdialog", { name: /Allow my custom\?/i })).toBeVisible();
  });

  test("Installed tab shows Discover and other add-ons with one switch, Uninstall, Failed files and Messages", async ({ page }) => {
    await page.getByRole("tab", { name: /^Installed/ }).click();

    // Discover is listed alongside existing extensions.
    await expect(page.locator(".ext", { hasText: "Discover" })).toBeVisible();
    await expect(page.locator(".ext", { hasText: "Now Playing" })).toBeVisible();
    await expect(page.locator(".ext", { hasText: "Wikipedia Lookup" })).toBeVisible();

    // Failed files section is visible.
    await expect(page.getByText("broken.lua:3: unexpected symbol")).toBeVisible();

    // Collapsible Messages viewer opens on click.
    await page.getByRole("button", { name: /^Messages/ }).click();
    await expect(page.getByText("Now Playing is on")).toBeVisible();

    // One switch: turning on Wikipedia Lookup asks to trust it first.
    await page.getByRole("switch", { name: "Wikipedia Lookup" }).click();
    const ask = page.getByRole("alertdialog", { name: "Allow Wikipedia Lookup?" });
    await expect(ask).toBeVisible();
    expect(await calls(page, "extension_allow")).toEqual([]);
    await ask.getByRole("button", { name: "Allow & Turn on" }).click();
    expect(await calls(page, "extension_allow")).toEqual([{ name: "wikipedia_lookup.lua", allowed: true, hash: "hash-wikipedia_lookup.lua" }]);
    await expect(page.getByRole("switch", { name: "Wikipedia Lookup" })).toHaveAttribute("aria-checked", "true");

    // Discover is allowed already, so nothing is asked.
    await page.getByRole("switch", { name: "Discover" }).click();
    await expect(page.getByRole("alertdialog")).toHaveCount(0);
    expect(await calls(page, "extension_set_active")).toEqual([
      { name: "wikipedia_lookup.lua", active: true },
      { name: "discover.lua", active: true },
    ]);

    // Uninstalling asks first; Escape answers no.
    const remove = page.getByRole("alertdialog", { name: "Uninstall Wikipedia Lookup?" });
    await page.getByRole("button", { name: "Uninstall Wikipedia Lookup" }).click();
    await expect(remove).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(remove).toHaveCount(0);
    expect(await calls(page, "extension_uninstall")).toEqual([]);
    await page.getByRole("button", { name: "Uninstall Wikipedia Lookup" }).click();
    await remove.getByRole("button", { name: "Uninstall" }).click();
    expect(await calls(page, "extension_uninstall")).toEqual([{ name: "wikipedia_lookup.lua" }]);
    await expect(page.locator(".ext", { hasText: "Wikipedia Lookup" })).toHaveCount(0);
  });

  test("a run-once add-on that isn't allowed asks before it runs", async ({ page }) => {
    await page.evaluate(() => window.__mock.setExtension("note_timestamp.lua", { allowed: false, changed: true }));
    await page.getByRole("tab", { name: /^Installed/ }).click();
    await page.getByRole("button", { name: "Run Note Timestamp" }).click();
    const ask = page.getByRole("alertdialog", { name: "Allow Note Timestamp?" });
    await expect(ask).toContainText("changed since you last allowed it");
    expect(await calls(page, "extension_trigger")).toEqual([]);
    await ask.getByRole("button", { name: "Allow & Run" }).click();
    expect(await calls(page, "extension_allow")).toEqual([{ name: "note_timestamp.lua", allowed: true, hash: "hash-note_timestamp.lua" }]);
    await expect.poll(() => calls(page, "extension_trigger")).toEqual([{ name: "note_timestamp.lua" }]);
  });

  test("nothing is cut off or overlaps in the smallest window", async ({ page }) => {
    await page.setViewportSize({ width: 720, height: 450 });
    await page.getByRole("tab", { name: /^Installed/ }).click();
    const reload = (await page.getByRole("button", { name: "Reload add-ons" }).boundingBox())!;
    expect(reload.x + reload.width).toBeLessThanOrEqual(720);
    for (const row of await page.locator(".ext").all()) {
      const info = (await row.locator(".info").boundingBox())!;
      const controls = (await row.locator(".ctl").boundingBox())!;
      expect(info.width).toBeGreaterThan(200);
      expect(info.x + info.width).toBeLessThanOrEqual(controls.x);
    }
  });

  for (const accent of ["white", "orange"]) {
    test(`no accessibility problems, ${accent} accent`, async ({ page }) => {
      await page.addInitScript((id) => localStorage.setItem("revlc.accent", id), accent);
      await page.reload();
      await page.locator("aside").getByRole("button", { name: /^Add-ons/ }).click();
      const check = async (where: string) => {
        const { violations } = await new AxeBuilder({ page }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa"]).analyze();
        expect(violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.target.join(" ")).join(", ")}`), where).toEqual([]);
      };
      await expect(page.locator("article.card")).toHaveCount(4);
      await check("Explore");
      await page.locator("article.card", { hasText: "Trakt Sync" }).getByRole("button", { name: "Install" }).click();
      await expect(page.getByRole("alertdialog")).toBeVisible();
      await check("asking to trust");
      await page.evaluate(() => window.__mock.setExtension("now_playing.lua", { allowed: false, changed: true, error: "now_playing.lua:4: oh no" }));
      await page.getByRole("tab", { name: /^Installed/ }).click();
      await page.getByRole("button", { name: "Uninstall Now Playing" }).click();
      await page.getByRole("button", { name: "Install…" }).click();
      await check("Installed");
    });
  }
});
