import { test, expect, open, calls } from "./fixtures";

test.describe("Add-ons sidebar page", () => {
  test.beforeEach(async ({ page }) => {
    await open(page, "home");
    const nav = page.locator("aside");
    await nav.getByRole("button", { name: /^Add-ons/ }).click();
    await expect(page.getByRole("heading", { level: 1, name: "Add-ons", exact: true })).toBeVisible();
  });

  test("Explore lists all 4 catalog add-ons and filters by category and search", async ({ page }) => {
    for (const title of ["Trakt Sync", "Cross-Device Sync", "Discord Rich Presence", "Torrent Downloader"]) {
      await expect(page.getByRole("heading", { level: 3, name: title })).toBeVisible();
    }

    await page.getByRole("button", { name: "Sync", exact: true }).click();
    await expect(page.getByRole("heading", { level: 3, name: "Trakt Sync" })).toBeVisible();
    await expect(page.getByRole("heading", { level: 3, name: "Cross-Device Sync" })).toBeVisible();
    await expect(page.getByRole("heading", { level: 3, name: "Discord Rich Presence" })).toHaveCount(0);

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
    await expect(card.getByText("Installed", { exact: true })).toBeVisible();
    await expect(card.getByRole("button", { name: "Turn off" })).toBeVisible();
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

  test("Installed tab shows Discover and other add-ons with Allow, Toggle, Uninstall, Failed files and Messages", async ({ page }) => {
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

    // Allow Wikipedia Lookup via switch + trust confirmation.
    await page.getByRole("switch", { name: "Allow Wikipedia Lookup" }).click();
    const ask = page.getByRole("alertdialog", { name: "Allow Wikipedia Lookup?" });
    await expect(ask).toBeVisible();
    await ask.getByRole("button", { name: "Allow Wikipedia Lookup" }).click();
    expect(await calls(page, "extension_allow")).toEqual([{ name: "wikipedia_lookup.lua", allowed: true, hash: "hash-wikipedia_lookup.lua" }]);

    // Toggle Discover on.
    const discover = page.locator(".ext", { hasText: "Discover" });
    await discover.getByRole("button", { name: "Turn on" }).click();
    expect(await calls(page, "extension_set_active")).toEqual([{ name: "discover.lua", active: true }]);

    // Two-click uninstall on Wikipedia Lookup.
    const wiki = page.locator(".ext", { hasText: "Wikipedia Lookup" });
    await wiki.getByRole("button", { name: "Uninstall Wikipedia Lookup" }).click();
    expect(await calls(page, "extension_uninstall")).toEqual([]);
    await wiki.getByRole("button", { name: "Confirm uninstall Wikipedia Lookup" }).click();
    expect(await calls(page, "extension_uninstall")).toEqual([{ name: "wikipedia_lookup.lua" }]);
    await expect(page.locator(".ext", { hasText: "Wikipedia Lookup" })).toHaveCount(0);
  });

  test("Installed tab shows Open page button when an add-on adds a sidebar page", async ({ page }) => {
    await page.evaluate(() =>
      window.__mock.emit("extensions://shown", { extension: "discover.lua", window: "main", rev: 1, do: "page", page: 1, title: "Discover", icon: "compass" }),
    );
    await page.getByRole("tab", { name: /^Installed/ }).click();
    const discover = page.locator(".ext", { hasText: "Discover" });
    await discover.getByRole("button", { name: "Open page" }).click();
    await expect(page.locator("aside").getByRole("button", { name: "Discover" })).toHaveAttribute("aria-current", "page");
  });
});
