/** How to show a media location: a local file as the path people know
 *  ("C:\Videos\My film.mkv", "/Users/me/My film.mkv"), anything else as is. */
export function shownLocation(location: string, windows: boolean): string {
  if (!/^file:\/\//i.test(location)) return location;
  let url: URL;
  try {
    url = new URL(location);
  } catch {
    return location;
  }
  let path: string;
  try {
    path = decodeURIComponent(url.pathname);
  } catch {
    return location;
  }
  // A share: file://server/share/film.mkv.
  if (url.host) path = `//${url.host}${path}`;
  if (!windows) return path;
  // "/C:/Videos" is "C:\Videos".
  return path.replace(/^\/([a-z]:)/i, "$1").replace(/\//g, "\\");
}

const DISC = /^(dvd|dvdsimple|bluray|cdda):\/\//i;
const DEVICE = /^(avcapture|avaudiocapture|screen|dshow|v4l2|pulse|alsa):\/\//i;

/** Whether `uri` is somewhere on a network, rather than a file, disc or device here. */
export const isRemote = (uri = "") => uri.includes("://") && !/^file:/i.test(uri) && !DISC.test(uri) && !DEVICE.test(uri);
/** Whether it can go on for ever: a stream or a camera. */
export const hasNoEnd = (uri = "") => isRemote(uri) || DEVICE.test(uri);
