# Music

This project is a music manager for Unix-based systems.

At its core, this project is a library, written in Rust, that provides an opinionated set of functions for managing a music library. On top of the library are two thin frontends: a command line interface and a virtual filesystem, which ship together as the single `music` program. The library can also be scripted from Python.

The two frontends are meant to be combined with a file manager (like nnn) and a media player (like mpv) to form a complete music system.

This is a personal pet project and is provided as-is. Bug fix PRs are welcome; new feature PRs are not.

# Requirements

This project requires that:

- All music files are on the local computer, in a single music directory.
- Every release is a directory directly inside the music directory.
- Every track is part of a release (a release may consist of a single track).
- Every file in the music directory can be safely written to.
- The audio files are in a supported format: MP3, M4A, FLAC, Ogg Vorbis, or Opus.

> [!NOTE]
> This project writes to the managed audio files, starting with the first scan, which adds an ID tag to every file. If you do not want your audio files to be modified, for example because they are seeding in a BitTorrent client, then you should not use it.

# Design

This project was designed in response to my dislike of [beets](https://github.com/beetbox/beets). Its key design decisions and features are:

- The audio tags are the single source of truth for metadata. The internal database is only a read cache, which can be deleted and rebuilt at any time. The library's metadata can therefore never desync from the audio files, because the two are one and the same.
- Comprehensive yet opinionated tag semantics, which follow the conventions of What.CD/Redacted and RateYourMusic.
- Support for playlists, collages, ratings, and other music player state, as this project is meant to be the complete state-keeping backend of a music system.
- A metadata editing system that edits releases as text files and runs rules for bulk updates.

This project alone is not a full-featured music system, and _that's the point_. Compose it with other great tools to create the music system that works best for you. I recommend pairing it with:

1. A file manager, such as [nnn](https://github.com/jarun/nnn), [mc](https://midnight-commander.org/), or [ranger](https://github.com/ranger/ranger).
2. A media player, such as [mpv](https://mpv.io/).

# Installation

This project is installed with Nix Flakes. If you do not have Nix Flakes, install it with [this installer](https://github.com/DeterminateSystems/nix-installer).

Then install the latest release:

```bash
$ nix profile install github:azuline/music/release
```

> [!NOTE]
> The master branch tracks the unstable version, so its documentation may describe features that are not in the latest release. The documentation of the latest release is [here](https://github.com/azuline/music/blob/release/README.md).

Most users should install the latest release. To install the latest unstable version instead, run `nix profile install github:azuline/music/master`.

The flake has the following packages:

- `music` (the default): the `music` program, which is the command line interface, the virtual filesystem, and the cache watcher.
- `music-py`: the Python package `music`, for scripting.
- `all`: the `music` program, and a Python interpreter that has the `music` package.

The virtual filesystem needs FUSE: `fusermount3` on Linux, or [macFUSE](https://macfuse.github.io/) on macOS.

On macOS, enable the file system extension of macFUSE in System Settings > General > Login Items &
Extensions > File System Extensions. Before macOS 27, macFUSE does not tell a filesystem which user
makes a request, so the virtual filesystem is mounted for all users of the machine and not only for
its owner.

# Quickstart

Let's get it up and running!

First, confirm that the `music` command is installed:

```bash
$ music

Usage: music [OPTIONS] COMMAND [ARGS]...

  A music manager with a virtual filesystem.

Options:
  -v, --verbose      Emit verbose logging.
  -c, --config PATH  Override the config file location.
  --help             Show this message and exit.

Commands:
  artists      Manage artists.
  cache        Manage the read cache.
  collages     Manage collages.
  config       Utilities for configuring this project.
  descriptors  Manage descriptors.
  fs           Manage the virtual filesystem.
  genres       Manage genres.
  labels       Manage labels.
  playlists    Manage playlists.
  releases     Manage releases.
  rules        Run metadata update rules on the entire library.
  tracks       Manage tracks.
  version      Print version.
```

> [!NOTE]
> This quickstart assumes that you have a local "source directory" of music releases to manage. Each release must be a directory directly inside the source directory.

Great! Next, we'll (1) write a configuration file, (2) mount the virtual filesystem, and (3) play music!

1. A configuration file is required. On Linux, it is located at `$XDG_CONFIG_HOME/music/config.toml`, which is typically `~/.config/music/config.toml`. On MacOS, it is located at `~/Library/Application Support/music/config.toml`.

   Only two configuration options are required:

   ```toml
   # The directory of music to manage.
   # WARNING: The files in this directory WILL be modified by this project!
   music_source_dir = "~/.music-source"
   # The mountpoint for the virtual filesystem.
   vfs.mount_dir = "~/music"
   ```

   The full configuration specification is documented in [Configuration](./docs/CONFIGURATION.md).

2. Now mount the virtual filesystem:

   ```bash
   $ music fs mount
   [15:41:13] INFO: Updating cache for release BLACKPINK - 2016. SQUARE TWO
   [15:41:13] INFO: Updating cache for release BLACKPINK - 2016. SQUARE ONE
   [15:41:13] INFO: Updating cache for release LOOΠΔ - 2017. Kim Lip
   [15:41:13] INFO: Updating cache for release NewJeans - 2022. Ditto
   [15:41:13] INFO: Updating cache for release LOOΠΔ ODD EYE CIRCLE - 2017. Mix & Match
   [15:41:13] INFO: Updating cache for collage Road Trip
   [15:41:13] INFO: Updating cache for playlist Shower
   ```

   A log line is emitted whenever something significant happens. This is expected! The log lines above come from the `music fs mount` command indexing the `music_source_dir` at startup, in order to populate the read cache.

   The virtual filesystem reads the available music and its metadata from the read cache. The cache can fall out of sync with the source files if they are changed by another program. If that happens, the `music cache update` command resynchronizes them. See [Maintaining the Cache](./docs/CACHE_MAINTENANCE.md) for more on cache updates.

   Now that the virtual filesystem is mounted, let's take a look! Navigate to the configured `vfs.mount_dir`, and you should see your music:

   ```bash
   $ cd $vfs_mount_dir

   $ ls -1
   '1. Releases'
   '1. Releases - New'
   '1. Releases - Favorites'
   '1. Releases - Added On'
   '1. Releases - Released On'
   '2. Artists'
   '3. Genres'
   '4. Descriptors'
   '5. Labels'
   '6. Loose Tracks'
   '7. Collages'
   '8. Playlists'

   $ ls -1 "1. Releases/"
   'BLACKPINK - 2016. SQUARE ONE - Single'
   'BLACKPINK - 2016. SQUARE TWO - Single'
   'LOOΠΔ ODD EYE CIRCLE - 2017. Mix & Match - EP'
   'LOOΠΔ - 2017. Kim Lip - Single [NEW]'
   'NewJeans - 2022. Ditto - Single'
   ```

3. Let's play some music! Open a music file in your media player of choice. Mine is `mpv`:

   ```bash
   $ mpv "1. Releases/LOOΠΔ ODD EYE CIRCLE - 2017. Mix & Match - EP/04. LOOΠΔ ODD EYE CIRCLE - Chaotic.opus"
    (+) Audio --aid=1 'Chaotic' (opus 2ch 48000Hz)
   File tags:
    Artist: LOOΠΔ ODD EYE CIRCLE
    Album: Mix & Match
    Album_Artist: LOOΠΔ ODD EYE CIRCLE
    Date: 2017
    Genre: K-Pop
    Title: Chaotic
    Track: 4
   AO: [pipewire] 48000Hz stereo 2ch floatp
   ```

And that's it! When you are done, unmount the virtual filesystem with the `music fs unmount` command.

# Scripting

Everything that the `music` program does is a function of the library, and the library is available to Python as the `music` package. The package is a thin layer over the Rust library: its functions are the same ones that the `music` program runs, and it is fully typed.

```python
from music import Config, Matcher, find_releases_matching_rule, set_release_new, update_cache

c = Config.parse()
update_cache(c)
for release in find_releases_matching_rule(c, Matcher.parse("genre:K-Pop")):
    set_release_new(c, release.id, False)
```

Install the package with `nix profile install github:azuline/music/release#all`, or build its wheel with [maturin](https://www.maturin.rs/) from the `music-py` directory. See [Architecture](./docs/ARCHITECTURE.md) for how the package is put together.

# Learn More

The following documents cover each topic in more depth:

- [Configuration](./docs/CONFIGURATION.md)
- [Available Commands](./docs/AVAILABLE_COMMANDS.md)
- [Browsing the Virtual Filesystem](./docs/VIRTUAL_FILESYSTEM.md)
- [Using the Web App](./docs/WEB_APP.md)
- [Managing Releases](./docs/RELEASES.md)
- [Managing Playlists & Collages](./docs/PLAYLISTS_COLLAGES.md)
- [Improving Your Music Metadata](./docs/METADATA_TOOLS.md)
- [Maintaining the Cache](./docs/CACHE_MAINTENANCE.md)
- [Directory & Filename Templates](./docs/TEMPLATES.md)
- [Tagging Conventions](./docs/TAGGING_CONVENTIONS.md)
- [Architecture](./docs/ARCHITECTURE.md)

# License

```
Copyright 2023 blissful <blissful@sunsetglow.net>

Licensed under the Apache License, Version 2.0 (the "License");
you may not use this file except in compliance with the License.
You may obtain a copy of the License at

   http://www.apache.org/licenses/LICENSE-2.0

Unless required by applicable law or agreed to in writing, software
distributed under the License is distributed on an "AS IS" BASIS,
WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
See the License for the specific language governing permissions and
limitations under the License.
```
