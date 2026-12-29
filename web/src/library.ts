// What a view shows: its values, its releases, and its tracks, filtered and sorted.

import { useMemo } from "react";
import { allArtistNames, artistLine, compareText, fold, matches, yearOf } from "./model";
import { useUnits } from "./store";
import type { Entity, Release, Track, View } from "./types";

export interface FacetValue {
  value: string;
  count: number;
}

export interface ViewData {
  view: View | undefined;
  /** The values of a view of artists, genres, collages, and so on. */
  values: FacetValue[] | null;
  releases: Release[] | null;
  tracks: Track[] | null;
  /** Whether the rows are in an order of their own, as the tracks of a playlist are. */
  ordered: boolean;
}

export const FACETED: readonly Entity[] = ["artist", "genre", "descriptor", "label", "collage", "playlist"];

function valuesOf(entity: Entity, release: Release): string[] {
  switch (entity) {
    case "artist":
      return allArtistNames(release.artists);
    case "genre":
      return [...new Set([...release.genres, ...release.secondary_genres])];
    case "descriptor":
      return release.descriptors;
    case "label":
      return release.labels;
    default:
      return [];
  }
}

export function useSortedViews(): View[] {
  const views = useUnits("view");
  return useMemo(() => [...views.values()].sort((a, b) => a.position - b.position), [views]);
}

export function useViewData(name: string | null, facet: string | null): ViewData {
  const views = useUnits("view");
  const releases = useUnits("release");
  const tracks = useUnits("track");
  const collages = useUnits("collage");
  const playlists = useUnits("playlist");
  return useMemo(() => {
    const view = name === null ? undefined : views.get(name);
    const empty: ViewData = { view, values: null, releases: null, tracks: null, ordered: false };
    if (!view) return empty;
    const found = <T>(ids: readonly string[], units: ReadonlyMap<string, T>): T[] =>
      ids.map((id) => units.get(id)).filter((unit): unit is T => unit !== undefined);
    const shown = view.releases ? found(view.releases, releases) : [...releases.values()];
    switch (view.entity) {
      case "release":
        return { ...empty, releases: shown };
      case "track":
        return { ...empty, tracks: view.tracks ? found(view.tracks, tracks) : [...tracks.values()] };
      case "collage": {
        const values = [...collages.values()].map((c) => ({ value: c.name, count: c.releases.length }));
        const collage = facet === null ? undefined : collages.get(facet);
        return { ...empty, values, releases: collage ? found(collage.releases, releases) : null, ordered: true };
      }
      case "playlist": {
        const values = [...playlists.values()].map((p) => ({ value: p.name, count: p.tracks.length }));
        const playlist = facet === null ? undefined : playlists.get(facet);
        return { ...empty, values, tracks: playlist ? found(playlist.tracks, tracks) : null, ordered: true };
      }
      default: {
        const counts = new Map<string, number>();
        const selected: Release[] = [];
        for (const release of shown) {
          const values = valuesOf(view.entity, release);
          for (const value of values) counts.set(value, (counts.get(value) ?? 0) + 1);
          if (facet !== null && values.includes(facet)) selected.push(release);
        }
        const values = [...counts].map(([value, count]) => ({ value, count }));
        return { ...empty, values, releases: facet === null ? null : selected };
      }
    }
  }, [name, facet, views, releases, tracks, collages, playlists]);
}

export function sortValues(values: FacetValue[], query: string): FacetValue[] {
  const filtered = query ? values.filter((v) => matches(fold(v.value), query)) : values;
  return [...filtered].sort((a, b) => compareText(a.value, b.value));
}

// The text that a row is found by, folded once per row.
const releaseTexts = new WeakMap<Release, string>();
export function releaseText(r: Release): string {
  let text = releaseTexts.get(r);
  if (text === undefined) {
    text = fold([r.title, ...allArtistNames(r.artists), yearOf(r), ...r.genres, ...r.labels].join(" "));
    releaseTexts.set(r, text);
  }
  return text;
}

const trackTexts = new WeakMap<Track, string>();
export function trackText(t: Track): string {
  let text = trackTexts.get(t);
  if (text === undefined) {
    text = fold([t.title, ...allArtistNames(t.artists)].join(" "));
    trackTexts.set(t, text);
  }
  return text;
}

type Compare<T> = (a: T, b: T) => number;

const RELEASE_SORTS: Record<string, Compare<Release>> = {
  title: (a, b) => compareText(a.title, b.title),
  artists: (a, b) => compareText(artistLine(a.artists), artistLine(b.artists)),
  year: (a, b) => compareText(a.releasedate ?? a.originaldate ?? "", b.releasedate ?? b.originaldate ?? ""),
  type: (a, b) => compareText(a.type, b.type),
  genres: (a, b) => compareText(a.genres.join(", "), b.genres.join(", ")),
  labels: (a, b) => compareText(a.labels.join(", "), b.labels.join(", ")),
  rating: (a, b) => (a.rating ?? 0) - (b.rating ?? 0),
  added_at: (a, b) => compareText(a.added_at, b.added_at),
  favorite: (a, b) => Number(a.favorite) - Number(b.favorite),
  new: (a, b) => Number(a.new) - Number(b.new),
};

function sorted<T>(rows: T[], sort: readonly string[], sorts: Record<string, Compare<T>>): T[] {
  const compares = sort.flatMap((key) => {
    const descending = key.startsWith("-");
    const compare = sorts[descending ? key.slice(1) : key];
    return compare ? [descending ? (a: T, b: T) => compare(b, a) : compare] : [];
  });
  if (!compares.length) return rows;
  return [...rows].sort((a, b) => {
    for (const compare of compares) {
      const order = compare(a, b);
      if (order) return order;
    }
    return 0;
  });
}

export function filterReleases(rows: Release[], query: string, sort: readonly string[]): Release[] {
  const filtered = query ? rows.filter((r) => matches(releaseText(r), query)) : rows;
  return sorted(filtered, sort, RELEASE_SORTS);
}

export function filterTracks(
  rows: Track[],
  query: string,
  sort: readonly string[],
  releases: ReadonlyMap<string, Release>,
): Track[] {
  const filtered = query ? rows.filter((t) => matches(trackText(t), query)) : rows;
  const album = (t: Track) => releases.get(t.release)?.title ?? "";
  return sorted(filtered, sort, {
    title: (a, b) => compareText(a.title, b.title),
    artists: (a, b) => compareText(artistLine(a.artists), artistLine(b.artists)),
    album: (a, b) => compareText(album(a), album(b)),
    duration: (a, b) => a.duration - b.duration,
    position: (a, b) => compareText(a.discnumber, b.discnumber) || compareText(a.tracknumber, b.tracknumber),
  });
}
