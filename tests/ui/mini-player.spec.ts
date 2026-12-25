import { test, expect, open, calls, isMacProject } from "./fixtures";

test("the mini player opens, works, and gives the window back", async ({ page }) => {
  await page.setViewportSize({ width: 960, height: 600 });
  await open(page, "playing");
  await page.getByRole("button", { name: "Mini player" }).click();
  const mini = page.getByRole("group", { name: "Mini player" });
  await expect(mini).toBeVisible();
  await expect(page.getByRole("button", { name: "Up next" })).toHaveCount(0);
  await expect.poll(() => calls(page, "mini_enter")).toEqual([{ aspect: null }]);
  // The smallest it gets.
  await page.setViewportSize({ width: 208, height: 117 });
  // The controls fade once the pointer has left or rests on the picture, and
  // a click's retries don't move it. Resting on a control keeps them, however
  // long a slow machine takes.
  const pause = (await mini.getByRole("button", { name: "Pause" }).boundingBox())!;
  await page.mouse.move(pause.x + pause.width / 2, pause.y + pause.height / 2);
  await page.waitForTimeout(3000);
  await mini.getByRole("button", { name: "Pause" }).click();
  await expect(mini.getByRole("button", { name: "Play" })).toBeVisible();
  await mini.getByRole("button", { name: "Mute" }).click();
  await expect.poll(() => calls(page, "set_muted")).toEqual([{ muted: true }]);
  await mini.getByRole("button", { name: "Next" }).click();
  await expect.poll(() => calls(page, "next")).toHaveLength(1);

  // The seek line is dragged by itself, without the window.
  const line = (await mini.getByRole("slider", { name: "Seek" }).boundingBox())!;
  await page.mouse.move(line.x + 12, line.y + line.height / 2);
  await page.mouse.down();
  await page.mouse.move(line.x + 120, line.y + line.height / 2, { steps: 6 });
  await page.mouse.up();
  await expect.poll(() => calls(page, "seek")).toHaveLength(1);
  expect(await calls(page, "plugin:window|start_dragging")).toHaveLength(0);

  // Dragging the picture moves the window, and doesn't play.
  const paused = (await calls(page, "toggle_pause")).length;
  await page.mouse.move(20, 60);
  await page.mouse.down();
  await page.mouse.move(40, 70, { steps: 4 });
  await page.mouse.up();
  await expect.poll(() => calls(page, "plugin:window|start_dragging")).toHaveLength(1);
  await page.waitForTimeout(300);
  expect(await calls(page, "toggle_pause")).toHaveLength(paused);

  // A move that comes in after the pointer has left doesn't bring the controls back.
  await page.evaluate(() => window.__mock.emit("mini://hover", false));
  await page.mouse.move(60, 60);
  await expect(mini).toHaveCSS("opacity", "0");
  await page.evaluate(() => window.__mock.emit("mini://hover", true));
  await expect(mini).toHaveCSS("opacity", "1");

  // Without a picture it shows what the music is, also with a visualisation on.
  await page.evaluate(() => window.__mock.setState({ hasVideo: false, visualising: true }));
  await expect(page.getByText("Teardrop")).toBeVisible();
  await expect(page.getByText("Massive Attack")).toBeVisible();

  await page.keyboard.press("Escape");
  await expect.poll(() => calls(page, "mini_exit")).toEqual([{ fullscreen: false }]);
  await page.setViewportSize({ width: 960, height: 600 });
  await expect(page.getByRole("button", { name: "Up next" })).toBeVisible();
});

test("what needs more room leaves the mini player first", async ({ page }, info) => {
  await open(page, "playing");
  await page.getByRole("button", { name: "Mini player" }).click();
  await expect(page.getByRole("group", { name: "Mini player" })).toBeVisible();
  await page.evaluate(() => window.__mock.emit("menu://action", "openUrl"));
  await expect(page.getByRole("dialog")).toBeVisible();
  expect(await calls(page, "mini_exit")).toHaveLength(1);
  await page.keyboard.press("Escape");
  await page.getByRole("button", { name: "Mini player" }).click();
  await expect(page.getByRole("group", { name: "Mini player" })).toBeVisible();
  await page.evaluate(() => window.__mock.emit("menu://action", "findSubtitles"));
  await expect(page.getByRole("dialog", { name: "Find subtitles online" })).toBeVisible();
  expect(await calls(page, "mini_exit")).toHaveLength(2);
  await page.keyboard.press("Escape");

  // On macOS the menu bar takes the keys.
  const mac = isMacProject(info.project.name);
  const pick = (id: string, keys: string) => (mac ? page.evaluate((id) => window.__mock.emit("menu://action", id), id) : page.keyboard.press(keys));
  await pick("miniPlayer", "Shift+Control+P");
  await expect(page.getByRole("group", { name: "Mini player" })).toBeVisible();
  await pick("messages", "Control+M");
  await expect(page.getByRole("region", { name: "Messages" })).toBeVisible();
  expect(await calls(page, "mini_exit")).toHaveLength(3);
  if (mac) {
    const sent = (await calls(page, "set_menu_shortcuts")).at(-1) as { keys: Record<string, string> };
    const keys = Object.values(sent.keys).filter(Boolean);
    expect(keys.filter((key, n) => keys.indexOf(key) !== n)).toEqual([]);
  }
});

test("a conversion leaves the mini player alone, and its dialog gets the full window", async ({ page }) => {
  await open(page, "playing");
  await expect.poll(async () => (await calls(page, "convert_jobs")).length).toBe(1);
  await page.evaluate(() => window.__mock.emit("convert://jobs", [{
    id: 1, title: "Sintel", profile: "Audio - MP3", state: "running", progress: 0.42, time: 1000, left: null, output: null, note: null, error: null,
  }]));
  await expect(page.getByRole("button", { name: "Converting 42%" })).toBeVisible();
  await page.getByRole("button", { name: "Mini player" }).click();
  await expect(page.getByRole("group", { name: "Mini player" })).toBeVisible();
  await expect(page.getByRole("button", { name: "Converting 42%" })).toHaveCount(0);

  await expect.poll(async () => (await calls(page, "menu_ready")).length).toBeGreaterThan(0);
  await page.evaluate(() => window.__mock.emit("menu://action", "convert"));
  await expect(page.getByRole("dialog", { name: "Convert / save" })).toBeVisible();
  await expect.poll(() => calls(page, "mini_exit")).toEqual([{ fullscreen: false }]);
  await expect(page.getByRole("group", { name: "Mini player" })).toHaveCount(0);
});

test("a recording and a stream stay in sight in the mini player", async ({ page }) => {
  await open(page, "playing");
  await expect.poll(async () => (await calls(page, "stream_list")).length).toBe(1);
  await page.getByRole("button", { name: "Mini player" }).click();
  const mini = page.getByRole("group", { name: "Mini player" });
  await expect(mini).toBeVisible();
  await page.setViewportSize({ width: 208, height: 117 });
  await page.evaluate(() => {
    window.__mock.emit("record://state", { on: true, since: Date.now() - 3_725_000 });
    window.__mock.emit("stream://changed", [{
      id: 1, title: "Big Buck Bunny", method: "http", state: "running", url: "http://192.168.1.20:8080/", local: "http://127.0.0.1:8080/", address: null, since: 0, error: null,
    }]);
  });
  // Even with hours on it, the row fits between the top buttons.
  const recording = page.getByRole("button", { name: /^Recording, 1:02:0\d\. Stop$/ });
  const streaming = page.getByRole("button", { name: "Streaming" });
  const box = async (l: typeof mini) => (await l.boundingBox())!;
  await expect(recording).toBeVisible();
  const [mute, rec, cast, full] = [await box(mini.getByRole("button", { name: "Mute" })), await box(recording), await box(streaming), await box(mini.getByRole("button", { name: "Back to the full window" }))];
  expect(mute.x + mute.width).toBeLessThanOrEqual(rec.x);
  expect(rec.x + rec.width).toBeLessThanOrEqual(cast.x);
  expect(cast.x + cast.width).toBeLessThanOrEqual(full.x);

  await recording.click();
  expect(await calls(page, "record_toggle")).toHaveLength(1);
  await streaming.click();
  await expect(page.getByRole("dialog", { name: "Streams" })).toBeVisible();
  expect(await calls(page, "mini_exit")).toEqual([{ fullscreen: false }]);
});

test("in the mini player the wheel works, and dragging only moves the window", async ({ page }) => {
  await page.setViewportSize({ width: 960, height: 600 });
  await open(page, "playing");
  await page.evaluate(() => window.__mock.setSettings({ gestures: true, gestureButton: "left" }));
  // Zoomed in, so in the full window a drag would move the picture.
  await page.evaluate(() => window.__mock.emit("player://picture", { magnify: 2, pannable: true }));
  await page.getByRole("button", { name: "Mini player" }).click();
  await expect(page.getByRole("group", { name: "Mini player" })).toBeVisible();
  await page.setViewportSize({ width: 320, height: 180 });

  for (const hasVideo of [true, false]) {
    await page.evaluate((hasVideo) => window.__mock.setState({ hasVideo }), hasVideo);
    if (!hasVideo) await expect(page.getByText("Teardrop")).toBeVisible();
    const before = async (cmd: string) => (await calls(page, cmd)).length;
    const [volume, drags, paused] = [await before("set_volume"), await before("plugin:window|start_dragging"), await before("toggle_pause")];
    // Not on its buttons.
    await page.mouse.move(300, 60);
    await page.mouse.wheel(0, -100);
    await expect.poll(() => before("set_volume")).toBeGreaterThan(volume);
    await page.mouse.down();
    await page.mouse.move(200, 60, { steps: 6 });
    await page.mouse.up();
    await expect.poll(() => before("plugin:window|start_dragging")).toBe(drags + 1);
    await page.waitForTimeout(300);
    expect(await before("toggle_pause")).toBe(paused);
    // A click still plays or pauses.
    await page.mouse.click(300, 60);
    await expect.poll(() => before("toggle_pause")).toBe(paused + 1);
  }
  await page.keyboard.down("Control");
  await page.mouse.wheel(0, -100);
  await page.keyboard.up("Control");
  for (const cmd of ["pan_picture", "seek_by", "zoom_picture"]) expect(await calls(page, cmd)).toHaveLength(0);
});
