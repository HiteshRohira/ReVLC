import { invoke } from "@tauri-apps/api/core";

// What src-tauri/src/subtitle_search.rs sends and takes.

export interface Account {
  /** Who's signed in to OpenSubtitles. */
  user: string | null;
  /** Who was last, if that has run out. */
  lastUser: string | null;
  /** The user entered an API key of their own. */
  ownKey: boolean;
  /** This build has an API key. */
  builtIn: boolean;
  /** Where the login is kept: "Credential Manager". */
  place: string;
  /** The password is kept too, so signing in lasts; without it, a day. */
  keepsPassword: boolean;
}

export interface Start {
  uri: string;
  title: string;
  season: number | null;
  episode: number | null;
  languages: string[];
  allLanguages: [code: string, name: string][];
  /** The video can be searched for by its hash. */
  exact: boolean;
  account: Account;
}

export interface FoundSubtitles {
  fileId: number;
  language: string;
  release: string;
  title: string;
  downloads: number;
  rating: number;
  hashMatch: boolean;
  hearingImpaired: boolean;
  trusted: boolean;
  machine: boolean;
  foreignParts: boolean;
}

export interface Results {
  items: FoundSubtitles[];
  pages: number;
  exact: boolean;
}

export interface Added {
  name: string;
  besideVideo: boolean;
  loaded: boolean;
  /** The video had these subtitles before. */
  already: boolean;
  remaining: number | null;
}

export interface Problem {
  kind: "offline" | "limit" | "login" | "key" | "other";
  text: string;
}

/** What a failed command said, whatever it failed with. */
export function problem(e: unknown): Problem {
  return e && typeof e === "object" && "text" in e ? (e as Problem) : { kind: "other", text: String(e) };
}

/** Whether searching can work: there's an API key to use. */
export const hasKey = (a: Account) => a.builtIn || a.ownKey;

export const openSite = (page: "key" | "account" | "home") => void invoke("subtitle_site", { page }).catch(() => {});
