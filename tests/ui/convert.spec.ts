import { calls, expect, open, test } from "./fixtures";
import type { Page } from "@playwright/test";

async function menu(page: Page, id: string) {
  // Asked for once the page listens for menu commands.
  await expect.poll(async () => (await calls(page, "menu_ready")).length).toBeGreaterThan(0);
  await page.evaluate((id) => window.__mock.emit("menu://action", id), id);
}

const job = (over: object) => ({
  id: 1, title: "Big Buck Bunny", profile: "Audio - MP3", state: "running", progress: 0.42, time: 250_000, left: 61_000, output: null, note: null, error: null, ...over,
});

test("converts what's playing with a changed profile", async ({ page }) => {
  await open(page, "playing");
  await expect(page.getByRole("button", { name: "Pause" })).toBeVisible();
  await menu(page, "convert");
  const dialog = page.getByRole("dialog", { name: "Convert / save" });
  await expect(dialog.getByText("Big Buck Bunny")).toBeVisible();

  // Changing the format keeps the codecs to what it can hold.
  await dialog.getByRole("button", { name: "Customise…" }).click();
  await dialog.getByRole("combobox", { name: "Format" }).click();
  await page.getByRole("option", { name: "WebM" }).click();
  await expect(dialog.getByRole("combobox", { name: "Codec" }).first()).toHaveText("VP8");
  await dialog.getByRole("textbox", { name: "Width" }).fill("640");
  await dialog.getByRole("textbox", { name: "Width" }).blur();
  await dialog.getByRole("textbox", { name: "Frame rate (fps)" }).fill("25");
  await expect(dialog.getByRole("combobox", { name: "Profile" })).toHaveText("Custom (from Video - H.264 + MP3 (MP4))");

  // Saved, it's in the list; Return in the name saves it and doesn't convert.
  await dialog.getByRole("button", { name: "Save as a profile…" }).click();
  await page.keyboard.type("Small web video");
  await page.keyboard.press("Enter");
  await expect(dialog.getByRole("combobox", { name: "Profile" })).toHaveText("Small web video");
  expect(await calls(page, "convert_start")).toEqual([]);

  await dialog.getByRole("checkbox", { name: "Draw subtitles into the picture" }).check();
  await dialog.getByRole("combobox", { name: "Subtitles to draw" }).click();
  await page.getByRole("option", { name: "Track 2 · fr · Forced" }).click();
  await dialog.getByRole("textbox", { name: "File name" }).fill("Bunny");
  await dialog.getByRole("button", { name: "Convert", exact: true }).click();
  await expect(page.getByRole("dialog", { name: "Conversions" })).toBeVisible();
  const [{ request }] = (await calls(page, "convert_start")) as [{ request: Record<string, any> }];
  expect(request).toMatchObject({ sources: [{ kind: "current" }], subtitle: { track: 1 }, folder: "/Users/me/Movies", name: "Bunny", allAudio: true });
  expect(request.profile).toMatchObject({ container: "webm", video: { codec: "vp8", width: 640, fps: 25, subtitles: true }, audio: { codec: "vorbis" } });
});

test("says why a conversion can't start", async ({ page }) => {
  await open(page, "home");
  await page.evaluate(() => (window.__mock.failing.convert_start = "You can't save files in /Users/me/Movies. Choose another folder."));
  await menu(page, "convert");
  const dialog = page.getByRole("dialog", { name: "Convert / save" });
  await expect(dialog.getByRole("button", { name: "Convert", exact: true })).toBeDisabled();
  await dialog.getByRole("radio", { name: "Address" }).click();
  await page.keyboard.type("https://example.com/a.mkv");
  await dialog.getByRole("button", { name: "Convert", exact: true }).click();
  await expect(dialog.getByRole("alert")).toContainText("Choose another folder");
});

test("shows progress and how conversions ended", async ({ page }) => {
  await open(page, "home");
  await expect.poll(async () => (await calls(page, "convert_jobs")).length).toBe(1);
  const send = (jobs: object[]) => page.evaluate((jobs) => window.__mock.emit("convert://jobs", jobs), jobs);
  await send([job({}), job({ id: 2, title: "Sintel", state: "queued", progress: null, left: null })]);
  await page.getByRole("button", { name: "Converting 42% · 1 waiting" }).click();
  const dialog = page.getByRole("dialog", { name: "Conversions" });
  await expect(dialog.getByRole("progressbar")).toHaveAttribute("aria-valuenow", "42");
  await expect(dialog.getByText("42% · 1 min left")).toBeVisible();
  await dialog.getByRole("button", { name: "Cancel Sintel" }).click();
  expect(await calls(page, "convert_stop")).toEqual([{ id: 2, keep: false }]);

  await dialog.getByRole("button", { name: "Close" }).click();
  await send([job({ state: "done", progress: 1, left: null, output: "/Users/me/Movies/Big Buck Bunny.mp3" }), job({ id: 2, title: "Sintel", state: "failed", error: "The disk is full" })]);
  await expect(page.getByText("Couldn't convert Sintel: The disk is full")).toBeVisible();
  await page.getByRole("button", { name: "Conversion failed" }).click();
  await expect(dialog.getByText("Saved as Big Buck Bunny.mp3")).toBeVisible();
  await dialog.getByRole("button", { name: "Show Big Buck Bunny in its folder" }).click();
  await dialog.getByRole("button", { name: "Play Big Buck Bunny" }).click();
  expect(await calls(page, "convert_reveal")).toEqual([{ id: 1 }]);
  expect(await calls(page, "open")).toMatchObject([{ uris: ["/Users/me/Movies/Big Buck Bunny.mp3"] }]);
  // Looked at, so the corner is clear again.
  await expect(page.getByRole("button", { name: "Conversion failed" })).toHaveCount(0);
  // The menu still has the list.
  await menu(page, "conversions");
  await expect(dialog.getByText("The disk is full")).toBeVisible();
});
