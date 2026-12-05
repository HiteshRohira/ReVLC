import { test } from "node:test";
import assert from "node:assert/strict";
import { shownLocation } from "../../ui/src/lib/location.ts";

test("local files show as paths", () => {
  assert.equal(
    shownLocation("file:///C:/Users/me/revlc-qa/media/extra/Multi%20track%20chapters.mkv", true),
    "C:\\Users\\me\\revlc-qa\\media\\extra\\Multi track chapters.mkv",
  );
  assert.equal(shownLocation("file:///Users/me/Movies/caf%C3%A9%20%E6%97%A5%E6%9C%AC.mp4", false), "/Users/me/Movies/café 日本.mp4");
  assert.equal(shownLocation("file://nas/films/a%20b.mkv", true), "\\\\nas\\films\\a b.mkv");
});

test("anything else shows as it is", () => {
  for (const location of ["https://example.com/a%20b.m3u8", "udp://@:1234", "C:\\Videos\\a.mkv", "file:///bad%E0%A4%A.mkv"]) {
    assert.equal(shownLocation(location, true), location);
  }
});
