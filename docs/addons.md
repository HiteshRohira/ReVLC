# Add-ons and Discover (Experimental)

> **Experimental:** ReVLC's add-on system is experimental, and its direction
> and final form are still being explored. Details, settings and behaviour may
> change.

**Discover** (in the sidebar) lists movies and series, their details and
where to play them from. All of it comes from add-ons you add yourself:
ReVLC ships with none of its own. Add-ons that speak the Stremio add-on
protocol work here.

## Adding one

Open **Discover → Add-ons** (or Settings → Extensions), paste the address of
the add-on's manifest (`https://…/manifest.json`; `stremio://` works too) and
click **Add**. An add-on that needs setting up gives you its address at the
end of its own setup page.

There you can also turn add-ons off, put them in order (details come from the
first that has them), and choose which rows Discover shows and in what order.

## What works

- Rows, genres and search, from add-ons with catalogs.
- Details, seasons and episodes, from the first add-on that has them.
- Sources that are direct links. They play in the normal player, with the
  headers the add-on asks for, and can be queued or copied.
- The next episode. Soon after one starts, the one after it goes into the
  queue, from the same release if there is one, so it follows by itself and
  with the Next button. That works from Continue watching too. It's not
  added when something else is queued already.

Torrents aren't played: set up a debrid service in the add-on, which turns
them into links. Subtitles from add-ons aren't used yet; the player's own
subtitle search is.

## Where it's kept

`addons.json` in ReVLC's data folder, readable only by you: an add-on's
address often has your keys in it. Pages of the app never get the address,
only the add-on's name and host. Code: `src-tauri/src/addons.rs` and
`ui/src/lib/addons.svelte.ts`.
