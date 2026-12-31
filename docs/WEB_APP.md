# Using the Web App

The web app shows the library in a browser, on a computer or on a phone. It browses the same views
as the virtual filesystem, plays music, and makes the same changes that the virtual filesystem can
make.

# Starting and Stopping

```bash
$ music web serve
[15:41:13] INFO: Serving the web app at http://127.0.0.1:6871
```

`music web serve` runs in the background. Pass `-f` to keep it in the foreground. `music web stop`
stops it.

The web app is part of the `music` program; nothing else needs to be installed or served.

The web app updates on its own when the library changes. It reads the read cache, so for changes
that are made to the source directory directly, run `music cache watch` alongside it. See
[Maintaining the Cache](./CACHE_MAINTENANCE.md).

# Access

**The web app has no login.** Anyone who can reach its address can read and change the library. By
default, it listens on `127.0.0.1`, so only this computer can reach it.

To use it from a phone or another computer, put the devices on a private network such as Tailscale,
and set `web.host` to this computer's address on that network:

```toml
[web]
host = "100.101.102.103"
port = 6871
allowed_hosts = ["music.example.ts.net", "100.101.102.103"]
```

`allowed_hosts` lists the names that the web app answers to. It is optional, but set it when the web
app is reachable by name: it stops other websites from reaching the web app through your browser.
Do not expose the web app to the internet.

# Browsing

On a computer, the web app has three columns. The first lists the views. The second lists what the
selected view contains: releases, tracks, or, for views of artists, genres, descriptors, labels,
collages, and playlists, their values next to the releases or tracks of the selected value. The
third shows the selected release: its tracks on top, and its metadata below, on two pages.

- Click a row to select it. The arrow keys move the selection.
- Double-click a row, or press Enter, to play it.
- Press `/` to filter the list. The filter searches as you type.
- Click a column header to sort by it. Right-click the header, or use the columns button at the top
  right of the list, to choose the columns.
- Drag the borders between the columns, and the borders of the column headers, to resize them.
  Double-click a border between two panes to put it back where it is by default. The border under
  the tracks of the selection goes where it is dragged, past the last of the tracks.
- Rest the pointer on a button that shows only an icon to read what it does.
- Right-click a row for the actions on it.
- Every control works from the keyboard: Tab moves between the panes and the controls, the arrow
  keys move within a table, a list, or a menu, and Space plays and pauses.

The tracks table shows the artists of the tracks when they differ from the artists of the release,
and the album when the tracks come from more than one release.

On a phone, the web app shows one screen at a time: the views, then a list, then a release. The
lists are compact: each release and each track is one line, with its length at the end of the line.

- The dock at the bottom of the screen has the playing track, the position in it, and three tabs: the
  library, the search, and the changes that are not saved yet. Tap the playing track to open the
  player. Go back, or tap the library, to close it.
- The buttons over a list shuffle it, play it, filter it, and choose its order. A list that is
  ordered by name has letters down its side: tap one, or slide down them, to jump to it.
- Hold a row for the actions on it.
- In the player, the two outer buttons jump ten seconds back and ahead in the track. Tap the title
  to go to the release of the track.

The views are those of the virtual filesystem, unless `[[web.views]]` are configured. See
[Configuration](./CONFIGURATION.md).

# Making Changes

The web app can:

- Mark a release as a favorite, mark it as new, and rate it.
- Move a release to the trash.
- Set and delete the cover art of a release or a playlist.
- Create, rename, and delete collages and playlists.
- Add releases to and remove releases from collages, and tracks to and from playlists.

It cannot edit tags yet. Use `music releases edit` or the [metadata tools](./METADATA_TOOLS.md).

A change shows at once and is saved in the background. The top right of the list says whether
everything is saved. If the server cannot be reached, the changes are kept in the browser and are
saved when it can be. If a change is refused, it is reverted, and the web app says why and offers to
apply it again.

# Interface Settings

The widths of the columns and panes, the columns of each table, and its sort are saved in the
`[web.ui]` table of the configuration file, so every browser shares them. The web app keeps the
comments and the formatting of the file when it writes them. If the configuration file is read-only,
as it is when it is managed by Nix, the web app says that the setting was not saved.

# Reloading the Configuration

`music web reload` applies a changed configuration file to the running web app, as `music fs reload`
does for the virtual filesystem. `web.host` and `web.port` are the exception: they are applied when
the web app starts.
