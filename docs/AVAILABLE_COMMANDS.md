# Available Commands

This document lists the commands of the `music` command line interface.

Commands are grouped by the resource that they act on, so most commands have the form
`music {resource} {action}`. `reflush` and `version` are top-level commands. Run any command with `--help` to see its arguments and options.

- fs/ _(see [Browsing the Virtual Filesystem](./VIRTUAL_FILESYSTEM.md))_
  - `fs mount`: Mount the virtual filesystem onto the configured `$vfs_mount_dir`.
  - `fs reload`: Apply the current configuration file to the mounted virtual filesystem without
    remounting it.
  - `fs unmount`: Unmount the virtual filesystem by invoking `umount`.
- web/ _(see [Using the Web App](./WEB_APP.md))_
  - `web serve`: Serve the web app at the configured `web.host` and `web.port`.
  - `web reload`: Apply the current configuration file to the running web app without restarting
    it.
  - `web stop`: Stop the running web app.
- cache/ _(see [Maintaining the Cache](./CACHE_MAINTENANCE.md))_
  - `cache update`: Scan the source directory and update the read cache with any changes.
  - `cache watch`: Start a watcher that updates the read cache whenever a file or directory in the
    source directory changes.
  - `cache unwatch`: Kill the running cache watcher process.
- config/ _(see [Configuration](./CONFIGURATION.md))_
  - `config generate-completion`: Print a shell completion script to stdout.
  - `config preview-templates`: Preview your configured path templates with sample data.
- releases/ _(see [Managing Releases](./RELEASES.md))_
  - `releases print`: Print a single release's metadata in JSON.
  - `releases print-all`: Print all releases' metadata in JSON, optionally filtered by a matcher.
  - `releases edit`: Edit a release's metadata as a text file in your `$EDITOR`, or
    non-interactively with `--print` and `--apply`.
  - `releases toggle-new`: Toggle whether a release is flagged as "new".
  - `releases toggle-favorite`: Toggle whether a release is a favorite.
  - `releases set-rating`: Set a release's rating (1-100), or clear it with `--clear`.
  - `releases delete`: Remove a release from the library and move its source files to the trash bin.
  - `releases set-cover`: Set the cover art for a release. Replaces any existing cover art.
  - `releases delete-cover`: Remove the cover art of a release.
  - `releases run-rule`: Run one or more metadata actions on all tracks in the release.
  - `releases create-single`: Create a "phony" single release from a track and copy the track into
    the new release. `--loose-track` creates a loose track instead of a single, and
    `--update-references` repoints playlists at the new track.
- tracks/
  - `tracks print`: Print a single track's metadata in JSON.
  - `tracks print-all`: Print all tracks' metadata in JSON, optionally filtered by a matcher.
  - `tracks run-rule`: Run one or more metadata actions on a track.
- collages/ _(see [Managing Playlists & Collages](./PLAYLISTS_COLLAGES.md))_
  - `collages print`: Print a single collage's metadata in JSON.
  - `collages print-all`: Print all collages' metadata in JSON.
  - `collages create`: Create a new collage.
  - `collages edit`: Edit the releases in a collage as a text file. Supports reordering and removing
    releases. `--print` and `--apply` skip `$EDITOR`.
  - `collages delete`: Delete a collage. The collage's release list is moved to the trash bin.
  - `collages rename`: Rename a collage.
  - `collages add-release`: Add a release to a collage.
  - `collages remove-release`: Remove a release from a collage.
- playlists/ _(see [Managing Playlists & Collages](./PLAYLISTS_COLLAGES.md))_
  - `playlists print`: Print a single playlist's metadata in JSON.
  - `playlists print-all`: Print all playlists' metadata in JSON.
  - `playlists create`: Create a new playlist.
  - `playlists edit`: Edit the tracks in a playlist as a text file. Supports reordering and removing
    tracks. `--print` and `--apply` skip `$EDITOR`.
  - `playlists delete`: Delete a playlist. The playlist's track list is moved to the trash bin.
  - `playlists rename`: Rename a playlist.
  - `playlists add-track`: Add a track to a playlist.
  - `playlists remove-track`: Remove a track from a playlist.
  - `playlists set-cover`: Set the cover art for a playlist. Replaces any existing cover art.
  - `playlists delete-cover`: Remove the cover art of a playlist.
- artists/
  - `artists print`: Print a single artist's metadata and releases in JSON.
  - `artists print-all`: Print all artists' metadata and releases in JSON.
- genres/
  - `genres print`: Print a single genre's metadata and releases in JSON.
  - `genres print-all`: Print all genres' metadata and releases in JSON.
- labels/
  - `labels print`: Print a single label's metadata and releases in JSON.
  - `labels print-all`: Print all labels' metadata and releases in JSON.
- descriptors/
  - `descriptors print`: Print a single descriptor's metadata and releases in JSON.
  - `descriptors print-all`: Print all descriptors' metadata and releases in JSON.
- rules/ _(see [Improving Your Music Metadata](./METADATA_TOOLS.md))_
  - `rules run`: Run an ad hoc rule on the entire library. Preview its changes with the `--dry-run`
    flag.
  - `rules run-stored`: Run the rules stored in the configuration file.
- `reflush`: Rewrite the tags of a release (or all releases), move its embedded cover arts into an
  external cover art file, and rename its source directory and files per the source path templates.
  _(see [Managing Releases](./RELEASES.md#reflush-tags-and-rename-source-files))_
- `version`: Print the installed version.
