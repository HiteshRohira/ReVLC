import type { Locator, Page } from "@playwright/test";
import { test, expect, open, calls } from "./fixtures";

// The mouse and trackpad over the picture: scrolling, gestures, zooming,
// dragging a zoomed picture, and disc menus.

test.beforeEach(async ({ page }) => {
  await open(page, "playing");
  await expect(page.getByRole("button", { name: "Pause", exact: true })).toBeVisible();
});

const last = async (page: Page, cmd: string) => (await calls(page, cmd)).at(-1);

/** What one notch of a mouse wheel scrolls, in the web view of each system. */
const notch = () => (test.info().project.name === "windows" ? 100 : 40);

/** Scrolls over the middle of `where`, or over the picture. */
async function scroll(page: Page, where: Locator | null, dx: number, dy: number, keys: { ctrlKey?: boolean } = {}) {
  const box = where ? (await where.boundingBox())! : { x: 300, y: 200, width: 0, height: 0 };
  await page.evaluate(
    ([x, y, deltaX, deltaY, init]) =>
      document
        .elementFromPoint(x as number, y as number)!
        .dispatchEvent(new WheelEvent("wheel", { deltaX: deltaX as number, deltaY: deltaY as number, clientX: x as number, clientY: y as number, bubbles: true, cancelable: true, ...(init as object) })),
    [box.x + box.width / 2, box.y + box.height / 2, dx, dy, keys] as const,
  );
}

async function drag(page: Page, path: [number, number][], button: "left" | "middle" | "right" = "left") {
  await page.mouse.move(...path[0]);
  await page.mouse.down({ button });
  for (const at of path.slice(1)) await page.mouse.move(...at, { steps: 6 });
  await page.mouse.up({ button });
}

/** Long enough that a click on the picture would have paused it. */
const pauseWait = (page: Page) => page.waitForTimeout(350);

test("the wheel works over the picture, not over panels, menus or controls", async ({ page }) => {
  await scroll(page, null, 0, -notch());
  await expect.poll(() => last(page, "set_volume")).toEqual({ volume: 105 });

  await page.getByRole("button", { name: "Up next" }).click();
  await scroll(page, page.getByText("Sintel").first(), 0, -400);
  await page.keyboard.press("Escape");
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  await scroll(page, page.getByRole("dialog", { name: "Settings" }), 0, -400);
  await page.getByRole("button", { name: /^More/ }).click();
  await page.getByRole("button", { name: /^Effects and filters/ }).click();
  await scroll(page, page.getByRole("heading", { name: /Effects/ }).first(), 0, -400);
  await scroll(page, page.getByRole("button", { name: "Pause", exact: true }), 0, -400);
  await page.evaluate(() => window.__mock.emit("menu://action", "mediaInfo"));
  await scroll(page, page.getByRole("dialog", { name: "Media information" }), 0, -400);
  expect(await calls(page, "set_volume")).toHaveLength(1);
});

test("each wheel axis does what its setting says", async ({ page }) => {
  // VLC's defaults: up and down for the volume, sideways to seek.
  await scroll(page, null, notch(), 6);
  await expect.poll(() => calls(page, "seek_by")).toEqual([{ deltaMs: 5_000 }]);
  expect(await calls(page, "set_volume")).toHaveLength(0);

  await page.evaluate(() => window.__mock.setSettings({ wheel: "seekreversed", wheelHorizontal: "none" }));
  await page.waitForTimeout(450);
  await scroll(page, null, 0, -notch());
  await expect.poll(() => last(page, "seek_by")).toEqual({ deltaMs: -5_000 });
  await page.waitForTimeout(450);
  await scroll(page, null, 200, 0);
  expect(await calls(page, "seek_by")).toHaveLength(2);
});

test("a slow scroll the other way takes over", async ({ page }) => {
  for (let i = 0; i < 4; i++) await scroll(page, null, notch() / 2, 0);
  await expect.poll(() => calls(page, "seek_by")).not.toHaveLength(0);
  const seeks = (await calls(page, "seek_by")).length;
  for (let i = 0; i < 60; i++) await scroll(page, null, 0, -3);
  await expect.poll(() => calls(page, "set_volume")).not.toHaveLength(0);
  expect(await calls(page, "seek_by")).toHaveLength(seeks);
});

test("mouse gestures are off until turned on, and don't pause", async ({ page }) => {
  await drag(page, [[600, 300], [400, 300]]);
  await pauseWait(page);
  expect(await calls(page, "seek_by")).toHaveLength(0);

  await page.evaluate(() => window.__mock.setSettings({ gestures: true, gestureButton: "right" }));
  await drag(page, [[600, 300], [400, 300]], "right");
  await expect.poll(() => calls(page, "seek_by")).toEqual([{ deltaMs: -5_000 }]);
  const toggled = (await calls(page, "toggle_pause")).length;

  await page.evaluate(() => window.__mock.setSettings({ gestureButton: "left" }));
  await drag(page, [[400, 300], [600, 300], [600, 450]]);
  await expect.poll(() => calls(page, "next")).toHaveLength(1);
  await pauseWait(page);
  expect(await calls(page, "toggle_pause")).toHaveLength(toggled);
  // A press that hardly moves is still a click.
  await drag(page, [[600, 300], [610, 300]]);
  await expect.poll(() => calls(page, "toggle_pause")).toHaveLength(toggled + 1);
});

test("after a gesture or an interrupted one, the keyboard's next click counts", async ({ page }) => {
  await page.evaluate(() => window.__mock.setSettings({ gestures: true, gestureButton: "middle" }));
  const next = page.getByRole("button", { name: "Next", exact: true });
  await drag(page, [[600, 300], [400, 300]], "middle");
  await expect.poll(() => calls(page, "seek_by")).toHaveLength(1);
  await next.focus();
  await page.keyboard.press("Enter");
  await expect.poll(() => calls(page, "next")).toHaveLength(1);

  // The window loses the mouse halfway: nothing is drawn any more.
  await page.mouse.move(600, 300);
  await page.mouse.down({ button: "middle" });
  await page.mouse.move(400, 300, { steps: 6 });
  await page.evaluate(() => window.dispatchEvent(new Event("blur")));
  await page.mouse.up({ button: "middle" });
  await next.focus();
  await page.keyboard.press("Enter");
  await expect.poll(() => calls(page, "next")).toHaveLength(2);
  expect(await calls(page, "seek_by")).toHaveLength(1);
});

test("with music on, a drag doesn't move the last video's zoomed picture", async ({ page }) => {
  await scroll(page, null, 0, -40, { ctrlKey: true });
  await expect(page.locator(".app")).toHaveClass(/pannable/);
  await page.evaluate(() => window.__mock.setState({ hasVideo: false }));
  await expect(page.locator(".app")).not.toHaveClass(/pannable/);
  await drag(page, [[600, 100], [500, 150]]);
  expect(await calls(page, "pan_picture")).toHaveLength(0);

  await pauseWait(page);
  const toggled = (await calls(page, "toggle_pause")).length;

  // Nor over a visualisation, where a drag is a gesture. The wheel and a click work.
  await page.evaluate(() => (window.__mock.setState({ visualising: true }), window.__mock.setSettings({ gestures: true })));
  await expect(page.locator(".audio")).toHaveCount(0);
  await expect(page.locator(".app")).not.toHaveClass(/pannable/);
  await drag(page, [[600, 300], [400, 300]]);
  await expect.poll(() => calls(page, "seek_by")).toEqual([{ deltaMs: -5_000 }]);
  expect(await calls(page, "pan_picture")).toHaveLength(0);
  await scroll(page, null, 0, -notch());
  await expect.poll(() => last(page, "set_volume")).toEqual({ volume: 105 });
  await pauseWait(page);
  expect(await calls(page, "toggle_pause")).toHaveLength(toggled);
  await page.mouse.click(600, 300);
  await expect.poll(() => calls(page, "toggle_pause")).toHaveLength(toggled + 1);
});

test("zooming in lets the picture be dragged, without pausing it", async ({ page }) => {
  await scroll(page, null, 0, -40, { ctrlKey: true });
  await expect.poll(async () => ((await last(page, "zoom_picture")) as { factor: number })?.factor).toBeCloseTo(Math.exp(0.1), 3);
  expect(await calls(page, "set_volume")).toHaveLength(0);
  await expect(page.getByText("Zoom: 111%")).toBeVisible();

  await drag(page, [[600, 300], [500, 350]]);
  await expect
    .poll(async () => ((await calls(page, "pan_picture")) as { dx: number }[]).reduce((sum, p) => sum + p.dx, 0) * page.viewportSize()!.width)
    .toBeCloseTo(-100, 0);
  await page.keyboard.press("Alt+ArrowRight");
  await expect.poll(() => last(page, "pan_picture")).toEqual({ dx: -0.1, dy: -0 });
  await pauseWait(page);
  expect(await calls(page, "toggle_pause")).toHaveLength(0);
  // A click still pauses.
  await page.mouse.click(600, 300);
  await expect.poll(() => calls(page, "toggle_pause")).toHaveLength(1);
});

test("in a disc's menu the mouse points and clicks, and doesn't pause", async ({ page }) => {
  await page.evaluate(() => {
    void window.__mock.emit("player://titles", [{ name: "Menu", duration: 0, menu: true }, { name: "Film", duration: 60_000, menu: false }]);
    window.__mock.setState({ title: 0 });
  });
  const { width, height } = page.viewportSize()!;
  await expect
    .poll(async () => {
      await page.mouse.move(width / 4 + 1, height / 2);
      await page.mouse.move(width / 4, height / 2);
      return last(page, "menu_pointer");
    })
    .toEqual({ x: 0.25, y: 0.5, click: false });
  await page.mouse.click(width / 4, height / 2);
  await expect.poll(async () => ((await calls(page, "menu_pointer")) as { click: boolean }[]).filter((c) => c.click)).toEqual([{ x: 0.25, y: 0.5, click: true }]);
  await pauseWait(page);
  expect(await calls(page, "toggle_pause")).toHaveLength(0);

  // Out of the menu a click pauses again.
  await page.evaluate(() => window.__mock.setState({ title: 1 }));
  await page.waitForTimeout(300);
  await page.mouse.click(width / 4, height / 2);
  await expect.poll(() => calls(page, "toggle_pause")).toHaveLength(1);
});

test("a disc menu's buttons under the controls can be clicked, and it shows no chapters", async ({ page }) => {
  await expect(page.getByRole("slider", { name: "Seek" })).toBeVisible();
  await page.evaluate(() => {
    void window.__mock.emit("player://titles", [{ name: "Menu", duration: 0, menu: true }, { name: "Film", duration: 60_000, menu: false }]);
    void window.__mock.emit("player://chapters", [{ start: 0, duration: 0, name: "Root" }, { start: 0, duration: 0, name: "Angle" }]);
    window.__mock.setState({ title: 0 });
  });
  // No seek bar, so what's under it is the menu's.
  await expect(page.getByRole("slider", { name: "Seek" })).toHaveCount(0);
  await expect(page.getByText("Angle")).toHaveCount(0);
  // With the mouse resting on a control the controls still go, and a click
  // there is the menu's. Moving the mouse brings them back.
  const next = (await page.getByRole("button", { name: "Next", exact: true }).boundingBox())!;
  const [x, y] = [next.x + next.width / 2, next.y + next.height / 2];
  await page.mouse.move(x, y);
  await expect(page.locator(".player")).toHaveClass(/hidden/);
  await page.mouse.down();
  await page.mouse.up();
  const clicked = async () => ((await calls(page, "menu_pointer")) as { click: boolean }[]).filter((c) => c.click).length;
  await expect.poll(clicked).toBe(1);
  expect(await calls(page, "next")).toHaveLength(0);
  await expect(page.locator(".player")).not.toHaveClass(/hidden/);
  await page.mouse.click(x + 1, y);
  await expect.poll(() => calls(page, "next")).toHaveLength(1);
  expect(await clicked()).toBe(1);

  await page.evaluate(() => window.__mock.setState({ title: 1 }));
  await expect(page.getByRole("slider", { name: "Seek" })).toBeVisible();
});
