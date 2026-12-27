import { invoke } from "@tauri-apps/api/core";

/** Pictures fetched at once. */
const AT_ONCE = 8;
const pictures = new Map<string, Promise<string | null>>();
const waiting: (() => void)[] = [];
let fetching = 0;

async function fetched(url: string) {
  if (fetching >= AT_ONCE) await new Promise<void>((go) => waiting.push(go));
  fetching++;
  try {
    return await invoke<string | null>("web_picture", { url });
  } catch {
    // Asked for again when it's next on show.
    pictures.delete(url);
    return null;
  } finally {
    fetching--;
    waiting.shift()?.();
  }
}

/** The file with a copy of the picture at `url`, or null if there's none. */
export function webPicture(url: string): Promise<string | null> {
  let picture = pictures.get(url);
  if (!picture) {
    picture = fetched(url);
    pictures.set(url, picture);
  }
  return picture;
}

/** Calls `seen` once `el` is in view, or nearly: `{@attach whenNear(() => …)}`. */
export function whenNear(seen: () => void, margin = "400px") {
  return (el: HTMLElement) => {
    const observer = new IntersectionObserver(
      (entries) => {
        if (!entries.some((e) => e.isIntersecting)) return;
        observer.disconnect();
        seen();
      },
      { root: el.closest(".scroll"), rootMargin: margin },
    );
    observer.observe(el);
    return () => observer.disconnect();
  };
}
