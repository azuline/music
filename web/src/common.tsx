// What the desktop and the phone layouts share: the state in the URL, the writes, and the menus and
// the dialogs that make them.

import { useCallback, useEffect, useMemo, useState } from "react";
import { useLocation, useSearch } from "wouter";
import { fold } from "./model";
import { store, useOutbox, useStatus } from "./store";
import { sync } from "./sync";
import type { Entity, Mutation, OutboxEntry } from "./types";
import { askNumber, askText, Button, confirm, cx, type IconName, type MenuAction, type MenuEntry } from "./ui";

// The state that is in the URL: the view, what is selected in it, and how it is filtered.

export interface Url {
  /** The name of the view, or null on the first page. */
  view: string | null;
  search: boolean;
  /** The value that is opened in a view of artists, genres, collages, and so on. */
  facet: string | null;
  /** The ID of the selected release or track. */
  selected: string | null;
  query: string;
  sort: string | null;
  page: number;
  /** What is open over the view on a phone. Going back closes it. */
  over: "player" | "changes" | null;
}

/** The icon of a view, by what it lists. */
export const ENTITY_ICONS: Record<Entity, IconName> = {
  release: "disc",
  track: "note",
  artist: "person",
  genre: "tag",
  descriptor: "tag",
  label: "barcode",
  collage: "library",
  playlist: "list",
};

/** The address of a view. */
export const viewPath = (view: string): string => `/v/${encodeURIComponent(view)}`;

export function useUrl(): [Url, (change: Partial<Url>, options?: { replace?: boolean }) => void] {
  const [path, navigate] = useLocation();
  const search = useSearch();
  const url = useMemo<Url>(() => {
    const params = new URLSearchParams(search);
    const over = params.get("over");
    // The path of the router is already decoded in part, so a name with a percent sign is read from the address itself.
    const view = path.startsWith("/v/") ? decodeURIComponent(location.pathname.slice(3)) : null;
    return {
      view,
      search: path === "/search",
      facet: params.get("f"),
      selected: params.get("sel"),
      query: params.get("q") ?? "",
      sort: params.get("sort"),
      page: Number(params.get("p") ?? "1") || 1,
      over: over === "player" || over === "changes" ? over : null,
    };
  }, [path, search]);
  const set = useCallback(
    (change: Partial<Url>, options?: { replace?: boolean }) => {
      const next = { ...url, ...change };
      // Another view has its own values, selection, and filter.
      if ("view" in change && change.view !== url.view) {
        if (!("facet" in change)) next.facet = null;
        if (!("selected" in change)) next.selected = null;
        if (!("query" in change)) next.query = "";
        next.sort = null;
        if (!("search" in change)) next.search = false;
      }
      if ("facet" in change && change.facet !== url.facet && !("selected" in change)) next.selected = null;
      if (next.selected !== url.selected && !("page" in change)) next.page = 1;
      const params = new URLSearchParams();
      if (next.facet !== null) params.set("f", next.facet);
      if (next.selected !== null) params.set("sel", next.selected);
      if (next.query) params.set("q", next.query);
      if (next.sort) params.set("sort", next.sort);
      if (next.page > 1) params.set("p", String(next.page));
      if (next.over !== null) params.set("over", next.over);
      const base = next.search ? "/search" : next.view === null ? "/" : viewPath(next.view);
      const query = params.toString();
      // The player and the changes are one step over the screen that they were opened from, which is
      // what `state` tells `closeOver`. One takes the place of the other.
      const swap = url.over !== null && next.over !== null;
      navigate(query ? `${base}?${query}` : base, {
        replace: options?.replace || (swap && url.over !== next.over),
        state: swap ? history.state : next.over !== null && !options?.replace ? { over: true } : null,
      });
    },
    [url, navigate],
  );
  return [url, set];
}

// The writes, as the interface makes them.

export const write = (mutation: Mutation, label: string): void => sync.mutate(mutation, label);

const releaseTitle = (id: string): string => store.get("release", id)?.title ?? "a release";
const trackTitle = (id: string): string => store.get("track", id)?.title ?? "a track";

export const actions = {
  setFavorite: (id: string, value: boolean) =>
    write({ op: "set_release_favorite", id, value }, `${value ? "Favorite" : "Unfavorite"} ${releaseTitle(id)}`),
  setNew: (id: string, value: boolean) =>
    write({ op: "set_release_new", id, value }, `Mark ${releaseTitle(id)} as ${value ? "new" : "not new"}`),
  setRating: (id: string, value: number | null) =>
    write(
      { op: "set_release_rating", id, value },
      value === null ? `Clear the rating of ${releaseTitle(id)}` : `Rate ${releaseTitle(id)} ${value}`,
    ),
  deleteRelease: (id: string) => write({ op: "delete_release", id }, `Move ${releaseTitle(id)} to the trash`),
  setReleaseCover: (id: string, file: Blob) =>
    write({ op: "set_release_cover", id, file }, `Set the cover of ${releaseTitle(id)}`),
  deleteReleaseCover: (id: string) =>
    write({ op: "delete_release_cover", id }, `Delete the cover of ${releaseTitle(id)}`),
  createCollage: (name: string) => write({ op: "create_collage", name }, `Create the collage ${name}`),
  renameCollage: (name: string, new_name: string) =>
    write({ op: "rename_collage", name, new_name }, `Rename the collage ${name} to ${new_name}`),
  deleteCollage: (name: string) => write({ op: "delete_collage", name }, `Delete the collage ${name}`),
  addToCollage: (name: string, release: string) =>
    write({ op: "add_release_to_collage", name, release }, `Add ${releaseTitle(release)} to ${name}`),
  removeFromCollage: (name: string, release: string) =>
    write({ op: "remove_release_from_collage", name, release }, `Remove ${releaseTitle(release)} from ${name}`),
  createPlaylist: (name: string) => write({ op: "create_playlist", name }, `Create the playlist ${name}`),
  renamePlaylist: (name: string, new_name: string) =>
    write({ op: "rename_playlist", name, new_name }, `Rename the playlist ${name} to ${new_name}`),
  deletePlaylist: (name: string) => write({ op: "delete_playlist", name }, `Delete the playlist ${name}`),
  addToPlaylist: (name: string, track: string) =>
    write({ op: "add_track_to_playlist", name, track }, `Add ${trackTitle(track)} to ${name}`),
  removeFromPlaylist: (name: string, track: string) =>
    write({ op: "remove_track_from_playlist", name, track }, `Remove ${trackTitle(track)} from ${name}`),
  setPlaylistCover: (name: string, file: Blob) =>
    write({ op: "set_playlist_cover", name, file }, `Set the cover of the playlist ${name}`),
  deletePlaylistCover: (name: string) =>
    write({ op: "delete_playlist_cover", name }, `Delete the cover of the playlist ${name}`),
  setUi: (key: string, value: unknown) => write({ op: "set_ui", key, value }, `Set ${key} of the interface`),
};

/** The release, collage, or playlist that a write is made to: what shows that the write is not confirmed. */
export function targetOf(m: Mutation): string | null {
  if ("id" in m) return m.id;
  if ("name" in m) return m.name;
  return null;
}

/** The state of a write that the server has not confirmed: it is being saved, or it was refused. */
export type WriteState = "pending" | "failed";

/** The mark at the start of a row whose write is not confirmed. */
export const WRITE_MARKS: Record<WriteState, string> = { pending: "mark-pending", failed: "mark-failed" };

/** The state of the unconfirmed writes to each release, collage, and playlist. */
export function writeStates(outbox: readonly OutboxEntry[]): Map<string, WriteState> {
  const states = new Map<string, WriteState>();
  for (const entry of outbox) {
    const target = targetOf(entry.mutation);
    if (target === null) continue;
    if (entry.error !== null) states.set(target, "failed");
    else if (!states.has(target)) states.set(target, "pending");
  }
  return states;
}

export function useWriteStates(): Map<string, WriteState> {
  const outbox = useOutbox();
  return useMemo(() => writeStates(outbox), [outbox]);
}

/**
 * Ask for an image file. The picker of the browser opens from an input that is never in the page,
 * since what asks for the file is an item of a menu that has closed by then.
 */
export function pickImage(): Promise<File | null> {
  return new Promise((resolve) => {
    const input = document.createElement("input");
    input.type = "file";
    input.accept = "image/jpeg,image/png";
    input.onchange = () => resolve(input.files?.[0] ?? null);
    input.oncancel = () => resolve(null);
    input.click();
  });
}

// The writes that ask first.

export async function rate(id: string): Promise<void> {
  const answer = await askNumber({
    title: "Rating",
    text: "From 1 to 100. Leave it empty to clear the rating.",
    value: store.get("release", id)?.rating ?? null,
    min: 1,
    max: 100,
    confirm: "Rate",
  });
  if (answer) actions.setRating(id, answer.value);
}

export async function deleteRelease(id: string): Promise<void> {
  const confirmed = await confirm({
    title: `Move ${store.get("release", id)?.title ?? "the release"} to the trash?`,
    text: "Its directory is moved to the trash of this computer.",
    confirm: "Move to trash",
  });
  if (confirmed) actions.deleteRelease(id);
}

/** Create a collage, with a release in it when one is given. Resolves to the name of the collage. */
export async function newCollage(release?: string): Promise<string | null> {
  const name = (await askText({ title: "New collage", value: "", confirm: "Create" }))?.trim();
  if (!name) return null;
  actions.createCollage(name);
  if (release) actions.addToCollage(name, release);
  return name;
}

/** Create a playlist, with a track in it when one is given. Resolves to the name of the playlist. */
export async function newPlaylist(track?: string): Promise<string | null> {
  const name = (await askText({ title: "New playlist", value: "", confirm: "Create" }))?.trim();
  if (!name) return null;
  actions.createPlaylist(name);
  if (track) actions.addToPlaylist(name, track);
  return name;
}

async function renameCollage(name: string, renamed: (name: string) => void): Promise<void> {
  const newName = (await askText({ title: `Rename ${name}`, value: name, confirm: "Rename" }))?.trim();
  if (!newName || newName === name) return;
  actions.renameCollage(name, newName);
  renamed(newName);
}

async function renamePlaylist(name: string, renamed: (name: string) => void): Promise<void> {
  const newName = (await askText({ title: `Rename ${name}`, value: name, confirm: "Rename" }))?.trim();
  if (!newName || newName === name) return;
  actions.renamePlaylist(name, newName);
  renamed(newName);
}

async function deleteCollage(name: string, deleted: () => void): Promise<void> {
  if (!(await confirm({ title: `Delete the collage ${name}?`, confirm: "Delete" }))) return;
  actions.deleteCollage(name);
  deleted();
}

async function deletePlaylist(name: string, deleted: () => void): Promise<void> {
  if (!(await confirm({ title: `Delete the playlist ${name}?`, confirm: "Delete" }))) return;
  actions.deletePlaylist(name);
  deleted();
}

// The menus.

/** The actions on a release. */
export function releaseMenu(id: string, context: { collage?: string | undefined; play?: (() => void) | undefined }): MenuEntry[] {
  const release = store.get("release", id);
  if (!release) return [];
  const entries: MenuEntry[] = [];
  if (context.play) entries.push({ label: "Play", action: context.play }, "separator");
  entries.push(
    { label: release.favorite ? "Unfavorite" : "Favorite", action: () => actions.setFavorite(id, !release.favorite) },
    { label: release.new ? "Mark as not new" : "Mark as new", action: () => actions.setNew(id, !release.new) },
    { label: "Rate…", action: () => void rate(id), hint: release.rating === null ? "" : String(release.rating) },
    "separator",
  );
  if (context.collage !== undefined) {
    const collage = context.collage;
    entries.push({ label: `Remove from ${collage}`, action: () => actions.removeFromCollage(collage, id) });
  }
  const collages: MenuAction[] = [...store.all("collage").values()]
    .sort((a, b) => a.name.localeCompare(b.name))
    .map((collage) => ({
      label: collage.name,
      disabled: collage.releases.includes(id),
      action: () => actions.addToCollage(collage.name, id),
    }));
  entries.push(
    { section: "Add to collage", actions: [...collages, { label: "New collage…", action: () => void newCollage(id) }] },
    "separator",
    { label: "Set cover…", action: () => void pickImage().then((file) => file && actions.setReleaseCover(id, file)) },
    { label: "Delete cover", disabled: !release.cover, action: () => actions.deleteReleaseCover(id) },
    "separator",
    { label: "Move to trash…", action: () => void deleteRelease(id) },
  );
  return entries;
}

/** The actions on a track. */
export function trackMenu(id: string, context: { playlist?: string | undefined; play?: (() => void) | undefined }): MenuEntry[] {
  const entries: MenuEntry[] = [];
  if (context.play) entries.push({ label: "Play", action: context.play }, "separator");
  if (context.playlist !== undefined) {
    const playlist = context.playlist;
    entries.push({ label: `Remove from ${playlist}`, action: () => actions.removeFromPlaylist(playlist, id) });
  }
  const playlists: MenuAction[] = [...store.all("playlist").values()]
    .sort((a, b) => a.name.localeCompare(b.name))
    .map((playlist) => ({
      label: playlist.name,
      disabled: playlist.tracks.includes(id),
      action: () => actions.addToPlaylist(playlist.name, id),
    }));
  entries.push({ section: "Add to playlist", actions: [...playlists, { label: "New playlist…", action: () => void newPlaylist(id) }] });
  return entries;
}

/** The actions on a collage. `renamed` is called with its new name, or with null when it is deleted. */
export function collageMenu(name: string, renamed: (name: string | null) => void): MenuEntry[] {
  return [
    { label: "Rename…", action: () => void renameCollage(name, renamed) },
    "separator",
    { label: "Delete…", action: () => void deleteCollage(name, () => renamed(null)) },
  ];
}

/** The actions on a playlist. `renamed` is called with its new name, or with null when it is deleted. */
export function playlistMenu(name: string, renamed: (name: string | null) => void): MenuEntry[] {
  const playlist = store.get("playlist", name);
  return [
    { label: "Rename…", action: () => void renamePlaylist(name, renamed) },
    { label: "Set cover…", action: () => void pickImage().then((file) => file && actions.setPlaylistCover(name, file)) },
    { label: "Delete cover", disabled: !playlist?.cover, action: () => actions.deletePlaylistCover(name) },
    "separator",
    { label: "Delete…", action: () => void deletePlaylist(name, () => renamed(null)) },
  ];
}

// The writes that the server has not confirmed.

function Change({ entry }: { entry: OutboxEntry }) {
  const failed = entry.error !== null;
  return (
    <li className={cx("flex items-start gap-2 py-1.5 pr-3 pl-4", failed ? "mark-failed" : "mark-pending")}>
      <div className="min-w-0 flex-1">
        <p className="truncate font-medium">{entry.label}</p>
        {failed && <p className="wrap-anywhere">{entry.error}</p>}
        <p className={cx("text-2xs phone:text-3xs", failed ? "text-dim" : "text-pending")}>{failed ? "Refused. The change was reverted." : "Saving"}</p>
      </div>
      {failed && (
        <div className="flex gap-1 phone:flex-col">
          <Button size="sm" onPress={() => sync.retry(entry.seq)}>
            Apply again
          </Button>
          <Button size="sm" onPress={() => sync.dismiss(entry.seq)}>
            Dismiss
          </Button>
        </div>
      )}
    </li>
  );
}

/** What the server has not confirmed yet: the writes that are being saved, and the ones that it refused. */
export function ChangeList() {
  const outbox = useOutbox();
  const status = useStatus();
  return (
    <>
      <p className="px-4 pb-3 text-dim phone:text-3xs">
        {status.connection === "offline"
          ? "The server cannot be reached. Changes are kept here and saved when it can."
          : outbox.length
            ? "Changes show at once, and are saved to the library in order."
            : "Every change is saved to the library."}
      </p>
      {outbox.length > 0 && (
        <ul className="pb-1.5">
          {outbox.map((entry) => (
            <Change key={entry.seq} entry={entry} />
          ))}
        </ul>
      )}
    </>
  );
}

/** Says that a write was refused, when one is. It floats over the layout, above what plays. */
export function RefusedToast() {
  const outbox = useOutbox();
  const [hidden, setHidden] = useState<number | null>(null);
  const entry = outbox.findLast((entry) => entry.error !== null);
  if (!entry || entry.seq === hidden) return null;
  return (
    <div
      role="status"
      className="fixed bottom-20 left-1/2 z-25 flex animate-fade max-w-[calc(100vw-20px)] -translate-x-1/2 items-center gap-2 rounded-2xl bg-popover py-1.5 pr-2 pl-4 shadow-popover inset-ring inset-ring-white/8 phone:inset-x-4 phone:bottom-36 phone:translate-x-0 phone:flex-wrap phone:font-medium"
    >
      <span className="mr-1 phone:flex-[1_1_180px]">
        Not saved: {entry.label}. {entry.error}
      </span>
      <Button size="sm" onPress={() => sync.retry(entry.seq)}>
        Apply again
      </Button>
      <Button size="sm" onPress={() => setHidden(entry.seq)}>
        Hide
      </Button>
    </div>
  );
}

/** The width that the layout of a phone is shown up to. The `phone` variant of the styles matches it. */
const PHONE = "(max-width: 760px)";

/** Whether the window is as narrow as a phone's. */
export function useIsPhone(): boolean {
  const [phone, setPhone] = useState(() => matchMedia(PHONE).matches);
  useEffect(() => {
    const media = matchMedia(PHONE);
    const change = () => setPhone(media.matches);
    media.addEventListener("change", change);
    return () => media.removeEventListener("change", change);
  }, []);
  return phone;
}

export const foldQuery = (query: string): string => fold(query.trim());
