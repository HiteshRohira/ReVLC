import { invoke } from "@tauri-apps/api/core";
import { cleanTitle, player } from "./player.svelte";

interface Card {
  title: string;
  artist: string | null;
  cover: string | null;
}

/** What to show for what plays without a picture: its name, who by, and its
 *  cover. For a component to make as it's set up. */
export function nowCard() {
  let card = $state.raw<(Card & { uri: string }) | null>(null);
  let badCover = $state<string | null>(null);
  const uri = $derived(player.current?.uri ?? null);
  const details = $derived(card?.uri === uri ? card : null);

  $effect(() => {
    if (player.hasPicture || !uri || card?.uri === uri) return;
    const wanted = uri;
    // Between two videos this comes and goes: don't read files for that.
    const timer = setTimeout(async () => {
      const found = await invoke<Card | null>("mini_card").catch(() => null);
      if (found && wanted === uri) card = { uri: wanted, ...found };
    }, 200);
    return () => clearTimeout(timer);
  });

  return {
    get title() {
      return details?.title || cleanTitle(player.current?.title ?? "");
    },
    get artist() {
      return details?.artist ?? null;
    },
    get cover() {
      return details?.cover && details.cover !== badCover ? details.cover : null;
    },
    /** The cover couldn't be shown. */
    coverFailed() {
      badCover = details?.cover ?? null;
    },
  };
}
