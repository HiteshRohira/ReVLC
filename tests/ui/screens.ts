import { expect, type Page } from "@playwright/test";
import { open } from "./fixtures";

/** The screens the accessibility and screenshot tests look at. */
export const SCREENS: Record<string, (page: Page) => Promise<void>> = {
  welcome: (page) => open(page, "home", { onboarded: false }),
  home: async (page) => {
    await open(page, "home");
    await expect(page.getByRole("heading", { name: "Continue watching" })).toBeVisible();
  },
  player: async (page) => {
    await open(page, "playing");
    await expect(page.getByRole("button", { name: "Pause" })).toBeVisible();
  },
  "media information": async (page) => {
    await SCREENS.player(page);
    // The controls hide after 2.5 s of a still mouse, and a click's retries
    // don't move it: on a busy machine, wake them with a real move first.
    const settings = page.getByRole("button", { name: "Settings" });
    const box = (await settings.boundingBox())!;
    await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
    await settings.click();
    await page.getByRole("button", { name: /^More/ }).click();
    await page.getByRole("button", { name: /^Media information/ }).click();
    await expect(page.getByRole("dialog", { name: "Media information" })).toBeVisible();
  },
  "subtitle search": async (page) => {
    await SCREENS.player(page);
    await page.keyboard.press("Shift+V");
    await expect(page.getByRole("listitem").filter({ hasText: "Exact match" })).toBeVisible();
  },
  "shortcut list": async (page) => {
    await SCREENS.player(page);
    await page.keyboard.press("?");
    await expect(page.getByRole("dialog", { name: "Keyboard shortcuts" })).toBeVisible();
  },
  "advanced settings": async (page) => {
    await SCREENS.settings(page);
    await page.getByRole("button", { name: "Advanced", exact: true }).click();
    await page.getByRole("searchbox", { name: "Search advanced settings" }).fill("a");
    await page.getByRole("spinbutton", { name: "Audio gain" }).focus();
  },
  settings: async (page) => {
    await open(page, "home", { settings: true });
    await expect(page.getByRole("button", { name: "General" }).first()).toBeVisible();
  },
};
