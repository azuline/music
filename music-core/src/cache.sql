-- All text that comes from audio tags, and all collage and playlist names, are Unicode NFC normalized,
-- so that visually identical values compare equal.

CREATE TABLE locks (
    name TEXT,
    -- Unix epoch.
    valid_until REAL NOT NULL,
    PRIMARY KEY (name, valid_until)
);

CREATE TABLE releases (
    id TEXT PRIMARY KEY,
    source_path TEXT NOT NULL UNIQUE,
    cover_image_path TEXT,
    -- ISO8601 timestamp.
    added_at TEXT NOT NULL,
    datafile_mtime TEXT NOT NULL,
    title TEXT NOT NULL,
    releasetype TEXT NOT NULL,
    releasedate TEXT,
    originaldate TEXT,
    compositiondate TEXT,
    recordingdate TEXT,
    edition TEXT,
    catalognumber TEXT,
    media TEXT,
    disctotal INTEGER NOT NULL,
    -- A sha256 of the release object, which can be used as a performant cache key.
    metahash TEXT NOT NULL UNIQUE,
    new BOOLEAN NOT NULL DEFAULT true,
    favorite BOOLEAN NOT NULL DEFAULT false,
    rating INTEGER
);
CREATE INDEX releases_source_path ON releases(source_path);
CREATE INDEX releases_new ON releases(new);
CREATE INDEX releases_favorite ON releases(favorite);
CREATE INDEX releases_rating ON releases(rating);

CREATE TABLE releases_genres (
    release_id TEXT REFERENCES releases(id) ON DELETE CASCADE,
    genre TEXT,
    position INTEGER NOT NULL,
    PRIMARY KEY (release_id, genre),
    UNIQUE (release_id, position)
);
CREATE INDEX releases_genres_release_id_position ON releases_genres(release_id, position);
CREATE INDEX releases_genres_genre ON releases_genres(genre);

CREATE TABLE releases_secondary_genres (
    release_id TEXT REFERENCES releases(id) ON DELETE CASCADE,
    genre TEXT,
    position INTEGER NOT NULL,
    PRIMARY KEY (release_id, genre),
    UNIQUE (release_id, position)
);
CREATE INDEX releases_secondary_genres_release_id_position ON releases_secondary_genres(release_id, position);
CREATE INDEX releases_secondary_genres_genre ON releases_secondary_genres(genre);

CREATE TABLE releases_descriptors (
    release_id TEXT REFERENCES releases(id) ON DELETE CASCADE,
    descriptor TEXT,
    position INTEGER NOT NULL,
    PRIMARY KEY (release_id, descriptor),
    UNIQUE (release_id, position)
);
CREATE INDEX releases_descriptors_release_id_position ON releases_descriptors(release_id, position);
CREATE INDEX releases_descriptors_descriptor ON releases_descriptors(descriptor);

CREATE TABLE releases_labels (
    release_id TEXT REFERENCES releases(id) ON DELETE CASCADE,
    label TEXT,
    position INTEGER NOT NULL,
    PRIMARY KEY (release_id, label),
    UNIQUE (release_id, position)
);
CREATE INDEX releases_labels_release_id_position ON releases_labels(release_id, position);
CREATE INDEX releases_labels_label ON releases_labels(label);

CREATE TABLE tracks (
    id TEXT PRIMARY KEY,
    source_path TEXT NOT NULL UNIQUE,
    source_mtime TEXT NOT NULL,
    title TEXT NOT NULL,
    release_id TEXT NOT NULL REFERENCES releases(id) ON DELETE CASCADE,
    tracknumber TEXT NOT NULL,
    -- Per-disc track total.
    tracktotal INTEGER NOT NULL,
    discnumber TEXT NOT NULL,
    duration_seconds INTEGER NOT NULL,
    -- Whether flushing the file's tags would change the file, meaning that the tags are not yet
    -- stored in the canonical format. A reflush only rewrites the tags of the tracks where this is
    -- true. Empty tags and missing tags compare equal, so files that older versions flushed with
    -- empty unset fields do not need a flush. Neither do files whose Vorbis comment keys only
    -- differ in case from the keys that we write.
    needs_tag_flush BOOLEAN NOT NULL,
    -- Whether the file has an embedded image. A reflush only looks for embedded cover arts to
    -- extract in the tracks where this is true.
    has_embedded_art BOOLEAN NOT NULL,
    -- A sha256 of the release object, which can be used as a performant cache
    -- key.
    metahash TEXT NOT NULL UNIQUE
);
CREATE INDEX tracks_source_path ON tracks(source_path);
CREATE INDEX tracks_release_id ON tracks(release_id);
CREATE INDEX tracks_ordering ON tracks(release_id, discnumber, tracknumber);
CREATE INDEX tracks_title ON tracks(title);
CREATE INDEX tracks_tracknumber ON tracks(tracknumber);
CREATE INDEX tracks_discnumber ON tracks(discnumber);

CREATE TABLE artist_role_enum (value TEXT PRIMARY KEY);
INSERT INTO artist_role_enum (value) VALUES
    ('main'),
    ('guest'),
    ('remixer'),
    ('producer'),
    ('composer'),
    ('conductor'),
    ('djmixer');

CREATE TABLE releases_artists (
    release_id TEXT REFERENCES releases(id) ON DELETE CASCADE,
    artist TEXT,
    role TEXT REFERENCES artist_role_enum(value) NOT NULL,
    position INTEGER NOT NULL,
    PRIMARY KEY (release_id, artist, role)
    UNIQUE (release_id, position)
);
CREATE INDEX releases_artists_release_id_position ON releases_artists(release_id, position);
CREATE INDEX releases_artists_artist ON releases_artists(artist);

CREATE TABLE tracks_artists (
    track_id TEXT REFERENCES tracks(id) ON DELETE CASCADE,
    artist TEXT,
    role TEXT REFERENCES artist_role_enum(value) NOT NULL,
    position INTEGER NOT NULL,
    PRIMARY KEY (track_id, artist, role),
    UNIQUE (track_id, position)
);
CREATE INDEX tracks_artists_track_id_position ON tracks_artists(track_id, position);
CREATE INDEX tracks_artists_artist ON tracks_artists(artist);

CREATE TABLE collages (
    name TEXT PRIMARY KEY,
    source_mtime TEXT NOT NULL
);

CREATE TABLE collages_releases (
    collage_name TEXT REFERENCES collages(name) ON DELETE CASCADE,
    -- We used to have a foreign key here with ON DELETE CASCADE, but we now do
    -- not, because not having one makes Music resilient to temporary track
    -- deletion and reinsertion.
    release_id TEXT,
    position INTEGER NOT NULL,
    missing BOOL NOT NULL
);
CREATE INDEX collages_releases_collage_name ON collages_releases(collage_name);
CREATE INDEX collages_releases_access ON collages_releases(collage_name, missing, release_id);

CREATE TABLE playlists (
    name TEXT PRIMARY KEY,
    source_mtime TEXT NOT NULL,
    cover_path TEXT
);

CREATE TABLE playlists_tracks (
    playlist_name TEXT REFERENCES playlists(name) ON DELETE CASCADE,
    -- We used to have a foreign key here with ON DELETE CASCADE, but we now do
    -- not, because not having one makes Music resilient to temporary track
    -- deletion and reinsertion, which happens during the cache update process
    -- if a release is renamed.
    track_id TEXT,
    position INTEGER NOT NULL,
    missing BOOL NOT NULL
);
CREATE INDEX playlists_tracks_playlist_name ON playlists_tracks(playlist_name);
CREATE INDEX playlists_tracks_access ON playlists_tracks(playlist_name, missing, track_id);

-- A full text search setup for rules engine performance. The point of this table is to enable
-- performant substring search, without requiring us to do a bunch of custom shit (just yet!). So
-- our shitty working hack is to create a shitload of single-character tokens.
--
-- We sync the virtual table with the source data by hand at the end of the
-- cache update sequence. We don't use automatic triggers in order to avoid
-- write amplification potentially affecting cache update performance.
CREATE VIRTUAL TABLE rules_engine_fts USING fts5 (
    tracktitle
  , tracknumber
  , tracktotal
  , discnumber
  , disctotal
  , releasetitle
  , releasetype
  , releasedate
  , originaldate
  , compositiondate
  , recordingdate
  , edition
  , catalognumber
  , media
  , genre
  , secondarygenre
  , descriptor
  , label
  , releaseartist
  , trackartist
  , new
  , favorite
  , rating
  -- Use standard unicode tokenizer; do not remove diacritics; treat everything we know as token.
  -- Except for the ¬, which is our "separator." We use that separator to produce single-character
  -- tokens.
  , tokenize="unicode61 remove_diacritics 0 categories 'L* M* N* P* S* Z* C*' separators '¬'"
);

-- These are views that we use when fetching entities. They aggregate associated relations into a
-- single view. We use ` ¬ ` as a delimiter for joined values, hoping that there are no conflicts.
--
-- Each relation is aggregated in a correlated subquery, which seeks into the relation's
-- `(release_id, position)` or `(track_id, position)` index. A lookup of one release or track then
-- only reads the rows of that release or track. Joining against a `GROUP BY` over each relation
-- instead makes SQLite aggregate the relations of the whole library on every lookup.

CREATE VIEW releases_view AS
    SELECT
        r.id
      , r.source_path
      , r.cover_image_path
      , r.added_at
      , r.datafile_mtime
      , r.title AS releasetitle
      , r.releasetype
      , r.releasedate
      , r.originaldate
      , r.compositiondate
      , r.recordingdate
      , r.edition
      , r.catalognumber
      , r.media
      , r.disctotal
      , r.new
      , r.favorite
      , r.rating
      , r.metahash
      , COALESCE((
            SELECT GROUP_CONCAT(genre, ' ¬ ')
            FROM (SELECT genre FROM releases_genres WHERE release_id = r.id ORDER BY position)
        ), '') AS genres
      , COALESCE((
            SELECT GROUP_CONCAT(genre, ' ¬ ')
            FROM (SELECT genre FROM releases_secondary_genres WHERE release_id = r.id ORDER BY position)
        ), '') AS secondary_genres
      , COALESCE((
            SELECT GROUP_CONCAT(descriptor, ' ¬ ')
            FROM (SELECT descriptor FROM releases_descriptors WHERE release_id = r.id ORDER BY position)
        ), '') AS descriptors
      , COALESCE((
            SELECT GROUP_CONCAT(label, ' ¬ ')
            FROM (SELECT label FROM releases_labels WHERE release_id = r.id ORDER BY position)
        ), '') AS labels
      , COALESCE((
            SELECT GROUP_CONCAT(artist, ' ¬ ')
            FROM (SELECT artist FROM releases_artists WHERE release_id = r.id ORDER BY position)
        ), '') AS releaseartist_names
      , COALESCE((
            SELECT GROUP_CONCAT(role, ' ¬ ')
            FROM (SELECT role FROM releases_artists WHERE release_id = r.id ORDER BY position)
        ), '') AS releaseartist_roles
    FROM releases r;

CREATE VIEW tracks_view AS
    SELECT
        t.id
      , t.source_path
      , t.source_mtime
      , t.title AS tracktitle
      , t.release_id
      , t.tracknumber
      , t.tracktotal
      , t.discnumber
      , t.duration_seconds
      , t.needs_tag_flush
      , t.has_embedded_art
      , t.metahash
      , COALESCE((
            SELECT GROUP_CONCAT(artist, ' ¬ ')
            FROM (SELECT artist FROM tracks_artists WHERE track_id = t.id ORDER BY position)
        ), '') AS trackartist_names
      , COALESCE((
            SELECT GROUP_CONCAT(role, ' ¬ ')
            FROM (SELECT role FROM tracks_artists WHERE track_id = t.id ORDER BY position)
        ), '') AS trackartist_roles
    FROM tracks t;
