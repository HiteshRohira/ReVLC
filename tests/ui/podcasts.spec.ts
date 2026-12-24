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
  await page.getByRole("button", { name: "Queue Episode 1998" }).click();
  await page.getByRole("button", { name: "Oldest first" }).click();
  await page.getByRole("button", { name: "Queue Episode 2", exact: true }).click();
  await page.getByRole("button", { name: "Play queue" }).click();
  await page.getByRole("textbox", { name: "Search episodes" }).fill("episode 100");
  await page.getByRole("button", { name: "Play these" }).click();
  const pick = (n: number) => ({ url: `https://cdn.example/${n}.mp3`, title: `Episode ${n}` });
  expect(await calls(page, "podcast_play")).toEqual([
    { episodes: [pick(2000)] },
    { episodes: [pick(1998), pick(2)] },
    { episodes: [100, 1000, 1001, 1002, 1003, 1004, 1005, 1006, 1007, 1008, 1009, 1100].map(pick) },
  ]);
  await expect(page.getByRole("region", { name: "Queue" })).toHaveCount(0);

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
