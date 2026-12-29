// What each write does to the units, which is how the interface shows a write before the server
// confirms it. The server answers a write with the units as they then are, which replace these.

import type { DataOf, Kind, Mutation, Ui } from "./types";

export interface Units {
  get<K extends Kind>(kind: K, id: string): DataOf[K] | undefined;
  ids(kind: Kind): string[];
  set<K extends Kind>(kind: K, id: string, data: DataOf[K]): void;
  delete(kind: Kind, id: string): void;
}

function patch<K extends Kind>(units: Units, kind: K, id: string, change: (data: DataOf[K]) => DataOf[K]): void {
  const data = units.get(kind, id);
  if (data) units.set(kind, id, change(data));
}

export function applyMutation(m: Mutation, units: Units): void {
  switch (m.op) {
    case "set_release_new":
      return patch(units, "release", m.id, (r) => ({ ...r, new: m.value }));
    case "set_release_favorite":
      return patch(units, "release", m.id, (r) => ({ ...r, favorite: m.value }));
    case "set_release_rating":
      return patch(units, "release", m.id, (r) => ({ ...r, rating: m.value }));
    case "delete_release_cover":
      return patch(units, "release", m.id, (r) => ({ ...r, cover: null }));
    case "delete_release": {
      units.delete("release", m.id);
      for (const id of units.ids("track")) {
        if (units.get("track", id)?.release === m.id) units.delete("track", id);
      }
      return;
    }
    case "create_collage":
      if (!units.get("collage", m.name)) units.set("collage", m.name, { name: m.name, releases: [] });
      return;
    case "rename_collage": {
      const collage = units.get("collage", m.name);
      if (!collage) return;
      units.delete("collage", m.name);
      units.set("collage", m.new_name, { ...collage, name: m.new_name });
      return;
    }
    case "delete_collage":
      return units.delete("collage", m.name);
    case "add_release_to_collage":
      return patch(units, "collage", m.name, (c) =>
        c.releases.includes(m.release) ? c : { ...c, releases: [...c.releases, m.release] },
      );
    case "remove_release_from_collage":
      return patch(units, "collage", m.name, (c) => ({ ...c, releases: c.releases.filter((id) => id !== m.release) }));
    case "create_playlist":
      if (!units.get("playlist", m.name)) units.set("playlist", m.name, { name: m.name, tracks: [], cover: null });
      return;
    case "rename_playlist": {
      const playlist = units.get("playlist", m.name);
      if (!playlist) return;
      units.delete("playlist", m.name);
      units.set("playlist", m.new_name, { ...playlist, name: m.new_name });
      return;
    }
    case "delete_playlist":
      return units.delete("playlist", m.name);
    case "add_track_to_playlist":
      return patch(units, "playlist", m.name, (p) =>
        p.tracks.includes(m.track) ? p : { ...p, tracks: [...p.tracks, m.track] },
      );
    case "remove_track_from_playlist":
      return patch(units, "playlist", m.name, (p) => ({ ...p, tracks: p.tracks.filter((id) => id !== m.track) }));
    case "delete_playlist_cover":
      return patch(units, "playlist", m.name, (p) => ({ ...p, cover: null }));
    case "set_ui":
      return patch(units, "ui", "ui", (ui) => setUi(ui, m.key, m.value));
    // A new cover art shows once the server has it: its version is the server's to name.
    case "set_release_cover":
    case "set_playlist_cover":
      return;
  }
}

function setUi(ui: Ui, key: string, value: unknown): Ui {
  const path = key.split(".");
  if (path.length === 1) return { ...ui, [key]: value };
  const [, kind, option] = path as [string, string, string];
  const table = ui.tables[kind] ?? { columns: null, auto_columns: null, widths: {}, sort: null };
  const unset = option === "widths" ? {} : null;
  return { ...ui, tables: { ...ui.tables, [kind]: { ...table, [option]: value ?? unset } } };
}

/** The request that makes a write. */
export function requestOf(m: Mutation): { method: string; url: string; body: BodyInit; type: string } {
  if (m.op === "set_release_cover" || m.op === "set_playlist_cover") {
    const url =
      m.op === "set_release_cover"
        ? `/api/releases/${encodeURIComponent(m.id)}/cover`
        : `/api/playlists/${encodeURIComponent(m.name)}/cover`;
    return { method: "PUT", url, body: m.file, type: m.file.type };
  }
  return { method: "POST", url: "/api/mutations", body: JSON.stringify(m), type: "application/json" };
}
