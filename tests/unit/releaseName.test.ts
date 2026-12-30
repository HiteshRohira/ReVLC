import { test } from "node:test";
import assert from "node:assert/strict";
import { releaseTitle } from "../../ui/src/lib/releaseName.ts";

test("films keep their title and year", () => {
  const cases: [string, string][] = [
    ["Anora 2024 UHD BluRay 1080p DDP 5 1 DoVi HDR10  x265-SM737", "Anora (2024)"],
    ["The.Matrix.1999.1080p.BluRay.x264-GROUP", "The Matrix (1999)"],
    ["Blade.Runner.2049.2017.2160p.UHD.BluRay.REMUX.HDR.HEVC.Atmos-EPSiLON", "Blade Runner 2049 (2017)"],
    ["2012.2009.1080p.BluRay.x264", "2012 (2009)"],
    ["1917 (2019) [1080p] [BluRay] [5.1] [YTS.MX]", "1917 (2019)"],
    ["[YTS.MX] Dune Part Two (2024) [2160p] [4K] [WEB] [5.1]", "Dune Part Two (2024)"],
    ["Top Gun Maverick 2022 Hindi 1080p WEB-DL x264", "Top Gun Maverick (2022)"],
    ["Mad.Max.Fury.Road.2015.EXTENDED.1080p.BluRay.x264", "Mad Max Fury Road (2015)"],
    ["Oppenheimer.2023.IMAX.2160p.WEB-DL.DDP5.1.Atmos.DV.HDR.H.265-FLUX", "Oppenheimer (2023)"],
    ["Inception 1080p BluRay x264", "Inception"],
    ["www.example.com - Interstellar (2014) 720p BRRip", "Interstellar (2014)"],
  ];
  for (const [name, title] of cases) assert.equal(releaseTitle(name), title, name);
});

test("episodes keep the series, season, episode and episode title", () => {
  const cases: [string, string][] = [
    ["Mirzapur.S01E02.Gooda.1080p.AMZN.WEB-DL.DDP5.1.H.264-NG", "Mirzapur S01E02 · Gooda"],
    ["Mirzapur S01E02", "Mirzapur S01E02"],
    ["Breaking.Bad.S05E14.Ozymandias.720p.WEB-DL.DD5.1.H.264-BS", "Breaking Bad S05E14 · Ozymandias"],
    ["The.Office.US.S02E01.1080p.WEB.H264-GRP", "The Office US S02E01"],
    ["Game.of.Thrones.S08E06.PROPER.1080p.WEB.h264-GRP", "Game of Thrones S08E06"],
    ["Doctor.Who.2005.S01E01.Rose.720p.BluRay.x264", "Doctor Who S01E01 · Rose"],
    ["Severance S02E01 Hello Ms Cobel 2160p ATVP WEB-DL DDP5 1 Atmos DV HDR H 265-FLUX", "Severance S02E01 · Hello Ms Cobel"],
    ["show.name.s1e2.720p.hdtv.x264", "show name S01E02"],
    ["Friends 1x05 The One With the East German Laundry Detergent 720p BluRay", "Friends S01E05 · The One With the East German Laundry Detergent"],
    ["Shogun.2024.S01E01E02.1080p.WEB.h264", "Shogun S01E01-E02"],
    ["The.Bear.S03.1080p.HULU.WEB-DL.DDP5.1.H.264-NTb", "The Bear S03"],
    ["Mirzapur.S01E02.Gooda.1080p.AMZN.WEB-DL (1)", "Mirzapur S01E02 · Gooda"],
    ["The.Office.S02E01.The.Dundies.1080p.WEB-DL [GROUP]", "The Office S02E01 · The Dundies"],
    ["Show.Name.S01E02.Title 1080p", "Show Name S01E02 · Title"],
    ["Night Watch S01E01.1080p.WEB", "Night Watch S01E01"],
    ["Night Watch - S01E03.The.Bridge.1080p.WEB", "Night Watch S01E03 · The Bridge"],
  ];
  for (const [name, title] of cases) assert.equal(releaseTitle(name), title, name);
});

test("names that aren't release names are left alone", () => {
  for (const name of [
    "2026 - Singularity",
    "OVERGROWN - Blender Feature Film (Teaser)",
    "Big Buck Bunny, Sunflower version",
    "Home / X - Helium",
    "Home _ X - Helium 2026-10-27 20-28-15",
    "bbb",
    "Mad Max Fury Road",
    "Charlotte's Web",
    "Song (Live 2019)",
    "Artist - Track",
    "Top 10x100 challenge",
    "Friends 1x05",
    "Costa Rica in 4K 60fps HDR ULTRA HD",
    "Shot on iPhone 15 Pro in 4K",
    "Pink Floyd - The Wall (FLAC)",
    "Breaking Bad - S05E14 - Ozymandias",
    "The Office S02E01 The Dundies",
    "Mr. Robot - S01E01 - eps1.0_hellofriend.mov",
  ]) {
    assert.equal(releaseTitle(name), null, name);
  }
});
