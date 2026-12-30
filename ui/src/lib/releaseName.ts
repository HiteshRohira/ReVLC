// Display titles for release file names, the kind torrent and debrid links
// carry: "Anora 2024 UHD BluRay 1080p DDP 5 1 DoVi HDR10 x265-SM737" shows as
// "Anora (2024)", "Mirzapur.S01E02.Gooda.1080p.AMZN.WEB-DL.DDP5.1.H.264-NG"
// as "Mirzapur S01E02 · Gooda". Names without release tags are left alone.

/** Tags that only release names have: resolution, source, codecs, HDR, audio.
 *  Where the first one is, the title has ended. */
const RELEASE_TAG = new RegExp(
  "^(?:" +
    [
      "\\d{3,4}[pi]", "[48]k", "uhd", "hdr(?:10(?:\\+|plus)?)?", "dovi", "dv", "sdr", "hlg",
      "blu-?ray", "bd(?:rip|remux)?", "br-?rip", "remux", "web-?dl", "web-?rip", "hdtv(?:rip)?", "pdtv",
      "dvd(?:rip|scr|5|9)", "hd-?rip", "hdcam", "camrip", "telesync",
      "amzn", "nf", "dsnp", "hmax", "atvp", "pcok", "pmtp",
      "[xh]\\.?26[45]", "hevc", "avc", "xvid", "divx", "av1", "10-?bit",
      "aac[\\d.]*", "ac3", "e-?ac-?3", "ddp[\\d.]*", "dd[\\d.]+", "dd\\+[\\d.]*", "truehd", "atmos", "dts(?:-?hd|-?x|-?ma)?", "flac",
    ].join("|") +
    ")$",
  "i",
);

/** Words that follow the title in release names, but could be in one too:
 *  they only end an episode's title, and come off the end of a title. */
const RELEASE_WORD = /^(?:web|proper|repack|rerip|real|internal|limited|extended|unrated|uncut|remastered|imax|hybrid|multi|dual|dubbed|subbed|esubs?|hc|complete|hindi|eng|english)$/i;

const YEAR = /^\(?((?:19|20)\d{2})\)?$/;
const EPISODE = /\b(?:S(\d{1,2})[\s.]?E(\d{1,3})(?:[\s.-]?E(\d{1,3}))?|(\d{1,2})x(\d{2,3}))\b/i;
const SEASON = /\b(?:S(\d{1,2})|Season[\s.](\d{1,2}))\b(?![\s.]?E\d)/i;

/** A token without the brackets around it or a release group after it. */
function bare(token: string) {
  return token.replace(/^[[(]+|[\])]+$/g, "");
}

function isTag(token: string) {
  const t = bare(token);
  if (RELEASE_TAG.test(t)) return true;
  const dash = t.indexOf("-");
  return dash > 0 && RELEASE_TAG.test(t.slice(0, dash));
}

/** Separators and release words off both ends. */
function trim(text: string) {
  const words = text.split(/\s+/).filter(Boolean);
  while (words.length && RELEASE_WORD.test(bare(words[words.length - 1]))) words.pop();
  return words.join(" ").replace(/^[\s\-–—:·,]+|[\s\-–—:·,([]+$/g, "");
}

const pad = (n: string) => n.padStart(2, "0");

/** The title in release name `name` (no extension), or null if it isn't one. */
export function releaseTitle(name: string): string | null {
  let s = name
    // Site and group prefixes: "[YTS.MX] ", "www.example.com - ".
    .replace(/^(?:\[[^\]]*\]\s*)+/, "")
    .replace(/^(?:www\.)?[\w-]+\.(?:com|org|net|mx|to|in|me|cc|tv|xyz)\s+-\s+/i, "")
    .replace(/_/g, " ");
  // Dots between words, as in "The.Matrix.1999.1080p", also with a " (1)" or
  // " [GROUP]" after them; not "Mr. Robot" or "S.W.A.T.".
  const first = s.trim().split(/\s/)[0];
  if (!/\s/.test(s.trim()) || first.split(".").filter((p) => p.length > 1).length >= 2) s = s.replace(/\./g, " ");
  // And in the rest of a name with spaces: "Show S01E02.Title.1080p.WEB".
  s = s.replace(/\S*\.\S*/g, (word) => (word.split(".").some((p) => isTag(p) || EPISODE.test(p)) ? word.replace(/\./g, " ") : word));
  s = s.replace(/\s+/g, " ").trim();
  const tokens = s.split(" ");
  const tagAt = tokens.findIndex((t, i) => i > 0 && isTag(t));

  const ep = EPISODE.exec(s);
  if (ep) {
    const series = trim(s.slice(0, ep.index).replace(/\(?\b(?:19|20)\d{2}\)?\s*$/, ""));
    if (!series) return null;
    const [season, episode, last] = ep[1] !== undefined ? [ep[1], ep[2], ep[3]] : [ep[4], ep[5], undefined];
    const code = `S${pad(season)}E${pad(episode)}${last ? `-E${pad(last)}` : ""}`;
    // The episode's own title, up to the first tag or release word.
    const rest = s.slice(ep.index + ep[0].length).trim().split(" ");
    // "1x05" is ordinary text too ("Top 10x100 challenge") without tags after it.
    if (ep[4] !== undefined && !rest.some(isTag)) return null;
    const end = rest.findIndex((t) => isTag(t) || RELEASE_WORD.test(bare(t)) || YEAR.test(t));
    const title = trim(rest.slice(0, end < 0 ? rest.length : end).join(" "));
    // With no tags after it, what follows might not be a title at all
    // ("Breaking Bad - S05E14 - Ozymandias"): left as it is.
    if (end < 0 && title) return null;
    return `${series} ${code}${title ? ` · ${title}` : ""}`;
  }
  if (tagAt < 0) return null;

  const season = SEASON.exec(s);
  if (season && season.index < tokens.slice(0, tagAt).join(" ").length) {
    const series = trim(s.slice(0, season.index).replace(/\(?\b(?:19|20)\d{2}\)?\s*$/, ""));
    if (series) return `${series} S${pad(season[1] ?? season[2])}`;
  }

  // A film: the title, then its year. The last year before the tags, so
  // "Blade Runner 2049 2017" and "2012 2009" keep the year in their title.
  let yearAt = -1;
  for (let i = 1; i < tagAt; i++) if (YEAR.test(tokens[i])) yearAt = i;
  // Without a year, a tag or two can be in a plain name ("Shot on iPhone in
  // 4K", "Costa Rica in 4K 60fps HDR ULTRA HD"): what follows a release's
  // title is mostly tags.
  if (yearAt < 0) {
    const after = tokens.slice(tagAt).filter((t) => !/^[\d.]+$/.test(bare(t)));
    const tags = after.filter(isTag).length;
    if (tags < 2 || tags * 2 < after.length) return null;
  }
  const title = trim(tokens.slice(0, yearAt > 0 ? yearAt : tagAt).join(" "));
  if (!title) return null;
  return yearAt > 0 ? `${title} (${YEAR.exec(tokens[yearAt])![1]})` : title;
}
