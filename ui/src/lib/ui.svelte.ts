export type HomeView = "home" | "videos" | "music" | "playlists" | "network" | "radio" | "podcasts" | "addons" | `extension:${string}`;

/** UI-only state shared between components. */
export const ui = $state({
  openMenus: 0,
  /** The pointer is over the player's control bar, which then stays up. */
  overControls: false,
  playlistOpen: false,
  /** The extension's panel that's open beside the video, if any (see shown.svelte.ts). */
  panelOpen: null as string | null,
  /** The open player popover, if any. */
  menu: null as "settings" | "subtitles" | null,
  /** The open modal dialog, if any. */
  dialog: null as "url" | "jump" | "disc" | "capture" | "info" | "playlist" | "server" | "podcast" | "subtitles" | "convert" | "jobs" | "stream" | "streams" | "extensions" | null,
  /** The media information dialog's tab. */
  infoTab: "general" as "general" | "codec" | "stats",
  effectsOpen: false,
  /** The floating tap-to-sync subtitle bar over the video. */
  subSyncOpen: false,
  /** The log, VLC's Messages window. */
  messagesOpen: false,
  helpOpen: false,
  settingsOpen: false,
  /** The tab Settings opens on, when something asks for one. */
  settingsTab: null as string | null,
  fullscreen: false,
  /** This window is the mini player now (see mini.svelte.ts). */
  mini: false,
  /** The sidebar section on show. Kept here so it's still there after playback. */
  homeView: "home" as HomeView,
  /** A library folder just added, for Videos to scroll to. */
  folderToShow: null as string | null,
  /** Goes up when Podcasts is picked in the sidebar while it's on show: back to its list. */
  podcastsPicked: 0,
  /** The same for an extension's page: back to its first view. */
  extensionPicked: 0,
});

/** Whether a key isn't a dialog's own: Settings or the shortcut list is over
 *  it, or Escape has just closed one of those. */
export const covered = (e: KeyboardEvent) => e.defaultPrevented || ui.settingsOpen || ui.helpOpen;
