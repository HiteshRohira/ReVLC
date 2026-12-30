import { test, expect, open, calls, isMacProject, layoutHost } from "./fixtures";

test("Home lists what to continue watching", async ({ page }) => {
  await open(page, "home");
  await expect(page.getByRole("heading", { name: "Continue watching" })).toBeVisible();
  await expect(page.getByText("Big Buck Bunny").first()).toBeVisible();
  await expect(page.getByRole("button", { name: "Remove Big Buck Bunny from history" })).toBeVisible();
});

test("Home shows the library from the last launch, so the scan landing moves nothing", async ({ page }) => {
  await open(page, "large-library", { boot: true });
  const added = page.getByRole("heading", { name: "Recently added" });
  const foot = page.getByText("Drop files or folders anywhere to play them.");
  // The scan takes 1.5 s: this is before it lands.
  await expect(added).toBeVisible({ timeout: 1000 });
  await expect(page.getByText("Movie Clip 1", { exact: true })).toBeVisible();
  const before = await foot.boundingBox();
  await expect.poll(() => page.evaluate(() => window.__mock.maxInFlight.library_list ?? 0)).toBe(1);
  await page.waitForTimeout(1700);
  expect(await foot.boundingBox()).toEqual(before);
});

test("a library too big for the boot data shows as last listed until the scan lands", async ({ page }) => {
  await page.addInitScript(() => localStorage.setItem("mock.lateScan", "1"));
  await open(page, "large-library");
  // The scan takes 1.5 s: this is before it lands.
  await expect(page.getByText("Movie Clip 1", { exact: true })).toBeVisible({ timeout: 1000 });
  await expect(page.getByRole("button", { name: /^Videos/ })).toContainText("44");
});

test("a folder removed during the first scan stays removed when the scan lands", async ({ page }) => {
  await open(page, "large-library", { boot: true });
  await page.getByRole("button", { name: /^Videos/ }).click();
  const remove = page.getByRole("button", { name: /^Remove .* from library$/ });
  const folders = await remove.count();
  await expect.poll(() => page.evaluate(() => window.__mock.maxInFlight.library_list ?? 0)).toBe(1);
  await remove.first().click();
  await expect(remove).toHaveCount(folders - 1);
  // The scan takes 1.5 s.
  await page.waitForTimeout(1700);
  await expect(remove).toHaveCount(folders - 1);
});

test("removing a history entry asks the backend", async ({ page }) => {
  await open(page, "home");
  await page.getByRole("button", { name: "Remove Big Buck Bunny from history" }).click();
  await expect.poll(() => page.evaluate(() => window.__mock.callsTo("history_remove"))).toHaveLength(1);
});

test("the welcome screen shows on first launch, and Get started leads Home", async ({ page }) => {
  await open(page, "home", { onboarded: false });
  await expect(page.getByRole("heading", { name: "Welcome to ReVLC" })).toBeVisible();
  // Not said when they're off.
  await expect(page.getByText("ReVLC sends usage statistics")).toHaveCount(0);
  await page.getByRole("button", { name: "Get started" }).click();
  await expect(page.getByRole("heading", { name: "Home", exact: true })).toBeVisible();
});

test("the welcome screen fits a minimum-size window", async ({ page }, info) => {
  const host = layoutHost(info.project.name);
  test.skip(!host, "this machine's fonts don't match the project's OS");
  await page.setViewportSize({ width: 720, height: 450 });
  await open(page, "home", { onboarded: false, analytics: true });
  const note = page.getByText("ReVLC sends usage statistics");
  await expect(note).toBeVisible();
  const box = await note.boundingBox();
  expect(box!.y + box!.height).toBeLessThanOrEqual(450);
});

test("an engine failure is explained on Home", async ({ page }) => {
  await open(page, "engine-error");
  await expect(page.getByRole("heading", { name: "The playback engine couldn't start" })).toBeVisible();
  await expect(page.getByText("LoadLibraryExW failed")).toBeHidden();
  await page.getByText("Technical details").click();
  await expect(page.getByText("LoadLibraryExW failed")).toBeVisible();
  await expect(page.getByRole("button", { name: "Copy details" })).toBeEnabled();
  await page.getByRole("button", { name: "Try again" }).click();
  expect(await calls(page, "engine_retry")).toHaveLength(1);
});

test("Settings says why it can't load instead of Loading… forever", async ({ page }) => {
  await open(page, "settings-error", { settings: true });
  await expect(page.getByRole("alert")).toContainText("Settings are unavailable");
  await expect(page.getByText("Loading…")).toHaveCount(0);
});

test("Windows and Linux show the title-bar menus on Home", async ({ page }, info) => {
  test.skip(isMacProject(info.project.name), "macOS uses the menu bar");
  await open(page, "home");
  for (const name of ["Media", "Playback", "Audio", "Video", "Subtitles", "Tools", "Help"]) {
    await expect(page.getByRole("button", { name, exact: true }).first()).toBeVisible();
  }
});

test("a tap of Alt or F10 opens and closes the menus on Home, and Windows' own never", async ({ page }, info) => {
  test.skip(isMacProject(info.project.name), "macOS uses the menu bar");
  await open(page, "home");
  const menu = page.getByRole("menu", { name: "Media" });
  for (const key of ["Alt", "F10"]) {
    await page.keyboard.press(key);
    await expect(menu).toBeVisible();
    await page.keyboard.press(key);
    await expect(menu).toHaveCount(0);
  }
  // Not a shortcut with Alt, nor Alt let go on coming back with Alt+Tab.
  await page.keyboard.press("Alt+ArrowRight");
  await page.keyboard.down("Alt");
  await page.evaluate(() => window.dispatchEvent(new Event("blur")));
  await page.keyboard.up("Alt");
  await expect(menu).toHaveCount(0);

  // With no menus on show, the page keeps the tap from Windows, but not a right-click by key.
  await open(page, "playing");
  await expect(page.getByRole("button", { name: "Pause", exact: true })).toBeVisible();
  await page.evaluate(() => {
    const kept: string[] = [];
    Object.assign(window, { kept });
    addEventListener("keyup", (e) => e.defaultPrevented && kept.push(e.key));
  });
  for (const key of ["Alt", "F10", "Alt+ArrowRight", "Shift+F10"]) await page.keyboard.press(key);
  expect(await page.evaluate(() => (window as unknown as { kept: string[] }).kept)).toEqual(["Alt", "F10", "Alt"]);
  expect(await calls(page, "toggle_pause")).toHaveLength(0);
});

test("the Help menu on Windows and Linux has About and the licences", async ({ page }, info) => {
  test.skip(isMacProject(info.project.name), "macOS has them in the app menu");
  await open(page, "home");
  const choose = async (name: string) => {
    await page.getByRole("button", { name: "Help", exact: true }).first().click();
    await page.getByRole("menuitem", { name }).click();
  };
  await choose("Third-Party Licences");
  expect((await calls(page, "app_menu_item")).at(-1)).toEqual({ id: "licenses" });
  await choose("About ReVLC");
  const about = page.getByRole("dialog", { name: "About ReVLC" });
  await about.getByRole("button", { name: "ReVLC on GitHub" }).click();
  expect((await calls(page, "app_menu_item")).at(-1)).toEqual({ id: "github" });
  await about.getByRole("button", { name: "Close" }).click();
  await expect(about).toHaveCount(0);
});

test("menu items with nothing to do are greyed out", async ({ page }, info) => {
  test.skip(isMacProject(info.project.name), "macOS uses the menu bar (src-tauri/src/menu.rs)");
  await open(page, "home");
  await page.getByRole("button", { name: "Playback", exact: true }).first().click();
  const item = (name: RegExp) => page.getByRole("menuitem", { name });
  await expect(item(/^Play \/ Pause/)).toBeDisabled();
  await expect(item(/^Faster/)).toBeDisabled();
  // Something queued can be played again.
  await page.evaluate(() => window.__mock.emit("player://playlist", { items: [{ uri: "/media/Sintel.mkv", title: "Sintel.mkv" }], current: 0, repeat: "off", shuffle: false }));
  await expect(item(/^Play \/ Pause/)).toBeEnabled();
  await expect(item(/^Faster/)).toBeDisabled();
});

test("dialogs stay below the title strip in the smallest window", async ({ page }) => {
  await page.setViewportSize({ width: 720, height: 450 });
  await open(page, "home");
  await expect.poll(async () => (await calls(page, "menu_ready")).length).toBeGreaterThan(0);
  for (const id of ["openUrl", "stream", "convert", "help"]) {
    await page.evaluate((id) => window.__mock.emit("menu://action", id), id);
    const dialog = page.getByRole("dialog");
    if (id === "openUrl") await dialog.getByRole("button", { name: "More options" }).click();
    if (id === "stream") await expect(dialog.getByLabel("Address to open")).toBeAttached();
    const box = (await dialog.boundingBox())!;
    expect(box.y, id).toBeGreaterThan(36);
    expect(box.y + box.height, id).toBeLessThan(450);
    await expect(dialog.getByRole("button", { name: id === "help" ? "Close" : "Cancel" })).toBeInViewport({ ratio: 1 });
    // The focus is in it, and not on what closes it.
    expect(await dialog.evaluate((el) => el.contains(document.activeElement) && !document.activeElement!.matches("[data-not-first]")), id).toBe(true);
    await page.keyboard.press("Escape");
    await expect(dialog).toHaveCount(0);
  }
});

test("scrolling past a large virtualized library folder reaches the next folder", async ({ page }) => {
  await open(page, "large-library");
  await page.getByRole("button", { name: /^Videos/ }).click();
  await expect(page.getByText("Movie Clip 1", { exact: true })).toBeVisible();
  const scroll = page.locator(".scroll");
  const initialHeight = await scroll.evaluate((el) => el.scrollHeight);
  // Scroll all the way to the bottom; the first virtualized grid must stay bounded
  // rather than expanding infinitely as we scroll past it.
  await scroll.evaluate((el) => {
    el.scrollTop = el.scrollHeight;
  });
  await expect(page.getByText("Archive Clip 1", { exact: true })).toBeVisible();
  const afterHeight = await scroll.evaluate((el) => el.scrollHeight);
  expect(afterHeight).toBeLessThanOrEqual(initialHeight + 250);
});

test("a library of many folders keeps only those near the view in the page, and its place on resize", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  await open(page, "many-folders");
  await page.getByRole("button", { name: /^Videos/ }).click();
  await expect(page.getByText("Film 0-0", { exact: true })).toBeVisible();
  const scroll = page.locator(".scroll");
  expect(await page.locator(".tile").count()).toBeLessThan(80);
  const settle = () => page.evaluate(async () => { for (let i = 0; i < 6; i++) await new Promise((r) => requestAnimationFrame(r)); });
  // The folders in view, and where they are.
  const inView = () =>
    scroll.evaluate((el) => {
      const view = el.getBoundingClientRect();
      return [...el.querySelectorAll("h3")]
        .map((h) => ({ name: h.textContent!.trim().slice(0, 12), y: Math.round(h.getBoundingClientRect().top - view.top) }))
        .filter((h) => h.y > -20 && h.y < view.height);
    });
  // Every folder comes by, in order, on the way down.
  const seen: string[] = [];
  const height = await scroll.evaluate((el) => el.scrollHeight);
  for (let y = 0; y < height + 1000; y += 2000) {
    await scroll.evaluate((el, y) => (el.scrollTop = y), y);
    await settle();
    for (const h of await page.locator(".scroll h3").allTextContents()) if (!seen.includes(h)) seen.push(h);
  }
  expect(seen.map((h) => Number(/Folder (\d+)/.exec(h)![1]))).toEqual(Array.from({ length: 150 }, (_, i) => i));
  await expect(page.getByText("Film 149-0", { exact: true })).toBeVisible();
  // The estimate was right, but for the name on several lines.
  expect(Math.abs((await scroll.evaluate((el) => el.scrollHeight)) - height)).toBeLessThan(60);

  await scroll.evaluate((el) => (el.scrollTop = el.scrollHeight / 2));
  await settle();
  const before = await inView();
  expect(before.length).toBeGreaterThan(0);
  for (let trip = 0; trip < 3; trip++) {
    await page.setViewportSize({ width: 760, height: 800 });
    await settle();
    expect((await inView()).map((h) => h.name)).toContain(before[0].name);
    await page.setViewportSize({ width: 1280, height: 800 });
    await settle();
    const after = await inView();
    expect(after[0].name).toBe(before[0].name);
    expect(Math.abs(after[0].y - before[0].y)).toBeLessThanOrEqual(2);
  }
});

test("a library grid keeps its place when a resize changes the columns", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  await open(page, "large-library");
  await page.getByRole("button", { name: /^Videos/ }).click();
  await expect(page.getByText("Movie Clip 1", { exact: true })).toBeVisible();
  const scroll = page.locator(".scroll");
  // The movies in the first row whose thumbnails are fully in view, and where that row is.
  const topRow = () =>
    scroll.evaluate((el) => {
      const top = el.getBoundingClientRect().top;
      const thumbs = [...el.querySelectorAll(".th")]
        .map((n) => ({ m: /^Play Movie Clip (\d+)/.exec(n.getAttribute("aria-label") ?? ""), top: n.getBoundingClientRect().top - top }))
        .filter((t) => t.m && t.top >= -0.5)
        .map((t) => ({ n: Number(t.m![1]), top: t.top }));
      const first = Math.min(...thumbs.map((t) => t.top));
      return { items: thumbs.filter((t) => Math.abs(t.top - first) < 1).map((t) => t.n), y: first };
    });
  const frames = () => page.evaluate(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))));
  const settle = async () => {
    await frames();
    await frames();
  };
  // Part way down a row, so the row above is cut off at the top.
  await scroll.evaluate((el) => (el.scrollTop = 1500));
  await expect.poll(async () => (await topRow()).items.length).toBeGreaterThan(0);
  await settle();
  const before = await topRow();
  const n = before.items[0];
  const height = await scroll.evaluate((el) => el.scrollHeight);
  for (let trip = 0; trip < 3; trip++) {
    await page.setViewportSize({ width: 760, height: 800 });
    // Narrower, the grid has fewer columns and so more rows.
    await expect.poll(() => scroll.evaluate((el) => el.scrollHeight)).toBeGreaterThan(height);
    await settle();
    // The movie that was first in view is still in the first row in view.
    expect((await topRow()).items).toContain(n);
    // And back at the old width, the same row is in the same place again.
    await page.setViewportSize({ width: 1280, height: 800 });
    await expect.poll(() => scroll.evaluate((el) => el.scrollHeight)).toBeLessThan(height + 1);
    await settle();
    const after = await topRow();
    expect(after.items).toEqual(before.items);
    expect(Math.abs(after.y - before.y)).toBeLessThan(1);
  }
});

test("Open URL only takes something that can be an address", async ({ page }) => {
  await open(page, "home");
  await page.getByRole("button", { name: "Open URL" }).first().click();
  const dialog = page.getByRole("dialog", { name: "Open URL" });
  const input = dialog.getByRole("textbox", { name: "Stream address" });
  const play = dialog.getByRole("button", { name: "Play" });
  for (const bad of ["not a url at all", "hello", "foo:bar"]) {
    await input.fill(bad);
    await expect(play, bad).toBeDisabled();
  }
  for (const good of ["example.com/video.m3u8", "localhost:8080/live", "udp://@:1234", "rtsp://cam.local/stream"]) {
    await input.fill(good);
    await expect(play, good).toBeEnabled();
  }
  await input.fill("example.com/a.m3u8");
  await play.click();
  expect((await calls(page, "open")).at(-1)).toMatchObject({ uris: ["https://example.com/a.m3u8"] });
});

test("a stream opens with options, which are checked first", async ({ page }) => {
  await open(page, "home");
  await page.getByRole("button", { name: "Open URL" }).first().click();
  await page.getByRole("textbox", { name: "Stream address" }).fill("example.com/a.mp4");
  await page.getByRole("button", { name: "More options" }).click();
  const dialog = page.getByRole("dialog", { name: "Open with options" });
  const play = dialog.getByRole("button", { name: "Play", exact: true });
  await dialog.getByLabel("Start at").fill("1:30");
  await dialog.getByLabel("Stop at").fill("0:20");
  await expect(play).toBeDisabled();
  await expect(dialog.getByRole("alert")).toContainText("after the start time");
  await dialog.getByLabel("Stop at").fill("1:02:00");
  await dialog.getByLabel("Caching (ms)").fill("3000");
  await dialog.getByLabel("Advanced options").fill(":sout=#x");
  await play.click();
  // Refused by the app: still there to correct.
  await expect(page.locator(".notice.error")).toContainText("can't be used");
  await dialog.getByLabel("Advanced options").fill(":no-audio");
  await dialog.getByLabel("Address or file").fill('"C:\\Videos\\a b.mkv"');
  await dialog.getByLabel(/^Play another file along/).fill("/Music/a --b :c.mp3");
  await play.click();
  await expect(dialog).toHaveCount(0);
  expect((await calls(page, "open_with_options")).at(-1)).toEqual({
    uris: ["C:\\Videos\\a b.mkv"],
    slave: "/Music/a --b :c.mp3",
    options: ":file-caching=3000 :live-caching=3000 :disc-caching=3000 :network-caching=3000 :start-time=90 :stop-time=3720 :no-audio",
  });
});

test("a link's hint says where it's from, never its address, which can hold a key", async ({ page }) => {
  await open(page, "home");
  await page.evaluate(() => {
    const entry = { position: 60_000, length: 600_000, updated: 1_790_000_001, finished: false, thumb: null };
    window.__mock.history.push(
      { ...entry, uri: "https://links.example/secret-key/1.mkv", title: "From an add-on" },
      { ...entry, uri: "https://me:pass@www.films.example/1.mkv?key=secret", title: "Pasted" },
      { ...entry, uri: "http://[::1]:8080/1.mkv", title: "By number" },
      { ...entry, uri: "ftp://me:pass@nas.example/1.mkv", title: "Shared", finished: true },
    );
    window.__mock.emit("history://changed", null);
  });
  await expect(page.getByRole("button", { name: /^Play From an add-on/ })).toHaveAttribute("data-tip", "From the Finds add-on");
  await expect(page.getByRole("button", { name: /^Play Pasted/ })).toHaveAttribute("data-tip", "External link · films.example");
  await expect(page.getByRole("button", { name: /^Play By number/ })).toHaveAttribute("data-tip", "External link · [::1]");
  await expect(page.getByRole("button", { name: /^Play Shared/ })).toHaveAttribute("data-tip", "ftp://nas.example/1.mkv");
  await expect(page.getByRole("button", { name: /^Play Big Buck Bunny/ })).toHaveAttribute("data-tip", /Big Buck Bunny/);
});

test("Videos are searched and sorted, and the order is kept", async ({ page }) => {
  await open(page, "large-library");
  await page.getByRole("button", { name: /^Videos/ }).click();
  const search = page.getByRole("textbox", { name: "Search videos" });
  await search.fill("clip 2023");
  await expect(page.getByText("4 videos")).toBeVisible();
  await expect(page.getByText("Movie Clip 1", { exact: true })).toHaveCount(0);
  // What's played goes on with the folder.
  await search.fill("archive clip 3");
  await page.getByRole("button", { name: /Archive Clip 3/ }).first().click();
  expect((await calls(page, "open")).at(-1)).toMatchObject({ uris: ["/Archive/Archive 3.mp4", "/Archive/Archive 4.mp4"] });

  await search.fill("nosferatu");
  await expect(page.getByText("Nothing matches “nosferatu”")).toBeVisible();
  await search.press("Escape");
  await expect(page.getByText("Movie Clip 1", { exact: true })).toBeVisible();

  await page.getByLabel("Sort videos by").click();
  await page.getByRole("option", { name: "Longest" }).click();
  await page.reload();
  await page.getByRole("button", { name: /^Videos/ }).click();
  await expect(page.getByLabel("Sort videos by")).toContainText("Longest");
});

test("a video's menu opens with the mouse or the keyboard", async ({ page }) => {
  await open(page, "large-library");
  await page.getByRole("button", { name: /^Videos/ }).click();
  const tile = page.locator(".tile").first();
  const menu = page.getByRole("menu", { name: "Movie Clip 1" });
  await tile.click({ button: "right" });
  await menu.getByRole("menuitem", { name: /^Show in/ }).click();
  expect(await calls(page, "show_in_folder")).toEqual([{ path: "/Movies/Clip 1.mp4" }]);
  await expect(menu).toHaveCount(0);

  const button = tile.getByRole("button").first();
  await button.focus();
  await page.keyboard.press("Shift+F10");
  await expect(menu.getByRole("menuitem", { name: "Play" })).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(menu).toHaveCount(0);
  await expect(button).toBeFocused();
  await page.keyboard.press("Shift+F10");
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("Enter");
  expect((await calls(page, "open")).at(-1)).toMatchObject({ uris: ["/Movies/Clip 1.mp4"], play: false });
  await expect(page.getByText("Added to the queue")).toBeVisible();

  // Something opened from outside meanwhile: it isn't there on coming back.
  await tile.click({ button: "right" });
  await expect(menu).toBeVisible();
  await page.evaluate(() => window.__mock.setState({ state: "playing" }));
  await page.getByRole("button", { name: "Back to home" }).click();
  await expect(tile).toBeVisible();
  await expect(menu).toHaveCount(0);
});

test("something half watched can be added to the queue from its menu, and started from there", async ({ page }) => {
  await open(page, "home");
  const uri = "/media/Big Buck Bunny.mp4";
  await page.locator(".tile").first().click({ button: "right" });
  await page.getByRole("menuitem", { name: "Add to queue" }).click();
  expect(await calls(page, "open")).toEqual([{ uris: [uri], play: false }]);
  await page.evaluate((uri) => window.__mock.emit("player://playlist", { items: [{ uri: "/media/Sintel.mkv", title: "Sintel.mkv" }, { uri, title: "Big Buck Bunny.mp4" }], current: null, repeat: "off", shuffle: false }), uri);
  await page.getByRole("button", { name: "Play", exact: true }).click();
  expect(await calls(page, "play_index")).toEqual([{ index: 1 }]);
});

test("Add folder shows the folder and plays nothing, and removing one can be undone", async ({ page }) => {
  await open(page, "large-library");
  await page.evaluate(() => (window.__mock.picked = "/Users/me/Holidays"));
  await page.getByRole("button", { name: "Add folder" }).click();
  await expect(page.getByRole("heading", { name: "Holidays" })).toBeInViewport();
  expect(await calls(page, "library_add")).toEqual([{ path: "/Users/me/Holidays" }]);
  expect(await calls(page, "open")).toEqual([]);

  // From the keyboard, Undo is where the focus goes.
  await page.getByRole("button", { name: "Remove /Movies from library" }).press("Enter");
  await expect(page.getByRole("heading", { name: "Movies" })).toHaveCount(0);
  await expect(page.getByRole("button", { name: "Undo" })).toBeFocused();
  await page.keyboard.press("Enter");
  expect(await calls(page, "library_restore")).toEqual([{ path: "/Movies" }]);
  await expect(page.getByRole("heading", { name: "Movies" })).toHaveCount(1);
});

test("the sidebar's button says how far an update is, and restarts", async ({ page }) => {
  await open(page, "home");
  await expect.poll(() => calls(page, "update_state")).not.toEqual([]);
  const state = (status: string, progress: number | null = null) =>
    page.evaluate(([status, progress]) => window.__mock.emit("update://state", { status, version: "9.9.9", receiving: progress !== null, progress, byUser: true }), [status, progress] as const);
  // A check that was asked for is answered.
  await page.evaluate(() => window.__mock.emit("update://answer", { error: false, text: "ReVLC is up to date" }));
  await expect(page.getByRole("button", { name: /^Up to date/ })).toBeVisible();
  // Until something comes in, a download only connects.
  await state("downloading");
  await expect(page.getByRole("button", { name: "Connecting. Connecting to download ReVLC 9.9.9…" })).toBeVisible();
  await state("downloading", 0.25);
  await expect(page.getByRole("button", { name: "Downloading. Downloading ReVLC 9.9.9 (25%)" })).toBeVisible();
  await state("ready");
  await page.getByRole("button", { name: "Update ready. Restart to update to ReVLC 9.9.9" }).click();
  expect(await calls(page, "update_restart")).toHaveLength(1);
});
