import { test, expect, open, calls, isMacProject } from "./fixtures";
import type { Page } from "@playwright/test";

const lastCall = async (page: Page, cmd: string) => (await calls(page, cmd)).at(-1);

test.beforeEach(async ({ page }) => {
  await open(page, "playing");
  await expect(page.getByRole("button", { name: "Pause" })).toBeVisible();
});

test("the Pause button pauses, and flips to Play", async ({ page }) => {
  await page.getByRole("button", { name: "Pause" }).click();
  await expect(page.getByRole("button", { name: "Play", exact: true })).toBeVisible();
  expect(await calls(page, "toggle_pause")).toHaveLength(1);
});

test("keyboard shortcuts send the right commands", async ({ page }) => {
  const steps: [string, string, unknown][] = [
    ["Space", "toggle_pause", undefined],
    ["ArrowRight", "seek_by", { deltaMs: 5000 }],
    ["ArrowLeft", "seek_by", { deltaMs: -5000 }],
    ["Shift+ArrowRight", "seek_by", { deltaMs: 30000 }],
    ["ArrowUp", "set_volume", { volume: 105 }],
    ["m", "set_muted", { muted: true }],
    ["5", "seek", { ms: 298000 }],
    ["]", "set_rate", { rate: 1.25 }],
  ];
  for (const [key, cmd, args] of steps) {
    const before = (await calls(page, cmd)).length;
    await page.keyboard.press(key);
    await expect.poll(async () => (await calls(page, cmd)).length, { message: `${key} → ${cmd}` }).toBe(before + 1);
    if (args !== undefined) expect(await lastCall(page, cmd), `${key} → ${cmd}`).toEqual(args);
  }
});

test("a number given to an action runs it, and the button's hint has the key", async ({ page }) => {
  await page.evaluate(() => window.__mock.setSettings({ shortcuts: { mute: "1" } }));
  await page.keyboard.press("1");
  await expect.poll(() => lastCall(page, "set_muted")).toEqual({ muted: true });
  expect(await calls(page, "seek")).toEqual([]);
  await expect(page.getByRole("button", { name: /^(Mute|Unmute)$/ })).toHaveAttribute("data-tip", "Mute (1)");
  await page.keyboard.press("5");
  await expect.poll(() => lastCall(page, "seek")).toEqual({ ms: 298000 });
});

test("holding Space toggles once; holding → keeps seeking", async ({ page }) => {
  const press = (key: string, code: string, repeat: boolean) =>
    page.evaluate(([k, c, r]) => document.body.dispatchEvent(new KeyboardEvent("keydown", { key: k as string, code: c as string, repeat: r as boolean, bubbles: true })), [key, code, repeat]);
  await press(" ", "Space", false);
  await press(" ", "Space", true);
  await press(" ", "Space", true);
  expect(await calls(page, "toggle_pause")).toHaveLength(1);
  await press("ArrowRight", "ArrowRight", false);
  await press("ArrowRight", "ArrowRight", true);
  await press("ArrowRight", "ArrowRight", true);
  expect(await calls(page, "seek_by")).toHaveLength(3);
});

test("media information keeps focus inside, and Escape gives it back", async ({ page }) => {
  await page.getByRole("button", { name: "Settings" }).click();
  await page.getByRole("button", { name: /^More/ }).click();
  await page.getByRole("button", { name: /^Media information/ }).click();
  const dialog = page.getByRole("dialog", { name: "Media information" });
  await expect(dialog).toBeVisible();
  for (const key of ["Tab", "Shift+Tab"]) {
    for (let i = 0; i < 15; i++) {
      await page.keyboard.press(key);
      // Never on a control behind the dialog.
      const where = await page.evaluate(() => {
        const el = document.activeElement;
        return el?.closest("[role=dialog]") ? "dialog" : el?.outerHTML.slice(0, 80);
      });
      expect(where, `${key} #${i + 1}`).toBe("dialog");
    }
  }
  await page.getByRole("tab", { name: "Codec" }).click();
  await expect(dialog).toContainText("H.264");
  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
});

test("Settings over another dialog keeps Tab working", async ({ page }) => {
  await page.evaluate(() => window.__mock.emit("menu://action", "mediaInfo"));
  await expect(page.getByRole("dialog", { name: "Media information" })).toBeVisible();
  await page.evaluate(() => window.__mock.emit("ui://open-settings", null));
  const settings = page.getByRole("dialog", { name: "Settings" });
  await expect(settings).toBeVisible();
  const focused = () => page.evaluate(() => document.activeElement?.getAttribute("aria-label") ?? document.activeElement?.textContent?.trim());
  const seen = new Set<string | undefined>();
  for (let i = 0; i < 4; i++) {
    await page.keyboard.press("Tab");
    await expect(settings.locator(":focus")).toHaveCount(1);
    seen.add(await focused());
  }
  expect(seen.size).toBeGreaterThan(2);
});

test("shuffle and repeat show that they're on", async ({ page }) => {
  await page.getByRole("button", { name: "Up next" }).click();
  for (const [name, on] of [["Shuffle", { shuffle: true }], [/^Repeat/, { repeat: "all" }]] as const) {
    const button = page.getByRole("button", { name });
    const looks = () => button.evaluate((el) => [getComputedStyle(el).backgroundColor, getComputedStyle(el, "::after").height]);
    await expect(button).toHaveAttribute("aria-pressed", "false");
    const off = await looks();
    await page.evaluate((mode) => window.__mock.emit("player://playlist", { items: [], current: null, repeat: "off", shuffle: false, ...mode }), on);
    await expect(button).toHaveAttribute("aria-pressed", "true");
    const now = await looks();
    // A background and a line, whatever the accent colour is.
    expect(now[0]).not.toBe(off[0]);
    expect(now[1]).toBe("2px");
  }
});

test("the shortcut list names this platform's keys", async ({ page }, info) => {
  await page.keyboard.press("?");
  const help = page.getByRole("dialog", { name: "Keyboard shortcuts" });
  await expect(help).toBeVisible();
  const text = await help.innerText();
  if (isMacProject(info.project.name)) {
    expect(text).toContain("⌘");
    expect(text).toContain("Return");
  } else {
    expect(text).toContain("Ctrl+");
    expect(text).toContain("Enter");
    expect(text).not.toContain("Return");
    expect(text).not.toContain("⌘");
  }
});

test("a stalled stream is announced as Buffering", async ({ page }) => {
  // The mock's clock stands still, which the player reads as a stall.
  const status = page.getByRole("status").filter({ hasText: /^(Buffering)?$/ });
  await expect(status).toHaveText("Buffering");
  // The same live region, emptied, so the next stall is announced too.
  await status.evaluate((el) => ((window as unknown as { region: Element }).region = el));
  await page.getByRole("button", { name: "Pause" }).click();
  await expect(page.getByRole("button", { name: "Play", exact: true })).toBeVisible();
  expect(await page.evaluate(() => {
    const el = (window as unknown as { region: Element }).region;
    return { connected: el.isConnected, text: el.textContent };
  })).toEqual({ connected: true, text: "" });
});

test("Space and Return press the button the keyboard is on, not play or pause", async ({ page }, info) => {
  // Tab from Next reaches Mute: Space is that button's. (On a Mac, WebKit's
  // plain Tab skips buttons.)
  await page.getByRole("button", { name: "Next", exact: true }).focus();
  await page.keyboard.press(isMacProject(info.project.name) && process.platform === "darwin" ? "Alt+Tab" : "Tab");
  await expect(page.getByRole("button", { name: "Mute" })).toBeFocused();
  await page.keyboard.press("Space");
  await expect.poll(() => calls(page, "set_muted")).toHaveLength(1);
  expect(await calls(page, "toggle_pause")).toHaveLength(0);
});

test("Space after clicking a button still pauses", async ({ page }) => {
  await page.getByRole("button", { name: "Mute" }).click();
  await page.keyboard.press("Space");
  await expect.poll(() => calls(page, "toggle_pause")).toHaveLength(1);
  expect(await calls(page, "set_muted")).toHaveLength(1);
});

test("clicking Subtitles and closing the menu leaves Space pausing with no focused button", async ({ page }) => {
  await page.evaluate(() => {
    const subtitles = [{ id: -1, name: "Disable" }, { id: 3, name: "Track 1 - [English]" }];
    window.__mock.emit("player://tracks", { audio: [], audioCurrent: -1, video: [], videoCurrent: -1, subtitles, subtitleCurrent: -1, teletext: false, teletextOn: false });
  });
  const button = page.locator(".player").getByRole("button", { name: "Subtitles", exact: true });
  const menu = page.getByRole("dialog", { name: "Subtitles" });
  const noButtonFocused = async (label: string) => {
    await expect(button, label).not.toBeFocused();
    expect(await button.evaluate((el) => el.matches(":focus-visible")), `${label}: :focus-visible`).toBe(false);
    expect(await page.evaluate(() => document.activeElement === document.body), `${label}: activeElement is body`).toBe(true);
    expect(await page.locator(":focus-visible").count(), `${label}: nothing :focus-visible`).toBe(0);
    await expect(menu, `${label}: menu stays closed`).toHaveCount(0);
  };

  let pauses = 0;

  // 1. Open and close by clicking the Subtitles button again.
  await button.click();
  await expect(menu).toBeVisible();
  await button.click();
  await expect(menu).toHaveCount(0);
  await page.keyboard.press("Space");
  await expect.poll(() => calls(page, "toggle_pause")).toHaveLength(++pauses);
  await noButtonFocused("toggle click");

  // 2. Open by click, close by clicking outside on the video.
  await button.click();
  await expect(menu).toBeVisible();
  await page.locator(".player").click({ position: { x: 640, y: 400 } });
  await expect(menu).toHaveCount(0);
  await page.keyboard.press("Space");
  await expect.poll(() => calls(page, "toggle_pause")).toHaveLength(++pauses);
  await noButtonFocused("outside click");

  // 3. Open by click, close with Escape.
  await button.click();
  await expect(menu).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(menu).toHaveCount(0);
  await page.keyboard.press("Space");
  await expect.poll(() => calls(page, "toggle_pause")).toHaveLength(++pauses);
  await noButtonFocused("Escape");

  // 4. Open by click, pick a subtitle track by mouse, close by clicking outside, then Space and arrows.
  await button.click();
  await expect(menu).toBeVisible();
  await menu.getByRole("radio", { name: "English" }).click();
  await expect.poll(() => lastCall(page, "set_subtitle_track")).toEqual({ id: 3 });
  await page.locator(".player").click({ position: { x: 640, y: 400 } });
  await expect(menu).toHaveCount(0);
  await page.keyboard.press("Space");
  await expect.poll(() => calls(page, "toggle_pause")).toHaveLength(++pauses);
  await page.keyboard.press("ArrowRight");
  await expect.poll(() => lastCall(page, "seek_by")).toEqual({ deltaMs: 5000 });
  await noButtonFocused("pick track then outside click");
});

test("clicking player controls and sliders leaves shortcuts working without focusing buttons", async ({ page }) => {
  const assertClean = async (label: string) => {
    expect(await page.evaluate(() => document.activeElement === document.body), `${label}: activeElement is body`).toBe(true);
    expect(await page.locator(":focus-visible").count(), `${label}: nothing :focus-visible`).toBe(0);
  };

  let pauses = 0;
  let seeks = 0;

  // Mute button
  await page.getByRole("button", { name: "Mute", exact: true }).click();
  await page.keyboard.press("Space");
  await expect.poll(() => calls(page, "toggle_pause")).toHaveLength(++pauses);
  await page.keyboard.press("ArrowRight");
  await expect.poll(() => calls(page, "seek_by")).toHaveLength(++seeks);
  await assertClean("Mute");

  // Fullscreen button
  await page.getByRole("button", { name: "Fullscreen", exact: true }).click();
  await expect(page.getByRole("button", { name: "Exit fullscreen", exact: true })).toBeVisible();
  await page.keyboard.press("Space");
  await expect.poll(() => calls(page, "toggle_pause")).toHaveLength(++pauses);
  await page.keyboard.press("ArrowLeft");
  await expect.poll(() => calls(page, "seek_by")).toHaveLength(++seeks);
  await assertClean("Fullscreen");

  // Settings menu opened by mouse and closed by clicking outside or Escape
  const settingsBtn = page.locator(".player").getByRole("button", { name: "Settings", exact: true });
  const settingsMenu = page.getByRole("dialog", { name: "Settings" });
  await settingsBtn.click();
  await expect(settingsMenu).toBeVisible();
  await page.locator(".player").click({ position: { x: 640, y: 400 } });
  await expect(settingsMenu).toHaveCount(0);
  await page.keyboard.press("Space");
  await expect.poll(() => calls(page, "toggle_pause")).toHaveLength(++pauses);
  await expect(settingsMenu).toHaveCount(0);
  await assertClean("Settings outside click");

  await settingsBtn.click();
  await expect(settingsMenu).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(settingsMenu).toHaveCount(0);
  await page.keyboard.press("Space");
  await expect.poll(() => calls(page, "toggle_pause")).toHaveLength(++pauses);
  await expect(settingsMenu).toHaveCount(0);
  await assertClean("Settings Escape");

  // Up next button (open and close)
  const queueBtn = page.getByRole("button", { name: "Up next", exact: true });
  await queueBtn.click();
  await expect(page.getByRole("complementary", { name: "Up next" })).toBeVisible();
  await queueBtn.click();
  await expect(page.getByRole("complementary", { name: "Up next" })).toHaveCount(0);
  await page.keyboard.press("Space");
  await expect.poll(() => calls(page, "toggle_pause")).toHaveLength(++pauses);
  await assertClean("Up next");

  // SeekBar click
  const seek = page.getByRole("slider", { name: "Seek" });
  const seekBox = (await seek.boundingBox())!;
  await page.mouse.click(seekBox.x + seekBox.width / 2, seekBox.y + seekBox.height / 2);
  await expect.poll(() => calls(page, "seek")).toHaveLength(1);
  await page.keyboard.press("Space");
  await expect.poll(() => calls(page, "toggle_pause")).toHaveLength(++pauses);
  await assertClean("SeekBar");

  // Volume range slider drag
  const volumeGroup = page.locator(".player .volume");
  await volumeGroup.hover();
  const volumeSlider = page.getByRole("slider", { name: "Volume" });
  await expect.poll(async () => (await volumeSlider.boundingBox())?.width ?? 0).toBeGreaterThan(20);
  const volBox = (await volumeSlider.boundingBox())!;
  await page.mouse.move(volBox.x + volBox.width * 0.3, volBox.y + volBox.height / 2);
  await page.mouse.down();
  await page.mouse.move(volBox.x + volBox.width * 0.7, volBox.y + volBox.height / 2, { steps: 3 });
  await page.mouse.up();
  await page.keyboard.press("Space");
  await expect.poll(() => calls(page, "toggle_pause")).toHaveLength(++pauses);
  await page.keyboard.press("ArrowRight");
  await expect.poll(() => calls(page, "seek_by")).toHaveLength(++seeks);
  await assertClean("Volume slider");
});

test("keyboard Tab navigation to Subtitles opens the menu and restores focus on Escape", async ({ page }, info) => {
  const tabKey = isMacProject(info.project.name) && process.platform === "darwin" ? "Alt+Tab" : "Tab";
  const timeBtn = page.locator(".player button.time");
  const subtitlesBtn = page.locator(".player").getByRole("button", { name: "Subtitles", exact: true });
  const menu = page.getByRole("dialog", { name: "Subtitles" });

  await timeBtn.focus();
  await page.keyboard.press(tabKey);
  await expect(subtitlesBtn).toBeFocused();
  expect(await subtitlesBtn.evaluate((el) => el.matches(":focus-visible"))).toBe(true);

  // Space opens the keyboard-focused Subtitles button instead of pausing.
  await page.keyboard.press("Space");
  await expect(menu).toBeVisible();
  await expect(menu).toBeFocused();
  expect(await calls(page, "toggle_pause")).toHaveLength(0);

  // Escape closes the menu and restores focus (and keyboard activation) to Subtitles.
  await page.keyboard.press("Escape");
  await expect(menu).toHaveCount(0);
  await expect(subtitlesBtn).toBeFocused();
  expect(await subtitlesBtn.evaluate((el) => el.matches(":focus-visible"))).toBe(true);

  // Space still reopens Subtitles rather than pausing playback.
  await page.keyboard.press("Space");
  await expect(menu).toBeVisible();
  expect(await calls(page, "toggle_pause")).toHaveLength(0);

  // Escape again, then Enter reopens Subtitles as well.
  await page.keyboard.press("Escape");
  await expect(menu).toHaveCount(0);
  await expect(subtitlesBtn).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(menu).toBeVisible();
  expect(await calls(page, "toggle_pause")).toHaveLength(0);
});

test("arrow keys in a dialog stay in it, not the player", async ({ page }) => {
  await page.keyboard.press("?");
  const help = page.getByRole("dialog", { name: "Keyboard shortcuts" });
  await expect(help.getByLabel("Search shortcuts")).toBeFocused();
  // They scroll the list, from its search box too.
  const list = help.getByRole("region", { name: "Shortcuts" });
  await page.keyboard.press("PageDown");
  await expect.poll(() => list.evaluate((el) => el.scrollTop)).toBeGreaterThan(0);
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("ArrowUp");
  expect(await calls(page, "set_volume"), "the arrow keys went to the player").toEqual([]);
  await page.keyboard.press("Escape");
  await expect(help).toHaveCount(0);
});

test("the shortcut list can be searched, and gives the focus back", async ({ page }) => {
  await page.evaluate(() => window.__mock.setSettings({ shortcuts: { mute: "Y" } }));
  const mute = page.getByRole("button", { name: "Mute" });
  await mute.focus();
  await page.keyboard.press("?");
  const help = page.getByRole("dialog", { name: "Keyboard shortcuts" });
  await expect(help.getByRole("heading", { level: 3 })).toHaveText(["Playback", "Audio", "Video", "Subtitles", "App", "Fixed"]);
  await page.keyboard.type("mute");
  await expect(help.locator("dl > div")).toHaveText(["MuteY"]);
  await help.getByRole("button", { name: "Close" }).click();
  await expect(help).toHaveCount(0);
  await expect(mute).toBeFocused();
  expect(await calls(page, "toggle_pause")).toHaveLength(0);
});

test("a click on the video pauses; a double click goes fullscreen without pausing", async ({ page }) => {
  const video = page.locator(".player");
  await video.click({ position: { x: 640, y: 400 } });
  await expect.poll(() => calls(page, "toggle_pause")).toHaveLength(1);
  await expect(page.getByRole("button", { name: "Play", exact: true })).toBeVisible();
  await video.dblclick({ position: { x: 640, y: 400 } });
  await expect.poll(() => calls(page, "plugin:window|set_fullscreen")).toEqual([expect.objectContaining({ value: true })]);
  // The pause waits to see whether a second click follows; it never comes.
  await page.waitForTimeout(500);
  expect(await calls(page, "toggle_pause")).toHaveLength(1);
});

test("closing a video leaves the fullscreen it was in, and Home's own has a way out", async ({ page }, info) => {
  const home = page.getByRole("complementary").getByRole("button", { name: "Home", exact: true });
  const asked = async () => (await calls(page, "plugin:window|set_fullscreen")).map((c) => (c as { value: boolean }).value);
  await page.keyboard.press("f");
  await expect(page.getByRole("button", { name: "Exit fullscreen" })).toBeVisible();
  // The next in the queue, or saying what didn't play, stays in it.
  await page.evaluate(() => window.__mock.setState({ state: "ended" }));
  await page.evaluate(() => window.__mock.setState({ state: "opening" }));
  await page.waitForTimeout(300);
  expect(await asked()).toEqual([true]);
  await page.getByRole("button", { name: "Back to home" }).click();
  await expect(home).toBeVisible();
  await expect.poll(asked).toEqual([true, false]);

  await page.keyboard.press("f");
  await expect.poll(asked).toEqual([true, false, true]);
  if (!isMacProject(info.project.name)) {
    await page.getByRole("button", { name: "Exit fullscreen" }).click();
    await expect.poll(asked).toEqual([true, false, true, false]);
    await expect(page.getByRole("button", { name: "Maximise" })).toBeVisible();
  }
});

test("however fullscreen is entered or left, the player knows", async ({ page }) => {
  // None of these resizes the window (see the mock).
  const [on, off] = ["Exit fullscreen", "Fullscreen"].map((name) => page.getByRole("button", { name, exact: true }));
  const ways = [
    () => page.keyboard.press("f"),
    () => page.locator(".player").dblclick({ position: { x: 640, y: 400 } }),
    () => page.evaluate(() => window.__mock.emit("menu://action", "fullscreen")),
  ];
  for (const toggle of ways) {
    await toggle();
    await expect(on).toBeVisible();
    await toggle();
    await expect(off).toBeVisible();
  }
  await page.evaluate(() => window.__mock.setSettings({ startFullscreen: true }));
  await expect(on).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(off).toBeVisible();
  // From outside, such as the green button on a Mac.
  await page.evaluate(() => {
    window.__mock.answers["plugin:window|is_fullscreen"] = true;
    return window.__mock.emit("tauri://resize", { width: innerWidth, height: innerHeight });
  });
  await expect(on).toBeVisible();
});

test("\"Start in fullscreen\" also applies to a video opened again, but not each time it repeats", async ({ page }) => {
  const asked = async () => (await calls(page, "plugin:window|set_fullscreen")).map((c) => (c as { value: boolean }).value);
  const state = (state: string) => page.evaluate((state) => window.__mock.setState({ state, hasVideo: true }), state);
  await page.evaluate(() => window.__mock.setSettings({ startFullscreen: true }));
  await expect.poll(asked).toEqual([true]);
  await page.keyboard.press("Escape");
  await expect.poll(asked).toEqual([true, false]);
  await state("ended");
  await state("playing");
  await page.waitForTimeout(300);
  expect(await asked()).toEqual([true, false]);
  await page.getByRole("button", { name: "Back to home" }).click();
  await expect(page.getByRole("complementary").getByRole("button", { name: "Home", exact: true })).toBeVisible();
  await state("playing");
  await expect.poll(asked).toEqual([true, false, true]);
});

test("the seek bar leaves shortcuts with Alt to the player", async ({ page }) => {
  await page.getByRole("slider", { name: "Seek" }).focus();
  const seeks = (await calls(page, "seek_by")).length;
  await page.keyboard.press("Alt+ArrowRight");
  await page.keyboard.press("ArrowRight");
  await expect.poll(async () => (await calls(page, "seek_by")).length).toBe(seeks + 1);
});

test("a click on the video that closes a menu doesn't pause", async ({ page }) => {
  await page.getByRole("button", { name: "Settings" }).click();
  await expect(page.getByRole("dialog", { name: "Settings" })).toBeVisible();
  await page.locator(".player").click({ position: { x: 640, y: 400 } });
  await expect(page.getByRole("dialog", { name: "Settings" })).toHaveCount(0);
  await page.waitForTimeout(500);
  expect(await calls(page, "toggle_pause")).toHaveLength(0);
});

test("the menus are only on the home screen", async ({ page }, info) => {
  test.skip(isMacProject(info.project.name), "macOS uses the menu bar");
  const media = page.getByRole("button", { name: "Media", exact: true });
  await expect(media).toHaveCount(0);
  await page.getByRole("button", { name: "Back to home" }).click();
  await expect(media).toBeVisible();
});

test("one panel is open beside the video, clear of the control bar", async ({ page }) => {
  const action = (id: string) => page.evaluate((id) => window.__mock.emit("menu://action", id), id);
  await action("effects");
  await expect(page.getByRole("complementary", { name: "Effects and filters" })).toBeVisible();
  await page.getByRole("button", { name: "Up next" }).click();
  await expect(page.getByRole("complementary", { name: "Up next" })).toBeVisible();
  await expect(page.getByRole("complementary", { name: "Effects and filters" })).toHaveCount(0);
  await action("messages");
  await expect(page.getByRole("region", { name: "Messages" })).toBeVisible();
  await expect(page.getByRole("complementary", { name: "Up next" })).toHaveCount(0);
  await page.getByRole("button", { name: "Up next" }).click();
  // Its own button closes it again.
  await page.getByRole("button", { name: "Up next" }).click();
  await expect(page.getByRole("complementary", { name: "Up next" })).toHaveCount(0);
});

test("the player's menus are clear of the seek bar and the top row at every size", async ({ page }) => {
  for (const [width, height] of [[720, 450], [1280, 800], [1920, 1080]]) {
    await page.setViewportSize({ width, height });
    for (const name of ["Settings", "Subtitles"]) {
      await page.getByRole("button", { name, exact: true }).click();
      const menu = (await page.getByRole("dialog", { name }).boundingBox())!;
      const seek = (await page.locator(".seek").boundingBox())!;
      const top = (await page.getByRole("button", { name: "Back to home" }).boundingBox())!;
      expect(menu.y + menu.height, `${name}, ${width}x${height}`).toBeLessThan(seek.y);
      expect(menu.y, `${name}, ${width}x${height}`).toBeGreaterThan(top.y + top.height);
      await page.keyboard.press("Escape");
      await expect(page.getByRole("dialog", { name })).toHaveCount(0);
    }
  }
});

test("a dropdown opened with the mouse takes the keys, and Space doesn't pause", async ({ page }) => {
  await page.evaluate(() => window.__mock.emit("menu://action", "effects"));
  await page.getByRole("tab", { name: "Video" }).click();
  const flip = page.getByRole("combobox", { name: "Rotate / flip" });
  await flip.click();
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("Enter");
  await expect.poll(() => calls(page, "set_transform")).toHaveLength(1);
  await page.keyboard.press("Space");
  await expect(page.getByRole("listbox")).toBeVisible();
  // Only the list closes.
  await page.keyboard.press("Escape");
  await expect(page.getByRole("listbox")).toHaveCount(0);
  await expect(flip).toBeVisible();
  expect(await calls(page, "toggle_pause")).toHaveLength(0);
});

test("the settings menu works from the keyboard", async ({ page }) => {
  await page.getByRole("button", { name: "Settings" }).click();
  const menu = page.getByRole("dialog", { name: "Settings" });
  await expect(menu).toBeFocused();
  await page.keyboard.press("ArrowDown");
  await expect(menu.getByRole("button", { name: /^Playback speed/ })).toBeFocused();
  await page.keyboard.press("ArrowRight");
  await expect(menu.getByRole("radio", { name: "Normal" })).toBeFocused();
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("Enter");
  await expect.poll(() => calls(page, "set_rate")).toHaveLength(1);
  // Esc goes back a step, then closes.
  await page.keyboard.press("Escape");
  await expect(menu.getByRole("button", { name: /^Playback speed/ })).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(menu).toHaveCount(0);
  expect(await calls(page, "set_volume"), "the arrow keys went to the player").toEqual([]);
});

test("the settings menu keeps uncommon options behind More and navigates back through nested pages", async ({ page }) => {
  await page.getByRole("button", { name: "Settings" }).click();
  const menu = page.getByRole("dialog", { name: "Settings" });

  // Root stays compact: primary playback options, More, and All settings.
  for (const name of [/^Playback speed/, /^Audio/, /^Video/, /^Crop and aspect/, /^Chapters/, /^Sleep timer/, /^More$/, /^All settings…/]) {
    await expect(menu.getByRole("button", { name })).toBeVisible();
  }
  for (const hidden of [/^A–B loop/, /^Bookmarks/, /^Remember for this video/, /^Take snapshot/, /^Record/, /^Stop recording/, /^Effects and filters/, /^Media information/, /^Add-ons…/]) {
    await expect(menu.getByRole("button", { name: hidden })).toHaveCount(0);
  }
  await expect(menu.getByRole("switch", { name: "Deinterlace" })).toHaveCount(0);

  // Drill into More via keyboard, then into A–B loop, then step back cleanly.
  const more = menu.getByRole("button", { name: /^More$/ });
  await more.focus();
  await page.keyboard.press("ArrowRight");
  await expect(menu.getByRole("button", { name: /^A–B loop/ })).toBeFocused();
  for (const name of [/^A–B loop/, /^Bookmarks/, /^Remember for this video/, /^Take snapshot/, /^Record/, /^Effects and filters/, /^Media information/, /^Add-ons…/]) {
    await expect(menu.getByRole("button", { name })).toBeVisible();
  }
  await expect(menu.getByRole("switch", { name: "Deinterlace" })).toBeVisible();

  await page.keyboard.press("ArrowRight");
  await expect(menu.getByRole("button", { name: "A–B loop", exact: true })).toBeVisible();
  await expect(menu.getByRole("button", { name: /^Set to/ }).first()).toBeFocused();
  // ArrowLeft returns from A–B loop to More (not root) and restores focus to A–B loop.
  await page.keyboard.press("ArrowLeft");
  await expect(menu.getByRole("button", { name: /^A–B loop/ })).toBeFocused();
  // Escape from More returns to root and restores focus to More; a second Escape closes.
  await page.keyboard.press("Escape");
  await expect(menu.getByRole("button", { name: /^More$/ })).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(menu).toHaveCount(0);
  expect([...(await calls(page, "set_volume")), ...(await calls(page, "seek_by"))]).toEqual([]);
});

test("Space presses the settings menu's rows for the keyboard, and pauses after a click", async ({ page }) => {
  const button = page.locator(".player").getByRole("button", { name: "Settings", exact: true });
  const menu = page.getByRole("dialog", { name: "Settings" });
  const more = menu.getByRole("button", { name: /^More$/ });
  const loop = menu.getByRole("button", { name: /^A–B loop/ });

  await button.click();
  await more.click();
  await expect(loop).toBeVisible();
  await expect(menu).toBeFocused();
  await page.keyboard.press("Space");
  await expect.poll(() => calls(page, "toggle_pause")).toHaveLength(1);
  await expect(loop).toBeVisible();

  // Back with Escape, the row it goes to is the keyboard's.
  await page.keyboard.press("Escape");
  await expect(more).toBeFocused();
  await page.keyboard.press("Space");
  await expect(loop).toBeFocused();
  expect(await calls(page, "toggle_pause")).toHaveLength(1);

  // To More with the arrow keys, and on with Return and Space only.
  await page.keyboard.press("Escape");
  await page.keyboard.press("End");
  await page.keyboard.press("ArrowUp");
  await expect(more).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(loop).toBeFocused();
  await page.keyboard.press("Space");
  await expect(menu.getByRole("button", { name: /^Set to/ }).first()).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(loop).toBeFocused();
  await page.keyboard.press("Space");
  await expect(menu.getByRole("button", { name: /^Set to/ }).first()).toBeFocused();
  expect(await calls(page, "toggle_pause")).toHaveLength(1);
});

test("active states behind More stay discoverable on the root menu", async ({ page }) => {
  await page.getByRole("button", { name: "Settings" }).click();
  const menu = page.getByRole("dialog", { name: "Settings" });
  const more = menu.getByRole("button", { name: /^More(\s|$)/ });
  await expect(more).toHaveText("More");

  // Single active option (A–B loop) shows its name on More.
  await page.evaluate(() => window.__mock.setState({ loopA: 10_000, loopB: 25_000 }));
  await expect(more).toContainText("A–B loop");

  // Turning on an effect/overlay too shows a count summary and lists all active items in the tooltip.
  await page.evaluate(() =>
    window.__mock.emit("player://effects", {
      equalizer: { enabled: false, preset: 0, preamp: 12, bands: Array(10).fill(0) },
      stereo: "stereo",
      adjust: { enabled: false, brightness: 1, contrast: 1, hue: 0, saturation: 1, gamma: 1 },
      logo: { enabled: false, file: "", position: 6, opacity: 255 },
      marquee: { enabled: true, text: "Live", position: 5, size: 0, color: 0xffffff, opacity: 255, timeout: 0 },
      zoom: 0,
      teletextTransparent: true,
      transform: "none",
      filters: {},
    }),
  );
  await expect(more).toContainText("2 active");
  await expect(more).toHaveAttribute("data-tip", "A–B loop · Effects");

  // Inside More, Effects and filters shows its active state and Deinterlace can be toggled.
  await more.click();
  await expect(menu.getByRole("button", { name: /^Effects and filters/ })).toContainText("On");
  await menu.getByRole("switch", { name: "Deinterlace" }).click();
  await expect(menu.getByRole("switch", { name: "Deinterlace" })).toHaveAttribute("aria-checked", "true");
  await page.keyboard.press("Escape");
  await expect(more).toContainText("3 active");
  await expect(more).toHaveAttribute("data-tip", "A–B loop · Effects · Deinterlace");

  // Re-entering More while Deinterlace is on still focuses the first row, not the Deinterlace switch.
  await page.keyboard.press("ArrowRight");
  await expect(menu.getByRole("button", { name: /^A–B loop/ })).toBeFocused();
  await page.keyboard.press("Escape");

  // Active recording surfaces Stop recording directly on root for one-click stop.
  await page.evaluate(() => window.__mock.emit("record://state", { on: true, since: Date.now() - 5000 }));
  const stopRec = menu.getByRole("button", { name: /^Stop recording/ });
  await expect(stopRec).toBeVisible();
  await stopRec.click();
  await expect.poll(() => calls(page, "record_toggle")).toHaveLength(1);
  await expect(menu).toHaveCount(0);
});

test("errors from the backend show as notices", async ({ page }) => {
  await page.evaluate(() => window.__mock.emit("player://notice", { kind: "error", text: "Could not play Sintel.mkv" }));
  await expect(page.getByText("Could not play Sintel.mkv")).toBeVisible();
});

test("the arrow keys go through tabs and choices, and leave the video alone", async ({ page }) => {
  await page.evaluate(() => window.__mock.emit("menu://action", "effects"));
  const tab = (name: string) => page.getByRole("tab", { name });
  await tab("Equaliser").focus();
  for (const [key, name] of [["ArrowRight", "Audio"], ["ArrowLeft", "Equaliser"], ["ArrowLeft", "Overlays"], ["Home", "Equaliser"], ["End", "Overlays"], ["ArrowDown", "Equaliser"]]) {
    await page.keyboard.press(key);
    await expect(tab(name)).toBeFocused();
    await expect(tab(name)).toHaveAttribute("aria-selected", "true");
  }
  await page.evaluate(() => window.__mock.emit("menu://action", "openDisc"));
  await page.getByRole("radio", { name: "DVD" }).focus();
  await page.keyboard.press("ArrowRight");
  await expect(page.getByRole("radio", { name: "Blu-ray" })).toBeChecked();
  expect([...(await calls(page, "seek_by")), ...(await calls(page, "set_volume"))]).toEqual([]);
});

test("effects: a filter switch sends the filter", async ({ page }) => {
  await page.getByRole("button", { name: "Settings" }).click();
  await page.getByRole("button", { name: /^More/ }).click();
  await page.getByRole("button", { name: /^Effects and filters/ }).click();
  const panel = page.getByRole("complementary", { name: "Effects and filters" });
  await expect(panel).toBeVisible();
  for (const tab of ["Equaliser", "Audio", "Colour", "Video", "Overlays"]) await expect(panel.getByRole("tab", { name: tab })).toBeVisible();
  await panel.getByRole("tab", { name: "Video" }).click();
  await panel.getByRole("switch", { name: "Invert colours" }).click();
  await expect.poll(() => calls(page, "set_filter")).toContainEqual({ id: "invert", filter: { enabled: true, values: {} } });
});

test("Up next lists the queue and removes an item", async ({ page }) => {
  await page.getByRole("button", { name: "Up next" }).click();
  const queue = page.getByRole("complementary", { name: "Up next" });
  await expect(queue).toContainText("Sintel");
  await queue.getByRole("button", { name: "Remove Sintel.mkv" }).click();
  await expect.poll(() => calls(page, "playlist_remove")).toEqual([{ index: 1 }]);
  // Added to the end, leaving what's playing alone.
  await page.evaluate(() => (window.__mock.answers["plugin:dialog|open"] = ["/media/New.mp4"]));
  await queue.getByRole("button", { name: "Add" }).click();
  await expect.poll(() => calls(page, "open")).toEqual([{ uris: ["/media/New.mp4"], play: false }]);
});

test("clearing the queue keeps what's playing, and can be undone", async ({ page }) => {
  await page.getByRole("button", { name: "Up next" }).click();
  const queue = page.getByRole("complementary", { name: "Up next" });
  await queue.getByRole("button", { name: "Clear queue" }).click();
  await expect(queue).not.toContainText("Sintel");
  await expect(queue).toContainText("Big Buck Bunny");
  await expect(queue.getByRole("button", { name: "Clear queue" })).toBeDisabled();
  await page.getByRole("button", { name: "Undo" }).click();
  await expect(queue).toContainText("Sintel");
  // Cleared twice, each time has its own Undo, even in the same words.
  await queue.getByRole("button", { name: "Clear queue" }).click();
  await expect(page.getByRole("button", { name: "Undo" })).toHaveCount(1);
  await page.evaluate(() => (window as unknown as { __TAURI_INTERNALS__: { invoke: (cmd: string, args: object) => Promise<unknown> } }).__TAURI_INTERNALS__.invoke("playlist_restore", { id: 2 }));
  await queue.getByRole("button", { name: "Clear queue" }).click();
  await expect(page.getByRole("button", { name: "Undo" })).toHaveCount(2);
  await page.getByRole("button", { name: "Undo" }).last().click();
  expect((await calls(page, "playlist_restore")).at(-1)).toEqual({ id: 3 });
  await page.getByRole("button", { name: "Undo" }).click();
  expect((await calls(page, "playlist_restore")).at(-1)).toEqual({ id: 2 });
});

test("every control has an accessible name", async ({ page }) => {
  const unnamed = await page.evaluate(() =>
    [...document.querySelectorAll<HTMLElement>("button, [role=button], input, [role=switch], [role=slider]")]
      .filter((el) => el.offsetParent !== null)
      .filter((el) => !(el.getAttribute("aria-label") || el.getAttribute("aria-labelledby") || el.textContent?.trim() || el.getAttribute("title")))
      .map((el) => el.outerHTML.slice(0, 120)),
  );
  expect(unnamed).toEqual([]);
});

test("the player fits a minimum-size window", async ({ page }) => {
  await page.setViewportSize({ width: 720, height: 450 });
  for (const name of ["Pause", "Fullscreen", "Settings", "Up next", "Subtitles", "Mute"]) {
    // In the player's own controls: the title bar has a Subtitles menu too.
    const box = await page.locator(".player").getByRole("button", { name, exact: true }).boundingBox();
    expect(box, name).not.toBeNull();
    expect(box!.x + box!.width, `${name} right edge`).toBeLessThanOrEqual(720);
    expect(box!.y + box!.height, `${name} bottom edge`).toBeLessThanOrEqual(450);
  }
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(720);
});

test("the queue follows its changes, and catches up when one is missed", async ({ page }) => {
  const send = (event: string, payload: unknown) => page.evaluate(([e, p]) => window.__mock.emit(e as string, p), [event, payload] as const);
  const item = (n: number) => ({ uri: `/media/${n}.mp4`, title: `Film ${n}` });
  const change = (rev: number, d: object) => send("player://playlist-delta", { base: rev - 1, rev, ...d });
  await page.getByRole("button", { name: "Up next" }).click();
  const queue = page.getByRole("complementary", { name: "Up next" });
  const shown = async () => (await queue.innerText()).match(/Film \d( renamed)?/g);
  await send("player://playlist", { rev: 15, items: [1, 2, 3].map(item), current: 0, repeat: "off", shuffle: false });
  await expect.poll(shown).toEqual(["Film 1", "Film 2", "Film 3"]);
  await change(16, { op: "move", from: 2, to: 0, current: 1 });
  await change(17, { op: "title", index: 2, title: "Film 2 renamed" });
  await change(18, { op: "remove", index: 1, current: null });
  await expect.poll(shown).toEqual(["Film 3", "Film 2 renamed"]);
  // An older queue that arrives late changes nothing.
  await send("player://playlist", { rev: 17, items: [item(9)], current: 0, repeat: "off", shuffle: false });
  expect(await shown()).toEqual(["Film 3", "Film 2 renamed"]);
  expect(await calls(page, "playlist_snapshot")).toHaveLength(0);
  // One went missing: the whole queue is asked for.
  await change(20, { op: "current", current: 1 });
  await expect(queue).toContainText("Sintel");
});

test("the window title ends on the newest file when replies come back out of order", async ({ page }, info) => {
  test.skip(isMacProject(info.project.name), "the order of events, not the browser: one project is enough");
  // Tauri runs each set_title on its own thread, so two quick ones can land
  // in either order. Found by the Cua suite on a slow Windows VM.
  const playlist = (current: number) => ({
    items: [{ uri: "/media/Big Buck Bunny.mp4", title: "Big Buck Bunny.mp4" }, { uri: "/media/Sintel.mkv", title: "Sintel.mkv" }],
    current, repeat: "off", shuffle: false,
  });
  await page.evaluate(() => (window.__mock.delays["plugin:window|set_title"] = [400]));
  await page.evaluate((p) => window.__mock.emit("player://playlist", p), playlist(1));
  await page.evaluate((p) => window.__mock.emit("player://playlist", p), playlist(0));
  const asked = async () => ((await calls(page, "plugin:window|set_title")).at(-1) as { value: string }).value;
  await expect.poll(asked).toContain("Big Buck Bunny");
  // Every reply in, then the window has the newest title, and titles were
  // sent one at a time.
  await page.waitForTimeout(600);
  expect(await page.evaluate(() => window.__mock.windowTitle())).toBe(await asked());
  expect(await page.evaluate(() => window.__mock.maxInFlight["plugin:window|set_title"])).toBe(1);
});

// Verified 16x9 RGB JPEG generated by Pillow (decodes cleanly in WebKit & Chromium).
const VALID_JPEG = Buffer.from(
  "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAUDBAQEAwUEBAQFBQUGBwwIBwcHBw8LCwkMEQ8SEhEPERETFhwXExQaFRERGCEYGh0dHx8fExciJCIeJBweHx7/2wBDAQUFBQcGBw4ICA4eFBEUHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh7/wAARCAAJABADASIAAhEBAxEB/8QAHwAAAQUBAQEBAQEAAAAAAAAAAAECAwQFBgcICQoL/8QAtRAAAgEDAwIEAwUFBAQAAAF9AQIDAAQRBRIhMUEGE1FhByJxFDKBkaEII0KxwRVS0fAkM2JyggkKFhcYGRolJicoKSo0NTY3ODk6Q0RFRkdISUpTVFVWV1hZWmNkZWZnaGlqc3R1dnd4eXqDhIWGh4iJipKTlJWWl5iZmqKjpKWmp6ipqrKztLW2t7i5usLDxMXGx8jJytLT1NXW19jZ2uHi4+Tl5ufo6erx8vP09fb3+Pn6/8QAHwEAAwEBAQEBAQEBAQAAAAAAAAECAwQFBgcICQoL/8QAtREAAgECBAQDBAcFBAQAAQJ3AAECAxEEBSExBhJBUQdhcRMiMoEIFEKRobHBCSMzUvAVYnLRChYkNOEl8RcYGRomJygpKjU2Nzg5OkNERUZHSElKU1RVVldYWVpjZGVmZ2hpanN0dXZ3eHl6goOEhYaHiImKkpOUlZaXmJmaoqOkpaanqKmqsrO0tba3uLm6wsPExcbHyMnK0tPU1dbX2Nna4uPk5ebn6Onq8vP09fb3+Pn6/9oADAMBAAIRAxEAPwCvRRRX5of0Kf/Z",
  "base64",
);

test("seek bar hover renders in-memory preview over custom protocol and focuses unready slots", async ({ page }) => {
  await page.route("http://scrub.localhost/**", (route) =>
    route.fulfill({ status: 200, contentType: "image/jpeg", body: VALID_JPEG }),
  );
  await page.evaluate(() => {
    window.__mock.scrubPrepare = () => ({
      run: 7,
      prefix: "http://scrub.localhost/7/",
      step: 2000,
      ready: [0],
    });
  });

  // Switch item so SeekBar's effect schedules a fresh scrub_prepare with our mock handler.
  await page.evaluate(() =>
    window.__mock.emit("player://playlist", {
      items: [{ uri: "/media/ClipA.mp4", title: "ClipA.mp4" }],
      current: 0,
      repeat: "off",
      shuffle: false,
    }),
  );
  await expect.poll(async () => (await calls(page, "scrub_prepare")).length, { timeout: 6000 }).toBeGreaterThanOrEqual(1);

  const seek = page.getByRole("slider", { name: "Seek" });
  // Wake the auto-hiding HUD if it faded during the 2.5s prepare delay, then hover exact midpoint
  // (length = 596_000 ms, midpoint = 298_000 ms -> expected slot = 149).
  await page.mouse.move(100, 100);
  await seek.hover();
  await expect(page.getByRole("status", { name: "Making preview" })).toBeVisible();
  await expect.poll(async () => (await calls(page, "scrub_focus")).length).toBeGreaterThanOrEqual(1);
  const focus = (await lastCall(page, "scrub_focus")) as { from: number; to: number };
  expect(focus.from).toBeLessThanOrEqual(149);
  expect(focus.to).toBeGreaterThanOrEqual(149);

  // Deliver slot 149 via player://scrub -> "Making preview" is replaced by a real decoded JPEG.
  await page.evaluate(() => window.__mock.emit("player://scrub", { run: 7, k: 149 }));
  const preview = page.getByRole("img", { name: "Seek preview" });
  await expect(preview).toBeVisible();
  await expect(preview).toHaveAttribute("src", /^http:\/\/scrub\.localhost\/7\/149\.jpg\?v=\d+$/);
  await expect.poll(() => preview.evaluate((el: HTMLImageElement) => el.naturalWidth)).toBe(16);
  await expect(page.getByRole("status", { name: "Making preview" })).toHaveCount(0);
});

test("a video that makes no previews goes back to showing just the time", async ({ page }) => {
  await page.evaluate(() => {
    window.__mock.scrubPrepare = () => ({ run: 8, prefix: "http://scrub.localhost/8/", step: 2000, ready: [] });
  });
  await page.evaluate(() =>
    window.__mock.emit("player://playlist", {
      items: [{ uri: "https://example.com/film.mkv", title: "film.mkv" }],
      current: 0,
      repeat: "off",
      shuffle: false,
    }),
  );
  await expect.poll(async () => (await calls(page, "scrub_prepare")).length, { timeout: 6000 }).toBeGreaterThanOrEqual(1);
  await page.mouse.move(100, 100);
  await page.getByRole("slider", { name: "Seek" }).hover();
  await expect(page.getByRole("status", { name: "Making preview" })).toBeVisible();

  // The core finds it can't make any (no range requests, say).
  await page.evaluate(() => window.__mock.emit("player://scrub-failed", { run: 8 }));
  await page.mouse.move(100, 100);
  await page.getByRole("slider", { name: "Seek" }).hover();
  const tip = page.locator(".seek .hint");
  await expect(tip).toBeVisible();
  await expect(tip).not.toHaveClass(/framed/);
  await expect(page.getByRole("status", { name: "Making preview" })).toHaveCount(0);
});

test("Escape in precise seeking leaves the video as it was, playing or paused", async ({ page }) => {
  await page.route("http://scrub.localhost/**", (route) => route.fulfill({ status: 200, contentType: "image/jpeg", body: VALID_JPEG }));
  await page.evaluate(() => {
    window.__mock.scrubPrepare = () => ({ run: 9, prefix: "http://scrub.localhost/9/", step: 2000, ready: [149] });
    void window.__mock.emit("player://playlist", { items: [{ uri: "/media/ClipC.mp4", title: "ClipC.mp4" }], current: 0, repeat: "off", shuffle: false });
  });
  const seek = page.getByRole("slider", { name: "Seek" });
  await page.mouse.move(100, 100);
  await seek.hover();
  await expect.poll(async () => (await calls(page, "scrub_prepare")).length, { timeout: 6000 }).toBeGreaterThanOrEqual(1);
  const box = (await seek.boundingBox())!;
  const pullUp = async () => {
    await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
    await page.mouse.down();
    await page.mouse.move(box.x + box.width / 2, box.y - 80, { steps: 8 });
    await page.mouse.up();
    await expect(page.locator(".strip:not(.peek)")).toBeVisible();
  };
  // In front of the panels, whichever is open.
  const close = page.getByRole("button", { name: "Close precise seeking" });
  for (const panel of ["queue", "messages"]) {
    await page.evaluate((id) => window.__mock.emit("menu://action", id), panel);
    await expect(page.locator(`.${panel}`)).toBeVisible();
    await pullUp();
    await close.click({ trial: true });
    await page.keyboard.press("Escape");
    await page.evaluate((id) => window.__mock.emit("menu://action", id), panel);
  }
  await pullUp();
  await expect(page.getByRole("button", { name: "Play", exact: true })).toBeVisible();
  // The arrow keys move the chosen spot, not the video under it.
  const spot = page.locator(".strip .when");
  await expect(spot).toHaveText("4:58");
  await page.keyboard.press("ArrowRight");
  await expect(spot).toHaveText("5:03");
  await expect(page.locator(".time")).toHaveText("5:03 / 9:56");
  await page.keyboard.press("ArrowLeft");
  await page.keyboard.press("ArrowLeft");
  await expect(spot).toHaveText("4:53");
  await page.keyboard.press("5");
  await expect(spot).toHaveText("4:58");
  await page.evaluate(() => window.__mock.emit("menu://action", "jumpToTime"));
  await page.getByRole("dialog").getByRole("textbox").fill("4:53");
  await page.keyboard.press("Enter");
  await expect(spot).toHaveText("4:53");
  await page.keyboard.press("Shift+N");
  await expect(spot).toHaveText("5:00");
  await page.keyboard.press("Shift+P");
  await expect(spot).toHaveText("0:00");
  await page.keyboard.press("Escape");
  await expect(page.getByRole("button", { name: "Pause", exact: true })).toBeVisible();
  await expect(page.locator(".time")).toHaveText("0:12 / 9:56");
  expect([...(await calls(page, "seek_by")), ...(await calls(page, "seek")), ...(await calls(page, "set_chapter"))]).toEqual([]);

  await page.getByRole("button", { name: "Pause", exact: true }).click();
  await expect(page.getByRole("button", { name: "Play", exact: true })).toBeVisible();
  const before = (await calls(page, "toggle_pause")).length;
  await pullUp();
  await page.keyboard.press("Escape");
  await expect(page.locator(".strip:not(.peek)")).toHaveCount(0);
  expect(await calls(page, "toggle_pause")).toHaveLength(before);
  await expect(page.getByRole("button", { name: "Play", exact: true })).toBeVisible();
});

test("early scrub events buffer during prepare and cancelled prepares are discarded", async ({ page }, info) => {
  test.skip(isMacProject(info.project.name), "the order of events, not the browser: one project is enough");
  await page.route("http://scrub.localhost/**", (route) =>
    route.fulfill({ status: 200, contentType: "image/jpeg", body: VALID_JPEG }),
  );
  // Install a manual deferred-promise controller so we control exact ordering with zero wall-clock races.
  await page.evaluate(() => {
    const w = window as unknown as {
      __resolvers: Record<number, (val: unknown) => void>;
      __mode: "defer" | "immediate";
      __nextRun: number;
    };
    w.__resolvers = {};
    w.__mode = "defer";
    w.__nextRun = 10;
    window.__mock.scrubPrepare = () => {
      const run = ++w.__nextRun;
      if (w.__mode === "immediate") {
        return { run, prefix: `http://scrub.localhost/${run}/`, step: 2000, ready: [149] };
      }
      return new Promise((resolve) => {
        w.__resolvers[run] = resolve as (val: unknown) => void;
      });
    };
  });

  // Phase A: Early event arrives while scrub_prepare (run 11) is still unresolved.
  await page.evaluate(() =>
    window.__mock.emit("player://playlist", {
      items: [{ uri: "/media/Early.mp4", title: "Early.mp4" }],
      current: 0,
      repeat: "off",
      shuffle: false,
    }),
  );
  await expect.poll(() => page.evaluate(() => 11 in (window as unknown as { __resolvers: Record<number, unknown> }).__resolvers), { timeout: 6000 }).toBe(true);

  const seek = page.getByRole("slider", { name: "Seek" });
  await page.mouse.move(100, 100);
  await seek.hover();
  // Emit slot 149 BEFORE run 11 resolves -> must buffer in #scrubPending, NOT render yet.
  await page.evaluate(() => window.__mock.emit("player://scrub", { run: 11, k: 149 }));
  await expect(page.getByRole("img", { name: "Seek preview" })).toHaveCount(0);

  // Now resolve run 11 with ready: [] -> buffered slot 149 immediately renders with naturalWidth > 0.
  await page.evaluate(() => {
    const r = (window as unknown as { __resolvers: Record<number, (v: unknown) => void> }).__resolvers[11];
    r({ run: 11, prefix: "http://scrub.localhost/11/", step: 2000, ready: [] });
  });
  const preview = page.getByRole("img", { name: "Seek preview" });
  await expect(preview).toBeVisible();
  await expect(preview).toHaveAttribute("src", /^http:\/\/scrub\.localhost\/11\/149\.jpg\?v=\d+$/);
  await expect.poll(() => preview.evaluate((el: HTMLImageElement) => el.naturalWidth)).toBe(16);

  // Phase B: Switch to ClipB (deferred run 12), then switch to ClipC (immediate run 13) while
  // playback remains active. Resolving stale run 12 WITH ready: [149] + stale event must NOT
  // overwrite run 13's rendered preview.
  await page.evaluate(() =>
    window.__mock.emit("player://playlist", {
      items: [{ uri: "/media/ClipB.mp4", title: "ClipB.mp4" }],
      current: 0,
      repeat: "off",
      shuffle: false,
    }),
  );
  await expect.poll(() => page.evaluate(() => 12 in (window as unknown as { __resolvers: Record<number, unknown> }).__resolvers), { timeout: 6000 }).toBe(true);

  const cancelsBeforeSwitch = (await calls(page, "scrub_cancel")).length;
  await page.evaluate(() => {
    (window as unknown as { __mode: string }).__mode = "immediate";
    window.__mock.emit("player://playlist", {
      items: [{ uri: "/media/ClipC.mp4", title: "ClipC.mp4" }],
      current: 0,
      repeat: "off",
      shuffle: false,
    });
  });
  await expect.poll(async () => (await calls(page, "scrub_cancel")).length).toBeGreaterThan(cancelsBeforeSwitch);
  await expect.poll(async () => (await calls(page, "scrub_prepare")).length, { timeout: 6000 }).toBeGreaterThanOrEqual(3);

  await page.mouse.move(100, 100);
  await seek.hover();
  await expect(preview).toHaveAttribute("src", /^http:\/\/scrub\.localhost\/13\/149\.jpg\?v=\d+$/);

  // Release stale run 12 with ready: [149] AND send a stale run 12 frame event -> run 13 must stay rendered.
  await page.evaluate(() => {
    const r = (window as unknown as { __resolvers: Record<number, (v: unknown) => void> }).__resolvers[12];
    r({ run: 12, prefix: "http://scrub.localhost/12/", step: 2000, ready: [149] });
    window.__mock.emit("player://scrub", { run: 12, k: 149 });
  });
  await page.waitForTimeout(100);
  await expect(preview).toHaveAttribute("src", /^http:\/\/scrub\.localhost\/13\/149\.jpg\?v=\d+$/);
  await expect.poll(() => preview.evaluate((el: HTMLImageElement) => el.naturalWidth)).toBe(16);
});

test("a menu command chosen over Settings closes it, so its dialog shows", async ({ page }) => {
  await page.getByRole("button", { name: "Settings" }).click();
  await page.getByRole("button", { name: /^All settings…/ }).click();
  await expect(page.getByRole("dialog", { name: "Settings" })).toBeVisible();
  // The macOS menu bar (⌘T) runs actions while the modal is open.
  await page.evaluate(() => window.__mock.emit("menu://action", "jumpToTime"));
  await expect(page.getByRole("dialog", { name: "Settings" })).toHaveCount(0);
  await expect(page.getByRole("dialog", { name: "Jump to time" })).toBeVisible();
});

test("a Ctrl shortcut over Settings closes it and runs, as the macOS menu bar does", async ({ page }, info) => {
  test.skip(isMacProject(info.project.name), "on macOS the menu bar runs ⌘ shortcuts (the test above)");
  await page.getByRole("button", { name: "Settings" }).click();
  await page.getByRole("button", { name: /^All settings…/ }).click();
  const settings = page.getByRole("dialog", { name: "Settings" });
  await expect(settings).toBeVisible();
  // Other keys stay with Settings: Space doesn't pause.
  await page.keyboard.press("Space");
  await expect(settings).toBeVisible();
  expect(await calls(page, "toggle_pause")).toEqual([]);
  await page.keyboard.press("Control+t");
  await expect(settings).toHaveCount(0);
  await expect(page.getByRole("dialog", { name: "Jump to time" })).toBeVisible();
});

test("the controls stay up while the pointer rests on them, fade once it leaves, and a click then still pauses", async ({ page }) => {
  const box = await page.locator(".player .bottom").boundingBox();
  await page.mouse.move(box!.x + box!.width / 2, box!.y + box!.height / 2);
  // Longer than the 2.5 s the controls wait for a still mouse.
  await page.waitForTimeout(3500);
  await expect(page.locator(".player.hidden")).toHaveCount(0);
  await page.mouse.move(640, 400);
  await expect(page.locator(".player.hidden")).toHaveCount(1, { timeout: 6000 });
  // A screen reader still hears the right time.
  await page.evaluate(() => window.__mock.setState({ time: 42_000 }));
  await expect(page.locator(".player .time")).toHaveText(/^0:42/);
  await expect(page.locator(".player [role=slider][aria-label=Seek]")).toHaveAttribute("aria-valuetext", "0:42");
  // A click on the faded video pauses, without moving the mouse first.
  await page.mouse.down();
  await page.mouse.up();
  await expect.poll(() => calls(page, "toggle_pause")).toHaveLength(1);
});

test("a menu command chosen before the page was ready still runs", async ({ page }) => {
  await page.addInitScript(() => ((window as unknown as { __menuWaiting: string[] }).__menuWaiting = ["jumpToTime"]));
  await open(page, "playing");
  await expect(page.getByRole("dialog", { name: "Jump to time" })).toBeVisible();
});

test("a web video shows what's downloaded, and that it waits for a download", async ({ page }) => {
  await page.evaluate(() => {
    const items = [{ uri: "https://example.com/film.mkv", title: "Film", duration: 596_000 }];
    window.__mock.kept = { parts: [[30_000, 448_000]], waiting: false };
    window.__mock.setState({ time: 30_000 });
    window.__mock.emit("player://playlist", { items, current: 0, repeat: "off", shuffle: false });
    // A clock that runs, or it would count as stalled.
    let time = 30_000;
    setInterval(() => window.__mock.kept!.waiting || window.__mock.setState({ time: (time += 250) }), 250);
  });
  const status = page.getByRole("status").filter({ hasText: /^(Buffering)?$/ });
  const part = page.locator(".seek .kept");
  // Over both chapters: from 10% of the first to half of the second.
  await expect(part).toHaveCount(2);
  await expect(part.first()).toHaveAttribute("style", /left: 10%; width: 90%/);
  await expect(part.last()).toHaveAttribute("style", /left: 0%; width: 50%/);
  await expect(status).toHaveText("");
  await page.evaluate(() => (window.__mock.kept = { parts: [], waiting: true }));
  // Sooner than a clock that stopped would say it.
  await expect(status).toHaveText("Buffering", { timeout: 600 });
  await expect(part).toHaveCount(0);
  await page.evaluate(() => (window.__mock.kept = { parts: [], waiting: false }));
  await expect(status).toHaveText("");
});

test("a visualisation chosen in the Audio menu is saved, and takes the audio screen's place", async ({ page }) => {
  await page.evaluate(() => window.__mock.setState({ hasVideo: false }));
  await expect(page.locator(".audio")).toBeVisible();
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  await page.getByRole("button", { name: /^Audio Track 1/ }).click();
  const choices = page.getByRole("radiogroup", { name: "Visualisation" });
  await expect(choices.getByRole("radio", { name: "Off" })).toBeChecked();
  await expect(choices.getByRole("radio", { name: "projectM" })).toHaveCount(0); // not in this libVLC
  await choices.getByRole("radio", { name: "Spectrum", exact: true }).click();
  await expect(choices.getByRole("radio", { name: "Spectrum", exact: true })).toBeChecked();
  await expect.poll(() => lastCall(page, "settings_set")).toMatchObject({ settings: { visualisation: "spectrum" } });
  await page.evaluate(() => window.__mock.setState({ visualising: true }));
  await expect(page.locator(".audio")).toHaveCount(0);
});

test("music has bars that follow the sound, and no seek previews", async ({ page }) => {
  await page.evaluate(() => window.__mock.setState({ hasVideo: false }));
  const bars = page.locator(".bars i");
  const height = () => bars.nth(15).evaluate((el) => new DOMMatrix(getComputedStyle(el).transform).d);
  await expect(bars).toHaveCount(31);
  expect(await height()).toBeLessThan(0.1); // silence
  await page.evaluate(() => (window.__mock.loudness = 80));
  await expect.poll(height).toBeGreaterThan(0.6);
  await page.evaluate(() => (window.__mock.loudness = 0));
  await expect.poll(height).toBeLessThan(0.1);
  await page.waitForTimeout(3000); // when previews would start
  await page.mouse.move(100, 100);
  await page.getByRole("slider", { name: "Seek" }).hover();
  await expect(page.locator(".hint")).toBeVisible();
  await expect(page.getByRole("status", { name: "Making preview" })).toHaveCount(0);
  await expect(page.locator(".hint.framed")).toHaveCount(0);
});

test("a video's settings are remembered, shown and forgotten", async ({ page }) => {
  await page.mouse.move(400, 300);
  await page.getByRole("button", { name: "Settings" }).click();
  await page.getByRole("button", { name: /^More/ }).click();
  await page.getByRole("button", { name: /^Remember for this video/ }).click();
  await page.getByRole("switch", { name: "Remember for this video" }).click();
  expect((await calls(page, "keep_video_settings")).at(-1)).toEqual({ on: true, volume: false, options: "" });
  await page.evaluate(() => window.__mock.setState({ rate: 1.5, audioDelay: -250 }));
  const menu = page.getByRole("dialog", { name: "Settings" });
  await expect(menu.locator("dl")).toHaveText(/Speed\s*1.5×\s*Audio delay\s*-0.25 s/);
  // Leaving the options field by clicking something saves both, in order.
  await page.evaluate(() => (window.__mock.delays.keep_video_settings = [300, 0, 300, 0]));
  await menu.getByLabel("Advanced options").fill(":start-time=30");
  await menu.getByRole("switch", { name: "The volume too" }).click();
  await expect.poll(async () => (await calls(page, "keep_video_settings")).slice(1)).toEqual([
    { on: true, volume: false, options: ":start-time=30" },
    { on: true, volume: true, options: ":start-time=30" },
  ]);
  await menu.getByLabel("Advanced options").fill(":start-time=60");
  await menu.getByRole("button", { name: "Forget" }).click();
  await expect.poll(async () => (await calls(page, "keep_video_settings")).slice(3)).toEqual([
    { on: true, volume: true, options: ":start-time=60" },
    { on: false, volume: false, options: "" },
  ]);
  // The crop a video was opened with shows in the menu.
  await page.evaluate(() => window.__mock.emit("player://kept", { available: true, on: true, volume: false, options: "", aspect: null, crop: "4:3", deinterlace: true }));
  await menu.getByRole("button", { name: "Remember for this video" }).first().click();
  await expect(menu.getByRole("switch", { name: "Deinterlace" })).toHaveAttribute("aria-checked", "true");
  await menu.getByRole("button", { name: "More", exact: true }).click();
  await expect(menu.getByRole("button", { name: /^Crop and aspect/ })).toContainText("Crop 4:3");
});

test("the Messages panel shows, filters, pauses and saves the log", async ({ page }) => {
  await page.evaluate(() => window.__mock.emit("menu://action", "messages"));
  const panel = page.getByRole("region", { name: "Messages" });
  await expect(panel.getByRole("listitem")).toHaveCount(2);
  // Everything libVLC says is only asked for when chosen.
  await panel.getByRole("combobox", { name: "Verbosity" }).click();
  await page.getByRole("option", { name: "Everything" }).click();
  await expect(panel.getByRole("listitem")).toHaveCount(3);
  await panel.getByLabel("Filter messages").fill("error http");
  await expect(panel.getByRole("listitem")).toHaveText(/error.*http access: cannot open/);
  await panel.getByRole("button", { name: "Save…" }).click();
  await expect.poll(async () => (await calls(page, "messages_save")).length).toBe(1);
  expect((await lastCall(page, "messages_save")) as { text: string }).toMatchObject({ text: expect.stringMatching(/^\S+ error   http access: cannot open .*\n$/) });
  await panel.getByLabel("Filter messages").fill("");
  await panel.getByRole("button", { name: "Pause" }).click();
  await panel.getByRole("button", { name: "Clear" }).click();
  await expect(panel.getByRole("listitem")).toHaveCount(0);
  // Arrow keys scroll the log rather than change the volume; Esc closes it.
  await panel.getByRole("log").focus();
  await page.keyboard.press("ArrowUp");
  expect(await calls(page, "set_volume")).toHaveLength(0);
  await page.keyboard.press("Escape");
  await expect(panel).toBeHidden();
  expect(await calls(page, "messages_close")).toHaveLength(1);
});

test("what didn't play says why, and offers what helps", async ({ page }) => {
  await open(page, "playing");
  const failure = { uri: "/media/Big Buck Bunny.mp4", title: "Big Buck Bunny", kind: "file" as const, why: null as string | null, played: false, missing: false, inHistory: true };
  const fail = (more: object) => page.evaluate((f) => window.__mock.setState({ state: "error", time: 0, length: 0, hasVideo: false, failure: f }), { ...failure, ...more });
  await fail({});
  await expect(page.getByRole("heading", { name: "This file didn't play" })).toBeVisible();
  await expect(page.getByText("Finding out why…")).toBeVisible();
  await expect(page.getByRole("button", { name: "Locate…" })).toHaveCount(0);
  await fail({ why: "The file isn't there.", missing: true });
  await expect(page.getByRole("alert")).toContainText("The file isn't there.");

  await page.evaluate(() => Object.assign(window.__mock.answers, { closest_folder: "/media", "plugin:dialog|open": "/media/Moved.mp4" }));
  await page.getByRole("button", { name: "Locate…" }).click();
  await expect.poll(() => calls(page, "locate_file")).toEqual([{ uri: failure.uri, path: "/media/Moved.mp4" }]);
  expect(await calls(page, "plugin:dialog|open")).toMatchObject([{ options: { defaultPath: "/media" } }]);
  await page.getByRole("button", { name: "Try again" }).click();
  await expect.poll(async () => (await calls(page, "toggle_pause")).length).toBe(1);

  await fail({ why: "The file isn't there.", missing: true });
  await page.getByRole("button", { name: "Remove from history" }).click();
  await expect.poll(() => calls(page, "history_remove")).toEqual([{ uri: failure.uri }]);
  await expect(page.locator("aside")).toBeVisible();
});

test("what the queue skipped stays readable until it's dismissed", async ({ page }) => {
  await open(page, "playing");
  await expect.poll(async () => (await calls(page, "menu_ready")).length).toBeGreaterThan(0);
  const skip = (title: string) => page.evaluate((title) => window.__mock.emit("player://notice", { kind: "skipped", title, text: "The file is empty." }), title);
  await skip("One");
  await skip("Two");
  await skip("One");
  await expect(page.getByText("Skipped 2 items that didn't play")).toBeVisible();
  // Not what the player itself says didn't play.
  const failure = { uri: "/media/One", title: "One", kind: "video", why: "The file is empty.", played: false, missing: false, inHistory: false };
  await page.evaluate((failure) => window.__mock.setState({ state: "error", failure }), failure);
  await expect(page.getByText("Skipped 1 item that didn't play")).toBeVisible();
  await page.evaluate(() => window.__mock.setState({ state: "playing", failure: null }));
  await page.getByRole("button", { name: "Dismiss" }).click();
  await expect(page.getByText("Skipped 2 items")).toHaveCount(0);
});

test("an address that hasn't answered is connecting, not live", async ({ page }) => {
  await open(page, "playing");
  await page.evaluate(async () => {
    await window.__mock.emit("player://playlist", { rev: 30, items: [{ uri: "https://films.example/a.mp4", title: "Trailer" }], current: 0, repeat: "off", shuffle: false });
    window.__mock.setState({ state: "opening", time: 0, length: 0, hasVideo: false });
  });
  const time = page.locator(".time");
  await expect(time).toHaveText("Connecting…");
  await page.evaluate(() => window.__mock.setState({ state: "playing", time: 2000 }));
  await expect(time).toContainText("Live");
});
