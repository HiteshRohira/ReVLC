import type { Page } from "@playwright/test";
import { test, expect, open, calls, isMacProject } from "./fixtures";

const TABS = ["General", "Video", "Audio", "Subtitles", "Input & Codecs", "Shortcuts", "Advanced"];

test.beforeEach(async ({ page }) => {
  await open(page, "home", { settings: true });
  await expect(page.getByRole("button", { name: "General" })).toBeVisible();
});

test("every tab loads", async ({ page }) => {
  for (const tab of TABS) {
    await page.getByRole("button", { name: tab, exact: true }).click();
    await expect(page.getByText("Loading…")).toHaveCount(0);
    await expect(page.locator("main")).not.toBeEmpty();
  }
});

test("a switch saves the setting", async ({ page }) => {
  await page.getByRole("switch", { name: "Pause when minimised" }).click();
  await expect.poll(async () => (await calls(page, "settings_set")).at(-1)).toMatchObject({ settings: { pauseWhenMinimized: true } });
});

test("a failed save says so", async ({ page }) => {
  await page.evaluate(() => (window.__mock.failing.settings_set = "the disk is full"));
  await page.getByRole("switch", { name: "Pause when minimised" }).click();
  await expect(page.getByRole("alert")).toContainText("the disk is full");
});

test("a shortcut can be recorded", async ({ page }) => {
  await page.getByRole("button", { name: "Shortcuts", exact: true }).click();
  const row = page.locator(".row", { hasText: /^Mute/ });
  await row.getByRole("button").first().click();
  await expect(row.getByRole("button").first()).toHaveText("Press keys…");
  await page.keyboard.press("y");
  await expect.poll(async () => (await calls(page, "settings_set")).at(-1)).toMatchObject({ settings: { shortcuts: { mute: "Y" } } });
});

test("a menu command's shortcut can be recorded, and the menu bar has its keys back after", async ({ page }, info) => {
  const mac = isMacProject(info.project.name);
  await page.getByRole("button", { name: "Shortcuts", exact: true }).click();
  const mute = page.locator(".row", { hasText: /^Mute/ }).getByRole("button").first();
  await mute.click();
  await page.keyboard.press(mac ? "Meta+o" : "Control+o");
  await expect(mute).toHaveText(mac ? "⌘O" : "Ctrl+O");
  // Said under the shortcut, with a way back.
  await expect(page.locator(".row", { hasText: /^Mute/ }).locator("+ [role=alert]")).toContainText("was used by “Open files”");
  await page.getByRole("button", { name: "Undo" }).click();
  await expect(mute).toHaveText("M");
  await expect(mute).toBeFocused();
  await expect(page.getByRole("button", { name: "Undo" })).toHaveCount(0);
  expect((await calls(page, "settings_set")).at(-1)).toMatchObject({ settings: { shortcuts: {} } });
  // Leaving the window ends it too.
  await mute.click();
  await page.evaluate(() => window.dispatchEvent(new Event("blur")));
  await expect(mute).not.toHaveText("Press keys…");
  expect((await calls(page, "shortcut_recording")).map((c) => (c as { on: boolean }).on)).toEqual(mac ? [true, false, true, false] : []);
});

test("shortcuts are written the way this platform writes them", async ({ page }, info) => {
  await page.getByRole("button", { name: "Shortcuts", exact: true }).click();
  const text = await page.locator("main").innerText();
  if (isMacProject(info.project.name)) expect(text).toContain("⌘");
  else {
    expect(text).toContain("Ctrl+");
    expect(text).not.toContain("⌘");
  }
  // No two alike, nor ones AMD's Radeon software keeps for itself.
  const keys = (await page.locator("button.key").allInnerTexts()).filter((key) => key !== "None");
  expect(keys.length).toBeGreaterThan(40);
  expect(keys.filter((key, n) => keys.indexOf(key) !== n || /^Ctrl\+Shift\+[MS]$/.test(key))).toEqual([]);
});

test.describe("advanced", () => {
  test.beforeEach(async ({ page }) => {
    await page.getByRole("button", { name: "Advanced", exact: true }).click();
    await expect(page.getByRole("button", { name: /^Audio/ }).last()).toBeVisible();
  });
  const search = (page: Page, text: string) => page.getByRole("searchbox", { name: "Search advanced settings" }).fill(text);

  test("options are found, changed, kept in range and reset", async ({ page }) => {
    await search(page, "ratio compressor");
    const ratio = page.getByRole("spinbutton", { name: "Ratio" });
    await ratio.fill("50");
    await ratio.press("Enter");
    await expect.poll(async () => (await calls(page, "advanced_set")).at(-1)).toEqual({ name: "compressor-ratio", value: 50 });
    await expect(ratio).toHaveValue("20");
    await expect(page.getByRole("region", { name: "About this setting" })).toContainText("Range: 1 to 20");
    await expect(page.getByRole("button", { name: "Restart ReVLC" })).toBeVisible();

    await search(page, "");
    await page.getByRole("button", { name: /^Only changed/ }).click();
    await expect(page.locator(".option")).toHaveCount(1);
    await page.getByRole("button", { name: "Reset Ratio" }).click();
    await expect(page.getByText("Nothing is changed from VLC's defaults.")).toBeVisible();
  });

  test("reopening and resetting: what is still to do stays offered", async ({ page }) => {
    await search(page, "ratio compressor");
    const ratio = page.getByRole("spinbutton", { name: "Ratio" });
    await ratio.fill("5");
    await ratio.press("Enter");
    await page.getByRole("button", { name: "Reopen video" }).click();
    await expect(page.getByRole("button", { name: "Reopen video" })).toHaveCount(0);
    await ratio.fill("6");
    await ratio.press("Enter");
    await page.getByRole("button", { name: "Reset all…" }).click();
    await expect(page.getByRole("button", { name: "Reset 1 setting" })).toBeVisible();
    await page.getByRole("button", { name: "Reset Ratio" }).click();
    await expect(page.getByRole("button", { name: "Reset all…" })).toBeDisabled();
    // The open video still has the old value.
    await expect(page.getByRole("button", { name: "Reopen video" })).toBeVisible();
  });

  test("the tree opens level by level and draws only what's in view", async ({ page }) => {
    await expect(page.locator(".option")).toHaveCount(0);
    await page.getByRole("button", { name: /^Stream output/ }).click();
    await expect(page.getByText("Encoder option 0", { exact: true })).toBeVisible();
    expect(await page.locator(".option").count()).toBeLessThan(60);
    await expect(page.getByRole("button", { name: /^Stream output/ })).toHaveAttribute("aria-expanded", "true");
  });

  test("a list of modules is ticked together", async ({ page }) => {
    await search(page, "audio-filter");
    await page.getByRole("textbox", { name: "Audio filters" }).focus();
    await page.getByRole("checkbox", { name: "Dynamic range compressor" }).check();
    await page.getByRole("checkbox", { name: "Simple Karaoke filter" }).check();
    await expect(page.getByRole("textbox", { name: "Audio filters" })).toHaveValue("compressor:karaoke");
  });

  test("options ReVLC sets itself lead to its own setting, and blocked ones say why", async ({ page }) => {
    await search(page, "video output module");
    await page.getByRole("button", { name: /Video output module/ }).click();
    await expect(page.getByRole("region", { name: "About this setting" })).toContainText("so it can't be changed");
    await search(page, "network-caching");
    await page.getByRole("button", { name: "Settings › Input & Codecs" }).click();
    await expect(page.getByText("Keep web videos in memory")).toBeVisible();
  });
});
