import { calls, expect, open, test } from "./fixtures";
import type { Page } from "@playwright/test";

const record = (page: Page, since: number | null) => page.evaluate((since) => window.__mock.emit("record://state", { on: since !== null, since }), since);

test("records what's playing", async ({ page }) => {
  await open(page, "playing");
  await expect.poll(async () => (await calls(page, "stream_list")).length).toBe(1);
  await page.keyboard.press("Shift+R");
  expect(await calls(page, "record_toggle")).toHaveLength(1);

  // Until it really begins, there's no time.
  await page.evaluate(() => window.__mock.emit("record://state", { on: true, since: null }));
  await expect(page.getByRole("button", { name: "Waiting to record. Stop" })).toHaveText("Waiting…");
  await record(page, Date.now() - 65_000);
  // The badge shows the time, and stops the recording.
  await page.getByRole("button", { name: /^Recording, 1:0\d\. Stop$/ }).click();
  expect(await calls(page, "record_toggle")).toHaveLength(2);
  await record(page, null);
  await expect(page.getByRole("button", { name: /^Recording/ })).toHaveCount(0);

  await page.evaluate(() => (window.__mock.failing.record_toggle = "This can't be recorded."));
  await page.getByRole("button", { name: "Settings" }).click();
  await page.getByRole("button", { name: /^More/ }).click();
  await page.getByRole("button", { name: /^Record/ }).click();
  await expect(page.getByText("This can't be recorded.")).toBeVisible();
});

test("streams to the network and stops", async ({ page }) => {
  await open(page, "playing");
  await expect.poll(async () => (await calls(page, "menu_ready")).length).toBeGreaterThan(0);
  await expect.poll(async () => (await calls(page, "stream_list")).length).toBe(1);
  await page.evaluate(() => window.__mock.emit("menu://action", "stream"));
  const dialog = page.getByRole("dialog", { name: "Stream to the network" });
  const address = dialog.getByRole("textbox", { name: "Address to open" });
  await expect(address).toHaveValue("http://192.168.1.20:8080/");

  // The default port follows the way it's sent; one typed in stays.
  await dialog.getByRole("radio", { name: "RTSP" }).click();
  await expect(address).toHaveValue("rtsp://192.168.1.20:8554/");
  await dialog.getByRole("textbox", { name: "Port" }).fill("9000");
  await dialog.getByRole("radio", { name: "HTTP" }).click();
  await dialog.getByRole("textbox", { name: "Path" }).fill("/film");
  await expect(address).toHaveValue("http://192.168.1.20:9000/film");

  await page.evaluate(() => (window.__mock.failing.stream_start = "Port 9000 is already used by something else. Choose another one."));
  await dialog.getByRole("button", { name: "Stream", exact: true }).click();
  await expect(dialog.getByRole("alert")).toContainText("already used");
  await page.evaluate(() => delete window.__mock.failing.stream_start);
  await dialog.getByRole("checkbox", { name: "Play it here too" }).check();
  await dialog.getByRole("button", { name: "Stream", exact: true }).click();

  const list = page.getByRole("dialog", { name: "Streams" });
  await expect(list.getByRole("textbox", { name: "HTTP address of Big Buck Bunny" })).toHaveValue("http://192.168.1.20:8080/");
  const { request } = (await calls(page, "stream_start")).at(-1) as { request: Record<string, any> };
  expect(request).toMatchObject({ source: { kind: "current" }, alsoPlay: true, target: { method: "http", port: 9000, path: "/film", profile: { container: "ts" } } });
  // Played from the stream itself.
  expect(await calls(page, "stream_play")).toEqual([{ id: 1 }]);
  await list.getByRole("button", { name: "Stop streaming Big Buck Bunny by HTTP" }).click();
  expect(await calls(page, "stream_stop")).toEqual([{ id: 1 }]);
  await list.getByRole("button", { name: "Close" }).click();
  // Others can still watch, so it stays when the controls hide.
  await expect(page.locator(".app")).toHaveClass(/hide-cursor/);
  await expect(page.getByRole("button", { name: "Streaming" })).toBeVisible();
  await page.evaluate(() => window.__mock.emit("stream://changed", []));
  await expect(page.getByRole("button", { name: "Streaming" })).toHaveCount(0);
});

test("closing the dialog cancels a stream that's starting", async ({ page }) => {
  await open(page, "playing");
  await expect.poll(async () => (await calls(page, "menu_ready")).length).toBeGreaterThan(0);
  await page.evaluate(() => window.__mock.emit("menu://action", "stream"));
  const dialog = page.getByRole("dialog", { name: "Stream to the network" });
  await dialog.getByRole("textbox", { name: "Path" }).fill("/slow");
  await dialog.getByRole("button", { name: "Stream", exact: true }).click();
  await expect(dialog.getByRole("button", { name: "Starting…" })).toBeDisabled();
  expect(await calls(page, "stream_stop")).toEqual([]);
  await dialog.getByRole("button", { name: "Cancel" }).click();
  await expect(dialog).toHaveCount(0);
  expect(await calls(page, "stream_stop")).toEqual([{ id: 1 }]);
});

test("a stream that failed says why, and is tried again or removed", async ({ page }) => {
  await open(page, "playing");
  await expect.poll(async () => (await calls(page, "stream_list")).length).toBe(1);
  await page.evaluate(() => window.__mock.emit("stream://changed", [{
    id: 4, title: "Sintel", method: "http", state: "failed", url: "http://192.168.1.20:8080/", address: null, since: 0, error: "The drive “Films” isn't connected.",
  }]));
  await page.getByRole("button", { name: "Stream failed" }).click();
  const list = page.getByRole("dialog", { name: "Streams" });
  await expect(list.getByText("The drive “Films” isn't connected.")).toBeVisible();
  // Nobody can open it now.
  await expect(list.getByRole("textbox")).toHaveCount(0);
  await list.getByRole("button", { name: "Try streaming Sintel again" }).click();
  expect(await calls(page, "stream_retry")).toEqual([{ id: 4 }]);
  expect(await calls(page, "stream_play")).toEqual([]);
  // One that was played here too is again.
  await page.evaluate(() => (window.__mock.answers.stream_retry = 5));
  await list.getByRole("button", { name: "Try streaming Sintel again" }).click();
  await expect.poll(() => calls(page, "stream_play")).toEqual([{ id: 5 }]);
  await list.getByRole("button", { name: "Remove Sintel" }).click();
  expect(await calls(page, "stream_stop")).toEqual([{ id: 4 }]);
});
