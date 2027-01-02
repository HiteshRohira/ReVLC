import { calls, expect, open, test } from "./fixtures";
import type { Page } from "@playwright/test";

const dialog = (page: Page) => page.getByRole("dialog", { name: "Find subtitles online" });

test("opening the search looks for the file itself, and one click adds a result", async ({ page }) => {
  await open(page, "playing");
  await expect(page.getByRole("button", { name: "Pause" })).toBeVisible();
  // Nothing is asked before the user opens it.
  expect(await calls(page, "subtitle_search")).toEqual([]);
  await page.keyboard.press("Shift+V");
  const row = dialog(page).getByRole("button", { name: /Big\.Buck\.Bunny\.1080p/ });
  await expect(row).toContainText("Exact match");
  await expect(row).toContainText("Trusted");
  await expect(row).toContainText("Hearing impaired");
  await expect(row).toContainText("English · Big Buck Bunny (2008) · 22,643 downloads · rated 8.3 of 10");
  await row.click();
  await expect(dialog(page)).toBeHidden();
  await expect(page.getByText("Subtitles added")).toBeVisible();
  expect(await calls(page, "subtitle_download")).toEqual([{ uri: "/media/Big Buck Bunny.mp4", fileId: 1, language: "en" }]);

  // Opened again on the same video: the same results, without asking again.
  await page.keyboard.press("Shift+V");
  await expect(dialog(page).getByRole("button", { name: /Big\.Buck\.Bunny\.1080p/ })).toContainText("Added");
  await expect(dialog(page)).toContainText("4 left today");
  expect(await calls(page, "subtitle_search")).toHaveLength(1);
});

test("the search can be changed: title, languages, more results", async ({ page }) => {
  await open(page, "playing");
  await page.keyboard.press("Shift+V");
  const d = dialog(page);
  await expect(d.getByText("Made for exactly this file")).toBeVisible();
  await d.getByRole("textbox", { name: "Title" }).fill("Bunny");
  await d.getByRole("textbox", { name: "Season" }).fill("1");
  await d.getByRole("button", { name: "Search" }).click();
  await expect(d.getByRole("listitem")).toHaveCount(1);
  await d.getByRole("combobox", { name: "Add a language" }).click();
  await page.getByRole("option", { name: "French" }).click();
  await expect(d.getByRole("button", { name: /Le gros lapin/ })).toContainText("Machine translated");
  expect((await calls(page, "subtitle_search")).at(-1)).toEqual({
    query: { uri: "/media/Big Buck Bunny.mp4", exact: false, title: "Bunny", season: 1, episode: null, languages: ["en", "fr"], page: 1 },
  });
  // The second page repeats two of the first's.
  await d.getByRole("button", { name: "More results" }).click();
  await expect(d.getByRole("listitem")).toHaveCount(3);
  await d.getByRole("textbox", { name: "Title" }).fill("nothing like it");
  await page.keyboard.press("Enter");
  await expect(d.getByText("No subtitles found")).toBeVisible();
});

test("problems are explained, and the daily limit offers signing in", async ({ page }) => {
  await open(page, "playing");
  await page.evaluate(() => (window.__mock.failing.subtitle_search = { kind: "offline", text: "Couldn't reach OpenSubtitles. Check your internet connection" }));
  await page.keyboard.press("Shift+V");
  const d = dialog(page);
  await expect(d.getByRole("alert")).toHaveText("Couldn't reach OpenSubtitles. Check your internet connection.");
  await page.evaluate(() => {
    delete window.__mock.failing.subtitle_search;
    window.__mock.failing.subtitle_download = { kind: "limit", text: "You've used all of today's downloads from OpenSubtitles. Try again in 7 hours" };
  });
  await d.getByRole("button", { name: "Search" }).click();
  await d.getByRole("button", { name: /big_buck_bunny/ }).click();
  await expect(d.getByRole("alert")).toContainText("Try again in 7 hours. Signing in to a free OpenSubtitles account gets you more.");
  await d.getByRole("button", { name: "Sign in…" }).click();
  await expect(d.getByText("Your password is kept in ReVLC's data folder so you stay signed in.")).toBeVisible();
  await d.getByRole("textbox", { name: "User name" }).fill("me");
  await d.getByRole("textbox", { name: "Password" }).fill("wrong");
  await page.keyboard.press("Enter");
  await expect(d.getByText("Wrong user name or password")).toBeVisible();
  // In a short window all of it can still be reached.
  const size = page.viewportSize()!;
  await page.setViewportSize({ width: size.width, height: 450 });
  expect(await d.evaluate((el) => el.scrollHeight - el.clientHeight - (el.scrollTo(0, el.scrollHeight), el.scrollTop))).toBeLessThan(1);
  await expect(d.locator("footer")).toBeInViewport({ ratio: 0.9 });
  await page.setViewportSize(size);
  await d.getByRole("textbox", { name: "Password" }).fill("secret");
  await page.keyboard.press("Enter");
  await expect(d.locator("footer")).toContainText("me");
  await expect(d.getByRole("textbox", { name: "Title" })).toBeFocused();
});

test("a build without an API key asks for one, then searches", async ({ page }) => {
  await open(page, "playing", { noKey: true });
  await page.keyboard.press("Shift+V");
  const d = dialog(page);
  await d.getByRole("textbox", { name: "API key" }).fill("abc123");
  expect(await calls(page, "subtitle_search")).toEqual([]);
  await page.evaluate(() => (window.__mock.failing.subtitle_search = { kind: "key", text: "OpenSubtitles didn't accept the API key" }));
  await d.getByRole("button", { name: "Save key" }).click();
  // Turned down: another can be entered right there.
  await expect(d.getByRole("alert")).toHaveText("OpenSubtitles didn't accept the API key.");
  await page.evaluate(() => delete window.__mock.failing.subtitle_search);
  await d.getByRole("textbox", { name: "API key" }).fill("abc124");
  await d.getByRole("button", { name: "Save key" }).click();
  await expect(d.getByRole("listitem")).toHaveCount(1);
  await expect(d.getByRole("textbox", { name: "Title" })).toBeFocused();
});

test("Settings signs in to OpenSubtitles and out again", async ({ page }) => {
  await open(page, "home", { settings: true });
  await page.getByRole("button", { name: "Subtitles" }).click();
  await page.getByRole("button", { name: "Sign in…" }).click();
  await expect(page.getByText("Your password is kept in ReVLC's data folder so you stay signed in.")).toBeVisible();
  await page.getByRole("textbox", { name: "User name" }).fill("me");
  await page.getByRole("textbox", { name: "Password" }).fill("secret");
  await page.keyboard.press("Enter");
  await expect(page.getByText("Signed in as me")).toBeVisible();
  await page.getByRole("button", { name: "Sign out" }).click();
  await expect(page.getByRole("button", { name: "Sign in…" })).toBeVisible();
});

test("rejected saved login clears the signed-in state and pre-fills the user name", async ({ page }) => {
  await open(page, "playing");
  await page.keyboard.press("Shift+V");
  const d = dialog(page);
  await d.getByRole("button", { name: "Sign in…" }).click();
  await d.getByRole("textbox", { name: "User name" }).fill("alice");
  await d.getByRole("textbox", { name: "Password" }).fill("secret");
  await page.keyboard.press("Enter");
  await expect(d.locator("footer")).toContainText("alice");

  await page.evaluate(() => {
    window.__mock.failing.subtitle_download = { kind: "login", text: "OpenSubtitles no longer accepts your saved login. Sign in again" };
  });
  await d.getByRole("button", { name: /Big\.Buck\.Bunny\.1080p/ }).click();
  await expect(d.getByRole("alert")).toHaveText("OpenSubtitles no longer accepts your saved login. Sign in again.");
  await expect(d.locator("footer")).not.toContainText("alice");
  await expect(d.getByRole("textbox", { name: "User name" })).toHaveValue("alice");

  await page.evaluate(() => delete window.__mock.failing.subtitle_download);
  await d.getByRole("textbox", { name: "Password" }).fill("secret");
  await page.keyboard.press("Enter");
  await expect(d.locator("footer")).toContainText("alice");
});

test("closing the search drops what was still on its way", async ({ page }) => {
  await open(page, "playing");
  await page.evaluate(() => {
    window.__mock.delays.subtitle_search = [400, 1500];
    window.__mock.delays.subtitle_download = [400];
  });
  const d = dialog(page);
  await page.keyboard.press("Shift+V");
  await expect(d.getByText("Searching OpenSubtitles…")).toBeVisible();
  await page.keyboard.press("Escape");
  await page.keyboard.press("Shift+V");
  // The first search is answered by now, the second isn't.
  await page.waitForTimeout(700);
  await expect(d.getByText("Searching OpenSubtitles…")).toBeVisible();
  const row = d.getByRole("button", { name: /Big\.Buck\.Bunny\.1080p/ });
  // A download goes on, but doesn't close the window opened after it.
  await row.click();
  await page.keyboard.press("Escape");
  await expect(d).toBeHidden();
  await page.keyboard.press("Shift+V");
  await expect(page.getByText("Subtitles added")).toBeVisible();
  await expect(row).toContainText("Added");
});

test("Settings and the shortcut list over the search have the keys to themselves", async ({ page }) => {
  await open(page, "playing");
  await page.keyboard.press("Shift+V");
  const d = dialog(page);
  await expect(d.getByRole("listitem")).toHaveCount(1);
  for (const [event, payload, name] of [["ui://open-settings", null, "Settings"], ["menu://action", "help", "Keyboard shortcuts"]] as const) {
    await page.evaluate(([event, payload]) => window.__mock.emit(event!, payload), [event, payload]);
    const over = page.getByRole("dialog", { name });
    await expect(over).toBeVisible();
    await page.keyboard.press("Tab");
    await page.keyboard.press("Shift+Tab");
    expect(await d.evaluate((el) => el.contains(document.activeElement))).toBe(false);
    await page.keyboard.press("Escape");
    await expect(over).toBeHidden();
    await expect(d).toBeVisible();
    // Tab is the search's again, and stays in it.
    for (const key of ["Shift+Tab", "Tab", "Tab"]) {
      await page.keyboard.press(key);
      expect(await d.evaluate((el) => el.contains(document.activeElement))).toBe(true);
    }
  }
  await page.keyboard.press("Escape");
  await expect(d).toBeHidden();
});

test("opening Find online from the Subtitles menu by mouse and closing it leaves Space pausing without focusing Subtitles", async ({ page }) => {
  await open(page, "playing");
  await expect(page.getByRole("button", { name: "Pause" })).toBeVisible();
  const subtitlesBtn = page.locator(".player").getByRole("button", { name: "Subtitles", exact: true });
  await subtitlesBtn.click();
  await page.getByRole("dialog", { name: "Subtitles" }).getByRole("button", { name: /^Find online/ }).click();
  const d = dialog(page);
  await expect(d).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(d).toBeHidden();

  await page.keyboard.press("Space");
  await expect.poll(() => calls(page, "toggle_pause")).toHaveLength(1);
  await expect(page.getByRole("dialog", { name: "Subtitles" })).toHaveCount(0);
  await expect(subtitlesBtn).not.toBeFocused();
  expect(await subtitlesBtn.evaluate((el) => el.matches(":focus-visible"))).toBe(false);
  expect(await page.evaluate(() => document.activeElement === document.body)).toBe(true);
});
