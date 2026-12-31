// Reads of the library that the interface shares: names, orders, searches.

import type { Artists, Playlist, Release, Track } from "./types";

const MAIN_ROLES = ["main", "djmixer", "conductor", "composer"];

/** The names of the artists that a release or a track is credited to. */
export function artistNames(artists: Artists): string[] {
  for (const role of MAIN_ROLES) {
    const names = (artists[role] ?? []).filter((a) => !a.alias).map((a) => a.name);
    if (names.length) return names;
  }
  return Object.values(artists).flatMap((xs) => xs.filter((a) => !a.alias).map((a) => a.name));
}

export function artistLine(artists: Artists): string {
  const main = artistNames(artists);
  const guests = (artists["guest"] ?? []).filter((a) => !a.alias).map((a) => a.name);
  const line = main.join(", ") || "Unknown Artists";
  return guests.length && main.length ? `${line} feat. ${guests.join(", ")}` : line;
}

/** Every artist of a release in any role, with the aliases: the names that it is found under. */
export function allArtistNames(artists: Artists): string[] {
  return [...new Set(Object.values(artists).flatMap((xs) => xs.map((a) => a.name)))];
}

export const yearOf = (r: Release): string => (r.releasedate ?? r.originaldate ?? "").slice(0, 4);

/** The type of a release, as it is written in prose: "Album", "EP". */
export const typeOf = (r: Release): string => (r.type === "ep" ? "EP" : r.type.charAt(0).toUpperCase() + r.type.slice(1));

export function formatDuration(seconds: number): string {
  if (!Number.isFinite(seconds) || seconds < 0) seconds = 0;
  const s = Math.floor(seconds);
  const pad = (n: number) => String(n).padStart(2, "0");
  return s >= 3600
    ? `${Math.floor(s / 3600)}:${pad(Math.floor(s / 60) % 60)}:${pad(s % 60)}`
    : `${Math.floor(s / 60)}:${pad(s % 60)}`;
}

export function releaseCover(r: Release | undefined, size?: 64 | 512): string | null {
  if (!r?.cover) return null;
  return `/api/releases/${encodeURIComponent(r.id)}/cover?v=${r.cover}${size ? `&size=${size}` : ""}`;
}

export function playlistCover(p: Playlist | undefined, size?: 64 | 512): string | null {
  if (!p?.cover) return null;
  return `/api/playlists/${encodeURIComponent(p.name)}/cover?v=${p.cover}${size ? `&size=${size}` : ""}`;
}

/** Text in the form that it is searched in: lowercase, without accents. */
export function fold(text: string): string {
  return text
    .normalize("NFKD")
    .replace(/[\u0300-\u036f]/g, "")
    .toLowerCase();
}

/** Whether every word of a query is in a text. Both are folded. */
export function matches(haystack: string, query: string): boolean {
  for (const word of query.split(/\s+/)) {
    if (word && !haystack.includes(word)) return false;
  }
  return true;
}

const collator = new Intl.Collator(undefined, { numeric: true, sensitivity: "base" });
export const compareText = (a: string, b: string): number => collator.compare(a, b);

export function trackOrder(a: Track, b: Track): number {
  return compareText(a.discnumber, b.discnumber) || compareText(a.tracknumber, b.tracknumber);
}

/** The tracks of a release, in order. */
export function tracksOf(tracks: ReadonlyMap<string, Track>, release: string): Track[] {
  const found: Track[] = [];
  for (const track of tracks.values()) if (track.release === release) found.push(track);
  return found.sort(trackOrder);
}

export const plural = (n: number, noun: string): string => `${n.toLocaleString()} ${noun}${n === 1 ? "" : "s"}`;
