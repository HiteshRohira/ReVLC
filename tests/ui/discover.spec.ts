import type { Page } from "@playwright/test";
import { test, expect, open, calls } from "./fixtures";

const discover = async (page: Page) => {
  await open(page, "home");
  await page.getByRole("navigation").getByRole("button", { name: "Discover", exact: true }).click();
  await expect(page.getByRole("heading", { name: "Popular · Movies" })).toBeVisible();
};

test("a film is found, looked at and played from an add-on's link", async ({ page }) => {
  await discover(page);
  const search = page.getByRole("textbox", { name: "Search movies and series" });
  await search.fill("buck");
  await search.press("Enter");
  await expect(page.getByRole("button", { name: /Sintel/ })).toHaveCount(0);
  await page.getByRole("button", { name: /Big Buck Bunny/ }).click();
  await expect(page.getByText("Sacha Goedegebure")).toBeVisible();
  // A torrent is mentioned, not offered.
  await expect(page.getByText("1 more is a torrent")).toBeVisible();
  await page.getByRole("button", { name: "Play movie.mkv" }).click();
  expect(await calls(page, "addon_play")).toEqual([
    { url: "https://cdn.example/tt1.mkv", title: "Big Buck Bunny (2008)", headers: [["Referer", "https://ref.example/"]], play: true,
      art: "https://img.example/b.jpg", media: ["movie", "tt1"], episode: null },
  ]);
  // Back to the search, then out of it.
  await page.keyboard.press("Escape");
  await expect(page.getByRole("heading", { name: "Movies", exact: true })).toBeVisible();
  await expect(search).toHaveValue("buck");
  await page.keyboard.press("Escape");
  await expect(page.getByRole("heading", { name: "Popular · Movies" })).toBeVisible();
});

test("a series' episode is picked by season and queued", async ({ page }) => {
  await discover(page);
  await page.getByRole("button", { name: /Caminandes/ }).click();
  const episodes = page.getByRole("list", { name: "Episodes" });
  await expect(episodes.getByRole("listitem")).toHaveCount(2);
  await page.getByRole("button", { name: "Season 2" }).click();
  await episodes.getByRole("button", { name: /Chapter 1/ }).click();
  await page.getByRole("button", { name: "Add to the queue" }).click();
  expect(await calls(page, "addon_play")).toEqual([
    { url: "https://cdn.example/tt3:2:1.mkv", title: "Caminandes S02E01 · Chapter 1", headers: [["Referer", "https://ref.example/"]], play: false,
      art: "https://img.example/b.jpg", media: ["series", "tt3:2:1"], episode: { kind: "series", series: "tt3", video: "tt3:2:1", addon: "a1", group: "g1", name: "1080p" } },
  ]);
});

test("add-ons are managed in Settings", async ({ page }) => {
  await discover(page);
  await page.getByRole("button", { name: "Add-ons", exact: true }).click();
  const address = page.getByRole("textbox", { name: /address/i });
  await address.fill("https://second.example/");
  await address.press("Enter");
  await expect(page.getByRole("alert")).toContainText("isn't an add-on");
  await address.fill("https://second.example/manifest.json");
  await address.press("Enter");
  await expect(page.getByText("Second Add-on").first()).toBeVisible();
  await expect(address).toHaveValue("");
});
