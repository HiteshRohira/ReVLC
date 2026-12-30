export type HomeView = "home" | "videos" | "music" | "playlists" | "network" | "radio" | "podcasts" | "addons" | `extension:${string}`;

/** UI-only state shared between components. */
export const ui = $state({
  openMenus: 0,
  /** The pointer is over the player's control bar, which then stays up. */
  overControls: false,
  /** What's open beside or under the video, one at a time: "queue", "effects", "messages" (VLC's log), or an add-on's panel by its key (see shown.svelte.ts). */
  side: null as string | null,
  /** Room the recording, conversion, stream and sleep timer labels take at the top right. */
  labelsWidth: 0,
  /** The open player popover, if any. */
  menu: null as "settings" | "subtitles" | null,
  /** The open modal dialog, if any. */
  dialog: null as "url" | "jump" | "disc" | "capture" | "info" | "playlist" | "server" | "podcast" | "subtitles" | "convert" | "jobs" | "stream" | "streams" | "extensions" | "about" | null,
  /** The media information dialog's tab. */
  infoTab: "general" as "general" | "codec" | "stats",
  /** The subtitles menu was asked for to sync them, so it shows that part. */
  syncAsked: false,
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

/** Opens what goes beside the video in place of what was there, or closes it. */
export const toggleSide = (what: string) => (ui.side = ui.side === what ? null : what);

/** Whether a key isn't a dialog's own: Settings or the shortcut list is over
 *  it, or Escape has just closed one of those. */
export const covered = (e: KeyboardEvent) => e.defaultPrevented || ui.settingsOpen || ui.helpOpen;
