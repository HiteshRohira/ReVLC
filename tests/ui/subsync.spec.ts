import AxeBuilder from "@axe-core/playwright";
import type { Page } from "@playwright/test";
import { test, expect, open, calls } from "./fixtures";

const lastCall = async (page: Page, cmd: string) => (await calls(page, cmd)).at(-1);
const bar = (page: Page) => page.getByRole("region", { name: "Tap to sync subtitles" });
const track = (page: Page, id: number) =>
  page.evaluate((id) => {
    const subtitles = [{ id: -1, name: "Disable" }, { id: 3, name: "Track 1 - [English]" }];
    window.__mock.emit("player://tracks", { audio: [], audioCurrent: -1, video: [], videoCurrent: -1, subtitles, subtitleCurrent: id, teletext: false, teletextOn: false });
  }, id);

test.beforeEach(async ({ page }) => {
  await open(page, "playing");
  await expect(page.getByRole("button", { name: "Pause" })).toBeVisible();
  await track(page, 3);
});

test("is in the Subtitles menu while subtitles are on, with the delay slider a step away", async ({ page }) => {
  await page.locator(".player").getByRole("button", { name: "Subtitles", exact: true }).click();
  const menu = page.getByRole("dialog", { name: "Subtitles" });
  await expect(bar(page).getByRole("button", { name: "Heard speech" })).toBeVisible();
  const slider = menu.getByRole("slider", { name: "Subtitle delay" });
  await expect(slider).toHaveCount(0);
  await menu.getByRole("button", { name: /^Custom delay/ }).click();
  await expect(slider).toBeVisible();
  await track(page, -1);
  await expect(bar(page)).toHaveCount(0);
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
  await expect(syncBar.getByRole("status")).toContainText("Now click Saw subtitle");

  // Subtitle arrives 1.50 s after the spoken line -> shift 1.50 s earlier (-1500 ms).
  await page.evaluate(() => window.__mock.setState({ time: 13_500 }));
  await syncBar.getByRole("button", { name: /Saw subtitle/ }).click();

  await expect.poll(() => lastCall(page, "set_subtitle_delay")).toEqual({ ms: -1500 });
  await expect(syncBar.getByRole("status")).toHaveText("Subtitles moved 1.50 s earlier");
  await page.evaluate(() => window.__mock.setState({ subtitleDelay: -1500 }));
  await expect(page.getByRole("button", { name: /^Custom delay/ })).toContainText("-1.50 s");

  // Then a last adjustment by ear.
  await syncBar.getByRole("button", { name: "0.1 s earlier" }).click();
  await syncBar.getByRole("button", { name: "0.1 s earlier" }).click();
  await syncBar.getByRole("button", { name: "0.1 s later" }).click();
  await expect.poll(async () => (await calls(page, "set_subtitle_delay")).map((c) => (c as { ms: number }).ms)).toEqual([-1500, -1600, -1700, -1600]);
  await expect(syncBar.getByRole("status")).toHaveText("Subtitles moved 1.60 s earlier");
  // The next line can be marked straight away.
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
  await expect(syncBar.getByRole("status")).toContainText("Now click Heard speech");

  // Spoken line arrives 2.25 s after the subtitle -> shift 2.25 s later (+2250 ms).
  await page.evaluate(() => window.__mock.setState({ time: 14_250 }));
  await page.keyboard.press("1");

  await expect.poll(() => lastCall(page, "set_subtitle_delay")).toEqual({ ms: 2250 });
  await expect(syncBar.getByRole("status")).toHaveText("Subtitles moved 2.25 s later");
  await page.evaluate(() => window.__mock.setState({ subtitleDelay: 2250 }));
  await expect(page.getByRole("button", { name: /^Custom delay/ })).toContainText("+2.25 s");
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

test("Undo restores the previous delay", async ({ page }) => {
  await page.evaluate(() => window.__mock.setState({ subtitleDelay: -500 }));
  await page.keyboard.press("Shift+H");
  const syncBar = bar(page);
  await syncBar.getByRole("button", { name: /Heard speech/ }).click();
  await page.evaluate(() => window.__mock.setState({ time: 13_000 }));
  await syncBar.getByRole("button", { name: /Saw subtitle/ }).click();
  await expect.poll(() => lastCall(page, "set_subtitle_delay")).toEqual({ ms: -1500 });

  await syncBar.getByRole("button", { name: "Undo" }).click();
  await expect.poll(() => lastCall(page, "set_subtitle_delay")).toEqual({ ms: -500 });
  await expect(syncBar.getByRole("status")).toHaveText("Back to -0.50 s");
  await expect(syncBar.getByRole("button", { name: "Undo" })).toHaveCount(0);
});

test("Escape cancels a pending tap first then closes the menu, while Space and the side arrows still control playback", async ({ page }) => {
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

  // First Escape cancels the pending tap, leaving the menu open.
  await page.keyboard.press("Escape");
  await expect(syncBar).toBeVisible();
  await expect(syncBar.getByRole("button", { name: /Heard speech/ })).toHaveAttribute("aria-pressed", "false");
  await expect(syncBar.getByRole("button", { name: "Cancel" })).toHaveCount(0);

  // Second Escape closes the menu.
  await page.keyboard.press("Escape");
  await expect(syncBar).toHaveCount(0);
});

test("clears a pending tap on video switch, and closes on stop", async ({ page }) => {
  await page.keyboard.press("Shift+H");
  const syncBar = bar(page);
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

  // Stopping playback closes the menu.
  await page.evaluate(() => window.__mock.setState({ state: "stopped", time: 0, length: 0, hasVideo: false }));
  await expect(syncBar).toHaveCount(0);
});

test("Subtitles menu delay slider widens cleanly for synced delays beyond ±5 s", async ({ page }) => {
  await page.evaluate(() => window.__mock.setState({ subtitleDelay: -12_000 }));
  await page.locator(".player").getByRole("button", { name: "Subtitles", exact: true }).click();
  const menu = page.getByRole("dialog", { name: "Subtitles" });
  await menu.getByRole("button", { name: /^Custom delay/ }).click();
  const slider = menu.getByRole("slider", { name: "Subtitle delay" });
  await expect(slider).toHaveAttribute("min", "-15000");
  await expect(slider).toHaveAttribute("max", "15000");
  await expect(slider).toHaveValue("-12000");
  // Dragged back, it moves evenly past where a shorter delay has a smaller range.
  const box = (await slider.boundingBox())!;
  const at = (ms: number) => box.x + 8 + ((box.width - 16) * (ms + 15_000)) / 30_000;
  await page.mouse.move(at(-12_000), box.y + box.height / 2);
  await page.mouse.down();
  for (const ms of [-8000, -5500, -4500, -3500]) {
    await page.mouse.move(at(ms), box.y + box.height / 2);
    await expect.poll(async () => Math.abs((await lastCall(page, "set_subtitle_delay") as { ms: number }).ms - ms)).toBeLessThan(300);
    await page.evaluate((ms) => window.__mock.setState({ subtitleDelay: ms }), (await lastCall(page, "set_subtitle_delay") as { ms: number }).ms);
    await expect(slider).toHaveAttribute("max", "15000");
  }
  await page.mouse.up();
  await expect(slider).toHaveAttribute("max", "5000");
  await menu.getByRole("button", { name: "Reset" }).click();
  await expect.poll(() => lastCall(page, "set_subtitle_delay")).toEqual({ ms: 0 });
});

for (const accent of ["white", "orange"]) {
  test(`Subtitle sync passes WCAG 2.1 AA accessibility and contrast (${accent} accent)`, async ({ page }) => {
    await page.addInitScript((id) => localStorage.setItem("revlc.accent", id), accent);
    await open(page, "playing");
    await expect(page.getByRole("button", { name: "Pause" })).toBeVisible();
    await track(page, 3);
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
