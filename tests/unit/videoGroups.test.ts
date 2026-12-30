import { test } from "node:test";
import assert from "node:assert/strict";
import type { LibraryItem } from "../../ui/src/lib/player.svelte.ts";
import { groupVideos, searchVideos } from "../../ui/src/lib/videoGroups.ts";

const video = (name: string, more: Partial<LibraryItem> = {}) =>
  ({ uri: `/v/${name}`, title: name, name, root: "/v", folder: "", show: null, season: null, episode: null, year: null, modified: 0, duration: 0, groupArt: null, ...more }) as LibraryItem;

const items = [
  video("Alien", { folder: "Films", year: 1979, modified: 5, duration: 70 }),
  video("Zodiac", { folder: "Films", year: 2007, modified: 9, duration: 90 }),
  video("Finale", { folder: "Dark/S1", show: "Dark", season: 1, episode: 2, modified: 20 }),
  video("Pilot", { folder: "Dark/S1", show: "Dark", season: 1, episode: 1, modified: 10 }),
];
const names = (list: LibraryItem[]) => list.map((i) => i.name);

test("a search takes every word, from the name, show, folder, year or episode", () => {
  assert.deepEqual(names(searchVideos(items, "films 1979")), ["Alien"]);
  assert.deepEqual(names(searchVideos(items, "dark S01E02")), ["Finale"]);
  assert.deepEqual(names(searchVideos(items, "dark 1979")), []);
});

test("sorting moves shows and folders, and keeps episodes in order", () => {
  const order = (sort: Parameters<typeof groupVideos>[1]) => groupVideos(items, sort).map((g) => names(g.items));
  assert.deepEqual(order("name"), [["Alien", "Zodiac"], ["Pilot", "Finale"]]);
  assert.deepEqual(order("modified"), [["Pilot", "Finale"], ["Zodiac", "Alien"]]);
  assert.deepEqual(order("length"), [["Zodiac", "Alien"], ["Pilot", "Finale"]]);
});
