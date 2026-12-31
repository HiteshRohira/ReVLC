import AxeBuilder from "@axe-core/playwright";
import type { Page } from "@playwright/test";
import { test, expect } from "./fixtures";
import { SCREENS } from "./screens";

// axe-core's WCAG 2.1 A and AA rules on each main screen. Colour contrast
// is checked on its own below, across every screen at once.
const axe = (page: Page) => new AxeBuilder({ page }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa"]);
const summary = (violations: { id: string; nodes: { target: unknown[] }[] }[]) =>
  violations.map((v) => `${v.id}: ${v.nodes.slice(0, 3).map((n) => n.target.join(" ")).join(", ")}`);

// Open problems, by screen: checked on their own as known bugs, so the
// rest of the screen is still checked.
const KNOWN: Record<string, { rule: string; bug: string }> = {};

for (const [name, show] of Object.entries(SCREENS)) {
  test(`${name}: no accessibility problems`, async ({ page }) => {
    await show(page);
    const known = KNOWN[name] ? [KNOWN[name].rule] : [];
    const { violations } = await axe(page).disableRules(["color-contrast", ...known]).analyze();
    expect(summary(violations)).toEqual([]);
  });
}

for (const [name, { rule, bug }] of Object.entries(KNOWN)) {
  test(`${name}: ${rule}`, async ({ page }) => {
    test.fail(true, bug);
    await SCREENS[name](page);
    const { violations } = await axe(page).withRules([rule]).analyze();
    expect(summary(violations)).toEqual([]);
  });
}

test("the player's menus and the effects panel: no accessibility problems", async ({ page }) => {
  await SCREENS.player(page);
  const problems = async () => summary((await axe(page).analyze()).violations);
  const openMenu = async (name: string) => {
    // Wake the auto-hiding controls before clicking, since axe runs can exceed 2.5 s on busy machines.
    const button = page.getByRole("button", { name, exact: true });
    const box = (await button.boundingBox())!;
    await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
    await button.click();
  };
  for (const name of ["Settings", "Subtitles"]) {
    await openMenu(name);
    expect(await problems(), name).toEqual([]);
    if (name === "Settings") {
      await page.getByRole("button", { name: /^More/ }).click();
      expect(await problems(), "Settings › More").toEqual([]);
      await page.keyboard.press("Escape");
    }
    await page.keyboard.press("Escape");
  }
  // Active states on Settings root (Stop recording + More active summary) and inside More.
  await page.evaluate(() => {
    window.__mock.setState({ loopA: 10_000, loopB: 25_000 });
    void window.__mock.emit("record://state", { on: true, since: Date.now() - 5000 });
    void window.__mock.emit("player://effects", {
      equalizer: { enabled: true, preset: 0, preamp: 12, bands: Array(10).fill(0) },
      stereo: "stereo",
      adjust: { enabled: false, brightness: 1, contrast: 1, hue: 0, saturation: 1, gamma: 1 },
      logo: { enabled: false, file: "", position: 6, opacity: 255 },
      marquee: { enabled: false, text: "", position: 5, size: 0, color: 0xffffff, opacity: 255, timeout: 0 },
      zoom: 0,
      teletextTransparent: true,
      transform: "none",
      filters: {},
    });
  });
  await openMenu("Settings");
  const menuProblems = async () => summary((await axe(page).include('[role="dialog"]').analyze()).violations);
  expect(await menuProblems(), "Settings (active)").toEqual([]);
  await page.getByRole("button", { name: /^More/ }).click();
  expect(await menuProblems(), "Settings › More (active)").toEqual([]);
  await page.keyboard.press("Escape");
  await page.keyboard.press("Escape");
  await page.evaluate(() => window.__mock.emit("record://state", { on: false, since: null }));
  await page.evaluate(() => window.__mock.emit("menu://action", "effects"));
  for (const name of ["Equaliser", "Colour", "Overlays"]) {
    await page.getByRole("tab", { name }).click();
    expect(await problems(), name).toEqual([]);
  }
});

// With each accent: text on the accent (buttons, the selected item) changes.
for (const accent of ["white", "orange"]) {
  test(`text has enough contrast everywhere, ${accent} accent`, async ({ page }) => {
    await page.addInitScript((id) => localStorage.setItem("revlc.accent", id), accent);
    const found: string[] = [];
    for (const [name, show] of Object.entries(SCREENS)) {
      await show(page);
      const { violations } = await axe(page).withRules(["color-contrast"]).analyze();
      found.push(...summary(violations).map((v) => `${name}: ${v}`));
    }
    expect(found).toEqual([]);
  });
}
