import { test, expect, open, calls } from "./fixtures";

test("podcasts are searched, played, queued, subscribed to and added by URL", async ({ page }) => {
  await open(page, "home");
  await page.locator("aside").getByRole("button", { name: "Podcasts" }).click();
  await expect(page.getByRole("heading", { name: "Follow the podcasts you like" })).toBeVisible();

  const search = page.getByRole("textbox", { name: "Search podcasts" });
  await search.fill("space");
  await search.press("Enter");
  await page.getByRole("button", { name: "Space Hour", exact: true }).click();
  // What a feed says is shown as text, never as markup.
  await expect(page.getByText("All about <script>space</script>.")).toBeVisible();

  const episodes = page.getByRole("list", { name: "Episodes of Space Hour" });
  await expect(episodes.getByRole("button", { name: /^Episode 2000.*About <b>something<\/b>\..*30:00/ })).toBeVisible();
  // How far the history says it got.
  await expect(episodes.getByRole("button", { name: /^Episode 1999.*8 min left/ })).toBeVisible();
  // 2,000 episodes, but only the ones near the view are in the page.
  expect(await episodes.getByRole("listitem").count()).toBeLessThan(60);

  await episodes.getByRole("button", { name: /^Episode 2000/ }).click();
  await page.getByRole("button", { name: "Add Episode 1998 to queue" }).click();
  await page.getByRole("button", { name: "Oldest first" }).click();
  await page.getByRole("button", { name: "Add Episode 2 to queue", exact: true }).click();
  // In the queue they can be taken out again, and Play starts from the first.
  await page.evaluate(() => window.__mock.emit("player://playlist", { items: [2000, 1998, 2].map((n) => ({ uri: `https://cdn.example/${n}.mp3`, title: `Episode ${n}` })), current: 0, repeat: "off", shuffle: false }));
  await page.locator(".notices").getByRole("button", { name: "Play" }).click();
  expect(await calls(page, "play_index")).toEqual([{ index: 1 }]);
  await page.getByRole("button", { name: "Remove Episode 2 from queue", exact: true }).click();
  expect(await calls(page, "playlist_remove")).toEqual([{ index: 2 }]);
  await page.getByRole("textbox", { name: "Search episodes" }).fill("episode 100");
  await page.getByRole("button", { name: "Play these" }).click();
  const pick = (n: number) => ({ url: `https://cdn.example/${n}.mp3`, title: `Episode ${n}` });
  expect(await calls(page, "podcast_play")).toEqual([
    { episodes: [pick(2000)] },
    { episodes: [pick(1998)], queue: true },
    { episodes: [pick(2)], queue: true },
    { episodes: [100, 1000, 1001, 1002, 1003, 1004, 1005, 1006, 1007, 1008, 1009, 1100].map(pick) },
  ]);

  await page.getByRole("button", { name: "Subscribe", exact: true }).click();
  await expect(page.getByRole("button", { name: "Subscribed", exact: true })).toBeVisible();
  await page.getByRole("button", { name: "Search results" }).click();
  await page.getByRole("button", { name: "Clear search" }).click();
  await expect(page.getByRole("button", { name: "Space Hour", exact: true })).toBeVisible();

  // A bad address says why and stays in the box; a good one opens its show.
  await page.getByRole("button", { name: "Add by URL" }).click();
  const address = page.getByRole("textbox", { name: "Feed address" });
  await address.fill("https://example.com");
  await address.press("Enter");
  await expect(page.getByRole("alert")).toHaveText("That address isn't a podcast feed");
  await address.fill("https://podcasts.example/cooking");
  await address.press("Enter");
  await expect(page.getByRole("heading", { name: "Cooking Together" })).toBeVisible();

  await page.getByRole("button", { name: "Subscribed", exact: true }).click();
  await page.getByRole("button", { name: "Podcasts" }).last().click();
  await expect(page.getByRole("button", { name: "Cooking Together", exact: true })).toHaveCount(0);
  await expect(page.getByRole("button", { name: "Space Hour", exact: true })).toBeVisible();
});

test("podcasts are searched while typing, once it pauses", async ({ page }) => {
  await open(page, "home");
  await page.locator("aside").getByRole("button", { name: "Podcasts" }).click();
  const search = page.getByRole("textbox", { name: "Search podcasts" });
  await search.pressSequentially("space", { delay: 30 });
  await expect(page.getByRole("button", { name: "Space Hour", exact: true })).toBeVisible();
  expect(await calls(page, "podcasts_search")).toEqual([{ query: "space" }]);
  await search.fill("");
  await expect(page.getByRole("heading", { name: "Follow the podcasts you like" })).toBeVisible();
});

test("a search passed over by a newer one doesn't keep the page searching", async ({ page }) => {
  await open(page, "home");
  await page.locator("aside").getByRole("button", { name: "Podcasts" }).click();
  const search = page.getByRole("textbox", { name: "Search podcasts" });
  const look = async (text: string) => {
    await search.fill(text);
    await search.press("Enter");
  };
  await look("space");
  await expect(page.getByRole("button", { name: "Space Hour", exact: true })).toBeVisible();
  await page.evaluate(() => (window.__mock.delays.podcasts_search = [600]));
  await look("cooking");
  await expect(page.getByText("Searching…")).toBeVisible();
  await look("space");
  await expect(page.getByText("Searching…")).toHaveCount(0);
  await page.waitForTimeout(800);
  await expect(page.getByRole("button", { name: "Space Hour", exact: true })).toBeVisible();
  await expect(page.getByRole("button", { name: "Cooking Together", exact: true })).toHaveCount(0);
});

test("leaving the page before the list is there fetches no feeds", async ({ page }) => {
  await open(page, "home");
  const nav = page.locator("aside");
  await nav.getByRole("button", { name: "Podcasts" }).click();
  await page.getByRole("button", { name: "Add by URL" }).first().click();
  await page.getByRole("textbox", { name: "Feed address" }).fill("https://podcasts.example/cooking");
  await page.getByRole("textbox", { name: "Feed address" }).press("Enter");
  await expect(page.getByRole("heading", { name: "Cooking Together" })).toBeVisible();
  await page.getByRole("button", { name: "Podcasts" }).last().click();
  await nav.getByRole("button", { name: "Home" }).click();
  const before = (await calls(page, "podcast_refresh")).length;
  await page.evaluate(() => (window.__mock.delays.podcasts_list = [2000]));
  await nav.getByRole("button", { name: "Podcasts" }).click();
  await expect.poll(async () => (await calls(page, "podcasts_list")).length).toBeGreaterThan(1);
  await nav.getByRole("button", { name: "Home" }).click();
  await page.waitForTimeout(2300);
  expect((await calls(page, "podcast_refresh")).length).toBe(before);
});

test("a search still under way when the page was left doesn't replace a newer one", async ({ page }) => {
  await open(page, "home");
  const nav = page.locator("aside");
  const search = page.getByRole("textbox", { name: "Search podcasts" });
  await nav.getByRole("button", { name: "Podcasts" }).click();
  await page.evaluate(() => (window.__mock.delays.podcasts_search = [1500]));
  await search.fill("cooking");
  await search.press("Enter");
  await expect(page.getByText("Searching…")).toBeVisible();
  await nav.getByRole("button", { name: "Home" }).click();
  await nav.getByRole("button", { name: "Podcasts" }).click();
  await search.fill("space");
  await search.press("Enter");
  await expect(page.getByRole("button", { name: "Space Hour", exact: true })).toBeVisible();
  await page.waitForTimeout(1700);
  await expect(page.getByRole("button", { name: "Space Hour", exact: true })).toBeVisible();
});

test("unsubscribing clears the note that the show couldn't be refreshed, and the sidebar leads back to the list", async ({ page }) => {
  await open(page, "home");
  const nav = page.locator("aside");
  await nav.getByRole("button", { name: "Podcasts" }).click();
  await page.evaluate(() => (window as unknown as { __TAURI_INTERNALS__: { invoke(cmd: string): Promise<unknown> } }).__TAURI_INTERNALS__.invoke("podcasts_import"));
  await nav.getByRole("button", { name: "Home" }).click();
  await page.evaluate(() => (window.__mock.failing.podcast_refresh = "down"));
  await nav.getByRole("button", { name: "Podcasts" }).click();
  await expect(page.getByRole("alert")).toContainText("Couldn't refresh your podcasts");

  const show = page.getByRole("button", { name: "Space Hour", exact: true });
  await show.click();
  await expect(page.getByRole("alert")).toHaveText("down. These are the episodes from last time.");
  await nav.getByRole("button", { name: "Podcasts" }).click();
  await show.click();
  await page.getByRole("button", { name: "Subscribed", exact: true }).click();
  await nav.getByRole("button", { name: "Podcasts" }).click();
  await expect(page.getByRole("button", { name: "Cooking Together", exact: true })).toBeVisible();
  await expect(show).toHaveCount(0);
  // The other one still couldn't be.
  await expect(page.getByRole("alert")).toBeVisible();
  await expect(page.getByRole("alert")).not.toContainText("Space Hour");
});
