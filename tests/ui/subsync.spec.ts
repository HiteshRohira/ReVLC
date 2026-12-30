import AxeBuilder from "@axe-core/playwright";
import type { Page } from "@playwright/test";
import { test, expect, open, calls } from "./fixtures";

const lastCall = async (page: Page, cmd: string) => (await calls(page, cmd)).at(-1);
const bar = (page: Page) => page.getByRole("region", { name: "Tap to sync subtitles" });

test.beforeEach(async ({ page }) => {
  await open(page, "playing");
  await expect(page.getByRole("button", { name: "Pause" })).toBeVisible();
});

test("opens from the Subtitles menu and closes via the close button", async ({ page }) => {
  await page.locator(".player").getByRole("button", { name: "Subtitles", exact: true }).click();
  const menu = page.getByRole("menu", { name: "Subtitles" });
  await expect(menu).toBeVisible();
  await menu.getByRole("button", { name: /^Tap to sync/ }).click();

  await expect(menu).toHaveCount(0);
  const syncBar = bar(page);
  await expect(syncBar).toBeVisible();
  await expect(syncBar.getByRole("button", { name: /Heard speech/ })).toBeVisible();
  await expect(syncBar.getByRole("button", { name: /Saw subtitle/ })).toBeVisible();
  await expect(syncBar).toContainText("0.00 s");

  await syncBar.getByRole("button", { name: "Close subtitle sync" }).click();
  await expect(syncBar).toHaveCount(0);
});

test("Heard-first then Saw-second shifts subtitle delay earlier", async ({ page }) => {
  await page.keyboard.press("Shift+H");
  const syncBar = bar(page);
  await expect(syncBar).toBeVisible();

  const second = syncBar.getByRole("button", { name: /Saw subtitle/ });
  const before = await second.boundingBox();
  await syncBar.getByRole("button", { name: /Heard speech/ }).click();
  await expect(syncBar.getByRole("button", { name: /Heard speech/ })).toHaveAttribute("aria-pressed", "true");
  await expect(syncBar.getByRole("button", { name: "Cancel" })).toBeVisible();
  // The button to tap next hasn't moved from under the pointer.
  expect(await second.boundingBox()).toEqual(before);
  await expect(syncBar.getByRole("status")).toContainText("Heard speech marked");

  // Subtitle arrives 1.50 s after the spoken line -> shift 1.50 s earlier (-1500 ms).
  await page.evaluate(() => window.__mock.setState({ time: 13_500 }));
  await syncBar.getByRole("button", { name: /Saw subtitle/ }).click();

  await expect.poll(() => lastCall(page, "set_subtitle_delay")).toEqual({ ms: -1500 });
  await expect(syncBar.getByRole("status")).toHaveText("Subtitles moved 1.50 s earlier");
  await expect(syncBar).toContainText("-1.50 s");

  // Then a last adjustment by ear.
  await syncBar.getByRole("button", { name: "0.1 s earlier" }).click();
  await syncBar.getByRole("button", { name: "0.1 s earlier" }).click();
  await syncBar.getByRole("button", { name: "0.1 s later" }).click();
  await expect.poll(async () => (await calls(page, "set_subtitle_delay")).map((c) => (c as { ms: number }).ms)).toEqual([-1500, -1600, -1700, -1600]);
  await expect(syncBar.getByRole("status")).toHaveText("Subtitles moved 1.60 s earlier");
  await syncBar.getByRole("button", { name: "Tap again" }).click();
  await expect(syncBar.getByRole("button", { name: /Heard speech/ })).toHaveAttribute("aria-pressed", "false");
  // A key marks the next line without that.
  await page.keyboard.press("1");
  await page.evaluate(() => window.__mock.setState({ time: 14_500 }));
  await page.keyboard.press("2");
  await expect(syncBar.getByRole("status")).toHaveText("Subtitles moved 1.00 s earlier");
  await page.keyboard.press("1");
  await expect(syncBar.getByRole("button", { name: /Heard speech/ })).toHaveAttribute("aria-pressed", "true");
  await page.keyboard.press("Escape");
});

test("Saw-first then Heard-second shifts subtitle delay later via 1 and 2 keys without seeking", async ({ page }) => {
  await page.keyboard.press("Shift+H");
  const syncBar = bar(page);
  await expect(syncBar).toBeVisible();

  await page.keyboard.press("2");
  await expect(syncBar.getByRole("button", { name: /Saw subtitle/ })).toHaveAttribute("aria-pressed", "true");
  await expect(syncBar.getByRole("status")).toContainText("Saw subtitle marked");

  // Spoken line arrives 2.25 s after the subtitle -> shift 2.25 s later (+2250 ms).
  await page.evaluate(() => window.__mock.setState({ time: 14_250 }));
  await page.keyboard.press("1");

  await expect.poll(() => lastCall(page, "set_subtitle_delay")).toEqual({ ms: 2250 });
  await expect(syncBar.getByRole("status")).toHaveText("Subtitles moved 2.25 s later");
  await expect(syncBar).toContainText("+2.25 s");
  await syncBar.getByRole("button", { name: "Done" }).click();
  await expect(syncBar).toHaveCount(0);
  // Number keys 1 and 2 were consumed by SubSync, not percentage seek.
  expect(await calls(page, "seek")).toEqual([]);
});

test("uses high-precision wall-clock timing during continuous playback with H and S keys", async ({ page }) => {
  await page.keyboard.press("Shift+H");
  const syncBar = bar(page);
  await expect(syncBar).toBeVisible();

  await page.keyboard.press("h");
  await expect(syncBar.getByRole("button", { name: /Heard speech/ })).toHaveAttribute("aria-pressed", "true");
  await page.waitForTimeout(300);
  await page.keyboard.press("s");

  await expect.poll(async () => (await calls(page, "set_subtitle_delay")).length).toBe(1);
  const { ms } = (await lastCall(page, "set_subtitle_delay")) as { ms: number };
  expect(ms).toBeLessThanOrEqual(-150);
  expect(ms).toBeGreaterThanOrEqual(-1200);
  expect(Math.abs(ms % 10)).toBe(0);
});

test("Undo restores the previous delay and Reset sets delay to 0", async ({ page }) => {
  await page.evaluate(() => window.__mock.setState({ subtitleDelay: -500 }));
  await page.keyboard.press("Shift+H");
  const syncBar = bar(page);
  await expect(syncBar).toContainText("-0.50 s");

  await syncBar.getByRole("button", { name: /Heard speech/ }).click();
  await page.evaluate(() => window.__mock.setState({ time: 13_000 }));
  await syncBar.getByRole("button", { name: /Saw subtitle/ }).click();
  await expect.poll(() => lastCall(page, "set_subtitle_delay")).toEqual({ ms: -1500 });
  await expect(syncBar).toContainText("-1.50 s");

  await syncBar.getByRole("button", { name: "Undo" }).click();
  await expect.poll(() => lastCall(page, "set_subtitle_delay")).toEqual({ ms: -500 });
  await expect(syncBar.getByRole("status")).toHaveText("Restored delay to -0.50 s");
  await expect(syncBar.getByRole("button", { name: "Undo" })).toHaveCount(0);

  await syncBar.getByRole("button", { name: "Reset" }).click();
  await expect.poll(() => lastCall(page, "set_subtitle_delay")).toEqual({ ms: 0 });
  await expect(syncBar.getByRole("status")).toHaveText("Subtitle delay reset to 0.00 s");
  await expect(syncBar.getByRole("button", { name: "Reset" })).toHaveCount(0);
});

test("Escape cancels a pending tap first then closes the bar, while Space and Arrows still control playback", async ({ page }) => {
  await page.keyboard.press("Shift+H");
  const syncBar = bar(page);
  await expect(syncBar).toBeVisible();

  await syncBar.getByRole("button", { name: /Heard speech/ }).click();
  await expect(syncBar.getByRole("button", { name: /Heard speech/ })).toHaveAttribute("aria-pressed", "true");

  // Space and ArrowRight are never stolen by SubSync.
  await page.keyboard.press("Space");
  await expect.poll(() => calls(page, "toggle_pause")).toHaveLength(1);
  await page.keyboard.press("ArrowRight");
  await expect.poll(() => lastCall(page, "seek_by")).toEqual({ deltaMs: 5000 });

  // First Escape cancels the pending tap, leaving the bar open.
  await page.keyboard.press("Escape");
  await expect(syncBar).toBeVisible();
  await expect(syncBar.getByRole("button", { name: /Heard speech/ })).toHaveAttribute("aria-pressed", "false");
  await expect(syncBar.getByRole("button", { name: "Cancel" })).toHaveCount(0);

  // Second Escape closes the bar.
  await page.keyboard.press("Escape");
  await expect(syncBar).toHaveCount(0);
});

test("stays visible while controls auto-hide, clears pending tap on video switch, and closes on stop", async ({ page }) => {
  await page.keyboard.press("Shift+H");
  const syncBar = bar(page);
  await expect(syncBar).toBeVisible();

  // Move pointer onto the video backdrop and wait for controls to auto-hide.
  await page.mouse.move(640, 400);
  await expect(page.locator(".player.hidden")).toHaveCount(1, { timeout: 6000 });
  await expect(syncBar).toBeVisible();

  // Pending tap resets if the user switches videos.
  await syncBar.getByRole("button", { name: /Heard speech/ }).click();
  await expect(syncBar.getByRole("button", { name: /Heard speech/ })).toHaveAttribute("aria-pressed", "true");
  await page.evaluate(() =>
    window.__mock.emit("player://playlist", {
      rev: 12,
      items: [
        { uri: "/media/Big Buck Bunny.mp4", title: "Big Buck Bunny.mp4" },
        { uri: "/media/Sintel.mkv", title: "Sintel.mkv" },
      ],
      current: 1,
      repeat: "off",
      shuffle: false,
    }),
  );
  await expect(syncBar.getByRole("button", { name: /Heard speech/ })).toHaveAttribute("aria-pressed", "false");

  // Stopping playback closes the SubSync bar.
  await page.evaluate(() => window.__mock.setState({ state: "stopped", time: 0, length: 0, hasVideo: false }));
  await expect(syncBar).toHaveCount(0);
});

test("Subtitles menu delay slider widens cleanly for synced delays beyond ±5 s", async ({ page }) => {
  await page.evaluate(() => window.__mock.setState({ subtitleDelay: -12_000 }));
  await page.locator(".player").getByRole("button", { name: "Subtitles", exact: true }).click();
  const menu = page.getByRole("menu", { name: "Subtitles" });
  const slider = menu.getByRole("slider", { name: "Subtitle delay" });
  await expect(slider).toHaveAttribute("min", "-15000");
  await expect(slider).toHaveAttribute("max", "15000");
  await expect(slider).toHaveValue("-12000");
  const resetBtn = menu.getByRole("button", { name: "Reset Subtitle delay, now -12.00 s" });
  await expect(resetBtn).toHaveText("-12.00 s");
  await resetBtn.click();
  await expect.poll(() => lastCall(page, "set_subtitle_delay")).toEqual({ ms: 0 });
});

for (const accent of ["white", "orange"]) {
  test(`SubSync bar passes WCAG 2.1 AA accessibility and contrast (${accent} accent)`, async ({ page }) => {
    await page.addInitScript((id) => localStorage.setItem("revlc.accent", id), accent);
    await open(page, "playing");
    await expect(page.getByRole("button", { name: "Pause" })).toBeVisible();
    await page.keyboard.press("Shift+H");
    const syncBar = bar(page);
    await expect(syncBar).toBeVisible();

    const checkAxe = async (label: string) => {
      const { violations } = await new AxeBuilder({ page })
        .include('[aria-label="Tap to sync subtitles"]')
        .withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa"])
        .analyze();
      const summary = violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.target.join(" ")).join(", ")}`);
      expect(summary, `${accent} (${label})`).toEqual([]);
    };

    // Idle state
    await checkAxe("idle");
    // Pending state (marked + next-tap pulse button)
    await syncBar.getByRole("button", { name: /Heard speech/ }).click();
    await checkAxe("pending");
    // Synced state (the last adjustment)
    await page.evaluate(() => window.__mock.setState({ time: 13_200 }));
    await syncBar.getByRole("button", { name: /Saw subtitle/ }).click();
    await expect(syncBar.getByRole("button", { name: "Undo" })).toBeVisible();
    await checkAxe("synced");
  });
}
