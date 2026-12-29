// The units that the server syncs. See `src/web.rs`.

export type Kind = "release" | "track" | "collage" | "playlist" | "view" | "ui";

export interface Artist {
  name: string;
  alias: boolean;
}
export type Artists = Record<string, Artist[]>;

export interface Release {
  id: string;
  title: string;
  type: string;
  releasedate: string | null;
  originaldate: string | null;
  compositiondate: string | null;
  recordingdate: string | null;
  edition: string | null;
  catalognumber: string | null;
  media: string | null;
  new: boolean;
  favorite: boolean;
  rating: number | null;
  disctotal: number;
  genres: string[];
  parent_genres: string[];
  secondary_genres: string[];
  parent_secondary_genres: string[];
  descriptors: string[];
  labels: string[];
  artists: Artists;
  added_at: string;
  /** The version of the cover art, when the release has one. */
  cover: string | null;
}

export interface Track {
  id: string;
  release: string;
  title: string;
  tracknumber: string;
  tracktotal: number;
  discnumber: string;
  duration: number;
  artists: Artists;
}

export interface Collage {
  name: string;
  releases: string[];
}

export interface Playlist {
  name: string;
  tracks: string[];
  cover: string | null;
}

export type Entity = "release" | "track" | "artist" | "genre" | "descriptor" | "label" | "collage" | "playlist";

export interface View {
  name: string;
  entity: Entity;
  position: number;
  /** The releases that the view shows. Null shows every release. */
  releases: string[] | null;
  tracks: string[] | null;
}

export interface TableSettings {
  columns: string[] | null;
  auto_columns: string[] | null;
  widths: Record<string, number>;
  sort: string[] | null;
}

export interface Ui {
  sidebar_width: number | null;
  detail_width: number | null;
  detail_split: number | null;
  tables: Record<string, TableSettings>;
}

export interface DataOf {
  release: Release;
  track: Track;
  collage: Collage;
  playlist: Playlist;
  view: View;
  ui: Ui;
}

export interface Unit<K extends Kind = Kind> {
  kind: K;
  id: string;
  hash: string;
  data: DataOf[K];
}

export interface UnitRef {
  kind: Kind;
  id: string;
}

export const keyOf = (kind: string, id: string): string => `${kind}:${id}`;

/** A write. The ones with `op` are sent to `/api/mutations` as they are. */
export type Mutation =
  | { op: "set_release_new"; id: string; value: boolean }
  | { op: "set_release_favorite"; id: string; value: boolean }
  | { op: "set_release_rating"; id: string; value: number | null }
  | { op: "delete_release"; id: string }
  | { op: "delete_release_cover"; id: string }
  | { op: "create_collage"; name: string }
  | { op: "rename_collage"; name: string; new_name: string }
  | { op: "delete_collage"; name: string }
  | { op: "add_release_to_collage"; name: string; release: string }
  | { op: "remove_release_from_collage"; name: string; release: string }
  | { op: "create_playlist"; name: string }
  | { op: "rename_playlist"; name: string; new_name: string }
  | { op: "delete_playlist"; name: string }
  | { op: "add_track_to_playlist"; name: string; track: string }
  | { op: "remove_track_from_playlist"; name: string; track: string }
  | { op: "delete_playlist_cover"; name: string }
  | { op: "set_ui"; key: string; value: unknown }
  // The cover arts are uploaded as files.
  | { op: "set_release_cover"; id: string; file: Blob }
  | { op: "set_playlist_cover"; name: string; file: Blob };

/** A write that the server has not confirmed. */
export interface OutboxEntry {
  /** Orders the outbox. */
  seq: number;
  mutation: Mutation;
  /** What the write does, for the list of changes. */
  label: string;
  /** Set when the server refused the write. The write is then no longer applied to the library. */
  error: string | null;
}

export type Connection = "loading" | "online" | "offline";
