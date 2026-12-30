# Configuration

This project is configured with a TOML file.

By default, the configuration file is located at `${XDG_CONFIG_HOME:-$HOME/.config}/music/config.toml`
on Linux and `~/Library/Application Support/music/config.toml` on MacOS. Pass the `--config/-c` flag to load
a configuration file from a different location.

The configuration options, with examples, are:

```toml
# =======================
# === Required values ===
# =======================

# The directory containing the music to manage. This directory must be
# organized in a specific way.
#
# All releases must be immediate child directories of the music_source_dir.
# Every track must belong to a "release" (meaning an album, single, EP, etc.).
# Loose audio files at the top level of the source directory are ignored.
#
# Collages and playlists are also stored in this directory, in the `!collages`
# and `!playlists` subdirectories.
music_source_dir = "~/.music-source"

# The directory to mount the virtual filesystem on.
vfs.mount_dir = "~/music"

# =======================
# === Optional values ===
# =======================

# If true, the `music reflush` command renames the directories and
# files in the source directory based on their tags. Source files are never
# renamed at any other time; the cache update does not move anything. This
# option only sets the command's default: pass `--rename` or `--no-rename` to
# override it for one run.
#
# The source files are renamed per the `path_templates.source.release` and
# `path_templates.source.track` configuration options.
#
# This option is false by default.
rename_source_files = false

# If true, the `music reflush` command moves the cover art embedded in
# the audio files into external cover art files, and removes the embedded
# copies. Cover art is never extracted at any other time. This option only sets
# the command's default: pass `--extract-covers` or `--no-extract-covers` to
# override it for one run.
#
# This option is false by default.
extract_embedded_cover_arts = false

# If true, the (transitive) parent genres of a release's genres are appended to
# the genre and secondary genre tags written to audio files. This lets other
# music software see the parent genres. The parent genres are written after a
# `\\PARENTS:\\` marker, e.g. `Deep House\\PARENTS:\\Dance;Electronic;Electronic Dance Music;House`.
# They are stripped back out when tags are read, so they never become genres of
# the release. See TAGGING_CONVENTIONS.md for more details.
#
# This option is false by default.
write_parent_genres = false

# Artist aliases: Grouping multiple names for the same artist together.
#
# Artists sometimes release under multiple names. This option makes the
# releases of "aliased" artists also appear under the main artist in the
# Artists view, so that all releases by an artist appear in a single spot,
# regardless of the name they were released under.
#
# Relationships are followed transitively. This means that if A is an alias of
# B, and B is an alias of C, then A will appear under C.
artist_aliases = [
  { artist = "Abakus", aliases = ["Cinnamon Chasers"] },
  { artist = "tripleS", aliases = ["EVOLution", "LOVElution", "+(KR)ystal Eyes", "Acid Angel From Asia", "Acid Eyes"] },
]

# Label aliases: Grouping multiple names for the same label together.
#
# This mirrors `artist_aliases`, but for record labels. Labels are sometimes
# renamed or run sublabels. This option makes the releases of "aliased" labels
# also appear under the main label in the Labels view.
#
# Relationships are followed transitively. This means that if A is an alias of
# B, and B is an alias of C, then A will appear under C.
label_aliases = [
  { label = "Anjunabeats", aliases = ["Anjunadeep"] },
  { label = "Warp", aliases = ["Warp Records", "Arbeit"] },
]

# Artists, genres, descriptors, and labels to show in their respective
# top-level virtual filesystem directories. By default, all artists, genres,
# descriptors, and labels are shown. If one of these options is set, only the
# listed values are shown. This is useful if you only care about a few specific
# genres or labels.
vfs.artists_whitelist = [ "xxx", "yyy" ]
vfs.genres_whitelist = [ "xxx", "yyy" ]
vfs.descriptors_whitelist = [ "xxx", "yyy" ]
vfs.labels_whitelist = [ "xxx", "yyy" ]
# Artists, genres, descriptors, and labels to hide from their respective
# top-level virtual filesystem directories. This is useful if there are a few
# values that you do not want to see, e.g. a one-off featured artist or a very
# niche genre.
#
# These options are mutually exclusive with the *_whitelist options: setting
# both for the same kind of entity is a configuration error.
vfs.artists_blacklist = [ "xxx" ]
vfs.genres_blacklist = [ "xxx" ]
vfs.descriptors_blacklist = [ "xxx" ]
vfs.labels_blacklist = [ "xxx" ]

# Artists, genres, descriptors, and labels to pin to the top of their
# respective top-level virtual filesystem directories. The directory name of a
# pinned entity is prefixed with `vfs.pinned_prefix`, so that it sorts before
# the others. For example, the pinned artist "xxx" is shown as
# `2. Artists/!xxx`. This is useful for quick access to your favorites.
#
# Pinning does not override the whitelist and blacklist options: a pinned
# entity that they hide stays hidden.
vfs.artists_pinned = [ "xxx" ]
vfs.genres_pinned = [ "xxx" ]
vfs.descriptors_pinned = [ "xxx" ]
vfs.labels_pinned = [ "xxx" ]
# The prefix of the directory names of pinned entities. Defaults to `!`. Pick a
# prefix that your file manager sorts before letters and digits. The prefix
# cannot be empty or contain characters that are illegal in filenames.
vfs.pinned_prefix = "!"

# Whether to hide the genres, descriptors, and labels that only appear on
# "new" releases from the Genres, Descriptors, and Labels views. This is useful
# if you fix the tags of new releases before unflagging them, as the tags of a
# freshly added release tend to be wrong.
#
# These options are false by default.
vfs.hide_genres_with_only_new_releases = true
vfs.hide_descriptors_with_only_new_releases = true
vfs.hide_labels_with_only_new_releases = true

# A file in a release directory is treated as the release's cover art if its
# filename has both:
#
# 1. A supported "stem" (the filename excluding the extension).
# 2. A supported "extension" (the file type).
#
# A file in the playlists directory is treated as a playlist's cover art if it
# has a supported extension and its stem is the name of the playlist.
#
# By default, the supported stems are "folder", "cover", "art", and "front",
# and the supported extensions are "jpg", "jpeg", and "png". Comparisons are
# case insensitive, so FOLDER.PNG also matches.
#
# Set the two options below to recognize other stems and extensions.
cover_art_stems = [ "folder", "cover", "art", "front" ]
valid_art_exts = [ "jpg", "jpeg", "png" ]

# Maximum number of bytes allowed in a filename. Set this according to the
# limits of the filesystem that holds your source directory. Defaults to 180.
#
# Names in the source directory are truncated to this length when they are
# renamed. The release and track names in the virtual filesystem are not
# truncated.
max_filename_bytes = 180

# Directories in the music source directory that should not be treated as
# releases. For example, if you use Syncthing versioning, the `.stversions`
# directory contains music files that should not be scanned.
#
# The `!collages` and `!playlists` directories are always ignored. You do not
# need to add them to this list.
ignore_release_directories = [ ".stversions" ]

# The directory to write the cache to. Defaults to:
# - Linux: `${XDG_CACHE_HOME:-$HOME/.cache}/music`
# - MacOS: `~/Library/Caches/music`
cache_dir = "~/.cache/music"

# Maximum number of threads to run in parallel. Defaults to $(nproc).
#
# This limits the parallelism of read cache updates and tag writes, and the
# number of workers that the virtual filesystem starts to handle requests.
max_proc = 4

# The templates used to format the release directory names and track filenames
# in the source directory and the virtual filesystem. See TEMPLATES.md for more
# details.
[path_templates]
default.release = """
{{ releaseartists | artistsfmt }} -
{% if releasedate %}{{ releasedate.year }}.{% endif %}
{{ releasetitle }}
{% if releasetype == "single" %}- {{ releasetype | releasetypefmt }}{% endif %}
"""
default.track = """
{% if disctotal > 1 %}{{ discnumber | rjust(2, '0') }}-{% endif %}{{ tracknumber | rjust(2, '0') }}.
{{ tracktitle }}
{% if trackartists.guest %}(feat. {{ trackartists.guest | artistsarrayfmt }}){% endif %}
"""

# The top-level directories of the virtual filesystem. By default, the views
# documented in VIRTUAL_FILESYSTEM.md are used. As soon as one view is defined
# here, the views defined here replace all of the default views.
#
# - `name` is the name of the directory.
# - `entity` is what the view lists: one of `release`, `track`, `artist`,
#   `genre`, `descriptor`, `label`, `collage`, or `playlist`.
# - `matcher` is optional. It is a rules engine matcher; only the releases and
#   tracks that match, and the artists, genres, etc. that have at least one of
#   them, are shown. `collage` and `playlist` views do not support it.
# - `path_templates.release`, `path_templates.track`, and
#   `path_templates.all_tracks` are optional. They override the templates in
#   `[path_templates]` for this view.
#
# See VIRTUAL_FILESYSTEM.md for more details.
[[vfs.views]]
name = "1. Releases"
entity = "release"

[[vfs.views]]
name = "2. K-Pop Artists"
entity = "artist"
matcher = "genre:^K-Pop$"
path_templates.release = "{{ releasedate.year }}. {{ releasetitle }}"

# The web app, which `music web serve` serves. See WEB_APP.md for more details.
[web]
# The address and the port that the web app listens on. The web app has no
# login: anyone who can reach this address can read and change the library. It
# listens on this computer only by default; to reach it from other devices, set
# the address of a private network interface, such as a Tailscale address.
# These two options are applied when the server starts, not on reload.
host = "127.0.0.1"
port = 6871
# The hostnames that the web app answers to. A request with any other `Host`
# header is refused. By default, every hostname is answered.
allowed_hosts = ["music.example.ts.net"]

# The views in the sidebar of the web app. By default, the views of the
# virtual filesystem are used. As soon as one view is defined here, the views
# defined here replace them. `name`, `entity`, and `matcher` mean what they
# mean in `[[vfs.views]]`.
[[web.views]]
name = "Releases"
entity = "release"

# The widths of the panes and the columns, sorts, and column widths of the
# tables of the web app. The web app writes these options itself when you
# resize a pane or change a table in the browser, and keeps the comments and
# the formatting of the rest of this file. You can also edit them by hand.
[web.ui]
sidebar_width = 180
detail_width = 420
# The share of the final column that the tracks table may take.
detail_split = 0.6

# One table per kind: `releases` and `tracks`.
[web.ui.tables.releases]
columns = ["cover", "title", "artists", "year", "genres", "rating", "favorite"]
sort = ["-added_at"]
widths = { artists = 240 }

# Stored metadata rules, which are run by the `music rules run-stored` command.
# See METADATA_TOOLS.md for more details.
[[stored_metadata_rules]]
matcher = "genre:^Kpop$"
actions = ["replace:K-Pop"]
```

# Reloading

The configuration file is read when a command starts.

A mounted virtual filesystem applies a changed configuration file without being remounted when you
run `music fs reload`. See
[Reloading the Configuration](./VIRTUAL_FILESYSTEM.md#reloading-the-configuration).

A running web app applies a changed configuration file when you run `music web reload`, except for
`web.host` and `web.port`, which need a restart. See [Using the Web App](./WEB_APP.md).

A running cache watcher does not pick up changes to the configuration file until it is restarted.

# Shell Completion

Shell completion is available for the `bash`, `zsh`, and `fish` shells. The following commands
enable it:

```bash
# Bash
$ music config generate-completion bash > ~/.config/music/completion.bash
$ echo ". ~/.config/music/completion.bash" >> ~/.bashrc

# Zsh
$ music config generate-completion zsh > ~/.config/music/completion.zsh
$ echo ". ~/.config/music/completion.zsh" >> ~/.zshrc

# Fish
$ music config generate-completion fish > ~/.config/fish/completions/music.fish
```

The scripts are self-contained. A script that was generated by an earlier version, which calls
`music` for its candidates, keeps working.

# Systemd

By default, the `music fs mount` and `music cache watch` commands spawn daemons that run in the
background.

However, these daemons do not recover from failure or start on boot. If you would like them to,
run them in the foreground under a service manager such as systemd.

A sample systemd service file for the virtual filesystem is:

```ini
[Install]
WantedBy=graphical-session.target

[Service]
ExecStart=/path/to/music fs mount --foreground
Restart=always

[Unit]
After=graphical-session-pre.target
PartOf=graphical-session.target
```

Or, as a Nix Home-Manager configuration:

```nix
systemd.user.services.music = {
  Install = {
    WantedBy = [ "graphical-session.target" ];
  };
  Service = {
    ExecStart = "${pkgs.music}/bin/music fs mount --foreground";
    Restart = "always";
  };
  Unit = {
    After = "graphical-session-pre.target";
    PartOf = "graphical-session.target";
  };
};
```

# Example

For a complete example, see
[my configuration file](https://github.com/azuline/nixos/blob/master/home/rose/config.toml).
