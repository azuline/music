// The pieces that the desktop and the phone layouts share.

import { type ReactNode, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { Dialog, Menu, MenuItem, Modal, ModalOverlay, Popover, Separator } from "react-aria-components";
import { useLocation, useSearch } from "wouter";
import { fold } from "./model";
import { store } from "./store";
import { sync } from "./sync";
import type { Mutation, OutboxEntry } from "./types";

// Icons.

const PATHS = {
  play: "M5 2.5v11l9-5.5z",
  pause: "M4 2.5h3v11H4zM9 2.5h3v11H9z",
  next: "M3 2.5v11l7-5.5zM11 2.5h2v11h-2z",
  previous: "M13 2.5v11L6 8zM3 2.5h2v11H3z",
  heart: "M8 14S1.5 10 1.5 5.6A3.4 3.4 0 0 1 8 4.2a3.4 3.4 0 0 1 6.5 1.4C14.500 10 8 14 8 14z",
  more: "M3 6.5a1.500 1.500 0 1 1 0 3 1.500 1.500 0 0 1 0-3zm5 0a1.500 1.500 0 1 1 0 3 1.500 1.500 0 0 1 0-3zm5 0a1.500 1.500 0 1 1 0 3 1.500 1.500 0 0 1 0-3z",
  search: "M7 1.500a5.500 5.500 0 0 1 4.400 8.800l3.100 3.100-1.100 1.100-3.100-3.100A5.500 5.500 0 1 1 7 1.500zm0 1.600a3.900 3.900 0 1 0 0 7.800 3.900 3.900 0 0 0 0-7.800z",
  left: "M10.500 2 4.500 8l6 6 1.100-1.100L6.700 8l4.900-4.900z",
  right: "M5.500 2l6 6-6 6-1.100-1.100L9.300 8 4.400 3.100z",
  shuffle: "M11 2l3 2.500L11 7V5.300H9.600L4.800 12H2v-1.600h2L8.800 3.700H11zM2 3.700h2.800l1.500 2.100-1 1.400-1.300-1.900H2zm9 5.300l3 2.500-3 2.500v-1.700H8.800L7.600 10.600l1-1.400 1 1.500H11z",
  repeat: "M11 1.500l3 2.500-3 2.500V4.800H4.600v3H3V3.200h8zM5 14.500 2 12l3-2.500v1.700h6.400v-3H13v4.600H5z",
  plus: "M7.200 2h1.600v5.200H14v1.600H8.800V14H7.200V8.800H2V7.200h5.200z",
  sync: "M8 2a6 6 0 0 1 5.700 4.200l-1.500.5A4.400 4.400 0 0 0 4.600 5.200L6.400 7H2V2.600l1.500 1.500A6 6 0 0 1 8 2zm6 7v4.400l-1.500-1.500A6 6 0 0 1 2.300 9.800l1.500-.5a4.400 4.400 0 0 0 7.600 1.500L9.600 9z",
  library: "M2 2h2v12H2zm3.500 0h2v12h-2zm4 .6 1.900-.5 3 11.300-1.900.5z",
  menu: "M2 3.500h12v1.600H2zm0 3.700h12v1.600H2zm0 3.700h12v1.600H2z",
  disc: "M8 1.500a6.500 6.500 0 1 1 0 13 6.500 6.500 0 0 1 0-13zm0 4.700a1.800 1.800 0 1 0 0 3.600 1.800 1.800 0 0 0 0-3.600z",
  note: "M6 2.500 13 1v9.500a2.300 2.300 0 1 1-1.500-2.200V4.300L7.500 5.200v6.600A2.300 2.300 0 1 1 6 9.600z",
  person: "M8 1.800a3 3 0 1 1 0 6 3 3 0 0 1 0-6zM2.500 14c0-3 2.400-4.800 5.500-4.800s5.500 1.800 5.500 4.800z",
  tag: "M2 2h5.600l6.600 6.600-5.600 5.600L2 7.600zm3 1.900a1.100 1.100 0 1 0 0 2.200 1.100 1.100 0 0 0 0-2.200z",
  list: "M2 3h1.800v1.800H2zm3.400.1H14v1.600H5.400zM2 7.100h1.800v1.800H2zm3.400.1H14v1.600H5.400zM2 11.200h1.800V13H2zm3.400.1H14v1.600H5.400z",
  close: "M3.600 2.500 8 6.900l4.400-4.400 1.100 1.100L9.100 8l4.400 4.400-1.100 1.100L8 9.100l-4.400 4.400-1.100-1.100L6.900 8 2.500 3.600z",
} as const;

export function Icon({ name }: { name: keyof typeof PATHS }) {
  return (
    <svg viewBox="0 0 16 16" aria-hidden="true">
      <path d={PATHS[name]} />
    </svg>
  );
}

export function Cover({ src, alt = "" }: { src: string | null; alt?: string }) {
  if (!src) {
    return (
      <span className="nocover">
        <Icon name="disc" />
      </span>
    );
  }
  return <img src={src} alt={alt} loading="lazy" decoding="async" />;
}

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
}

export function useUrl(): [Url, (change: Partial<Url>, options?: { replace?: boolean }) => void] {
  const [path, navigate] = useLocation();
  const search = useSearch();
  const url = useMemo<Url>(() => {
    const params = new URLSearchParams(search);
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
      const base = next.search ? "/search" : next.view === null ? "/" : `/v/${encodeURIComponent(next.view)}`;
      const query = params.toString();
      navigate(query ? `${base}?${query}` : base, { replace: options?.replace });
    },
    [url, navigate],
  );
  return [url, set];
}

// A list that renders only the rows in view. The rows have one height.

export function VirtualList<T>(props: {
  rows: readonly T[];
  rowHeight: number;
  className?: string;
  /** The space above the rows that scrolls with them, as the header of a table. */
  header?: ReactNode;
  headerHeight?: number;
  footer?: ReactNode;
  render: (row: T, index: number, style: { top: number; height: number }) => ReactNode;
  /** The index of a row to keep in view. */
  reveal?: number;
  onKeyDown?: (event: React.KeyboardEvent) => void;
  label?: string;
  id?: string;
}) {
  const { rows, rowHeight, headerHeight = 0 } = props;
  const ref = useRef<HTMLDivElement>(null);
  const [range, setRange] = useState({ top: 0, height: 800 });
  const measure = useCallback(() => {
    const el = ref.current;
    if (el) setRange((old) => (old.top === el.scrollTop && old.height === el.clientHeight ? old : { top: el.scrollTop, height: el.clientHeight }));
  }, []);
  useLayoutEffect(() => {
    measure();
    const el = ref.current;
    if (!el) return;
    const observer = new ResizeObserver(measure);
    observer.observe(el);
    return () => observer.disconnect();
  }, [measure]);
  const { reveal } = props;
  useEffect(() => {
    const el = ref.current;
    if (!el || reveal === undefined || reveal < 0) return;
    const top = headerHeight + reveal * rowHeight;
    if (top < el.scrollTop + headerHeight) el.scrollTop = top - headerHeight;
    else if (top + rowHeight > el.scrollTop + el.clientHeight - 84) el.scrollTop = top + rowHeight - el.clientHeight + 84;
  }, [reveal, rowHeight, headerHeight]);

  const first = Math.max(0, Math.floor((range.top - headerHeight) / rowHeight) - 8);
  const last = Math.min(rows.length, Math.ceil((range.top + range.height) / rowHeight) + 8);
  const visible: ReactNode[] = [];
  for (let i = first; i < last; i++) {
    visible.push(props.render(rows[i] as T, i, { top: i * rowHeight, height: rowHeight }));
  }
  return (
    <div
      ref={ref}
      id={props.id}
      className={props.className}
      onScroll={measure}
      onKeyDown={props.onKeyDown}
      tabIndex={props.onKeyDown ? 0 : undefined}
      role={props.onKeyDown ? "listbox" : undefined}
      aria-label={props.label}
    >
      {props.header}
      <div className="vl" style={{ position: "relative", height: rows.length * rowHeight }}>
        {visible}
      </div>
      {props.footer}
    </div>
  );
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

/** The state of the unconfirmed writes to each release, collage, and playlist. */
export function writeStates(outbox: readonly OutboxEntry[]): Map<string, "s-p" | "s-f"> {
  const states = new Map<string, "s-p" | "s-f">();
  for (const entry of outbox) {
    const target = targetOf(entry.mutation);
    if (target === null) continue;
    if (entry.error !== null) states.set(target, "s-f");
    else if (!states.has(target)) states.set(target, "s-p");
  }
  return states;
}

/** Ask for an image file. */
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

// Dialogs: a question that the interface asks, answered by a promise.

interface Question {
  title: string;
  text?: string;
  /** The value that a text field starts with. Without it, the dialog only confirms. */
  input?: string;
  number?: boolean;
  confirm: string;
  resolve: (answer: string | null) => void;
}

let showQuestion: (question: Question | null) => void = () => {};

export function ask(question: Omit<Question, "resolve">): Promise<string | null> {
  return new Promise((resolve) => showQuestion({ ...question, resolve }));
}

export function DialogHost() {
  const [question, setQuestion] = useState<Question | null>(null);
  const [value, setValue] = useState("");
  useEffect(() => {
    showQuestion = (question) => {
      setValue(question?.input ?? "");
      setQuestion(question);
    };
  }, []);
  if (!question) return null;
  const answer = (answer: string | null) => {
    question.resolve(answer);
    setQuestion(null);
  };
  return (
    <ModalOverlay className="modal-bg" isOpen isDismissable onOpenChange={(open) => !open && answer(null)}>
      <Modal>
        <Dialog className="dlg" aria-label={question.title}>
          <form
            onSubmit={(event) => {
              event.preventDefault();
              answer(value);
            }}
          >
            <h2>{question.title}</h2>
            {question.text && <p>{question.text}</p>}
            {question.input !== undefined && (
              <input
                className="t"
                autoFocus
                aria-label={question.title}
                type={question.number ? "number" : "text"}
                min={1}
                max={100}
                value={value}
                onChange={(event) => setValue(event.target.value)}
              />
            )}
            <div className="btns">
              <button type="button" className="btn" onClick={() => answer(null)}>
                Cancel
              </button>
              <button type="submit" className="btn pri">
                {question.confirm}
              </button>
            </div>
          </form>
        </Dialog>
      </Modal>
    </ModalOverlay>
  );
}

// Menus: the actions on a row, opened where it was clicked.

export type MenuEntry =
  | { label: string; action: () => void; disabled?: boolean; hint?: string }
  | { heading: string }
  | "separator";

interface OpenMenu {
  x: number;
  y: number;
  entries: MenuEntry[];
}

let showMenu: (menu: OpenMenu) => void = () => {};

export function openMenu(event: { clientX: number; clientY: number; preventDefault(): void }, entries: MenuEntry[]): void {
  event.preventDefault();
  showMenu({ x: event.clientX, y: event.clientY, entries });
}

/** Open a menu below an element, as a button's. */
export function openMenuAt(element: Element, entries: MenuEntry[]): void {
  const box = element.getBoundingClientRect();
  showMenu({ x: box.left, y: box.bottom + 4, entries });
}

export function MenuHost() {
  const [menu, setMenu] = useState<OpenMenu | null>(null);
  const anchor = useRef<HTMLDivElement>(null);
  useEffect(() => {
    showMenu = setMenu;
  }, []);
  return (
    <>
      <div ref={anchor} style={{ position: "fixed", left: menu?.x ?? 0, top: menu?.y ?? 0, width: 0, height: 0 }} />
      <Popover
        triggerRef={anchor}
        isOpen={menu !== null}
        onOpenChange={(open) => !open && setMenu(null)}
        placement="bottom start"
        offset={0}
      >
        <Menu className="menu" aria-label="Actions" autoFocus="first" onClose={() => setMenu(null)}>
          {menu?.entries.map((entry, i) =>
            entry === "separator" ? (
              <Separator key={i} />
            ) : "heading" in entry ? (
              <MenuItem key={i} isDisabled textValue={entry.heading}>
                {entry.heading}
              </MenuItem>
            ) : (
              <MenuItem key={i} isDisabled={entry.disabled} onAction={entry.action} textValue={entry.label}>
                <span>{entry.label}</span>
                {entry.hint && <kbd>{entry.hint}</kbd>}
              </MenuItem>
            ),
          )}
        </Menu>
      </Popover>
    </>
  );
}

/** The actions on a release. */
export function releaseMenu(id: string, context: { collage?: string | undefined; play?: (() => void) | undefined }): MenuEntry[] {
  const release = store.get("release", id);
  if (!release) return [];
  const collages = [...store.all("collage").keys()].sort();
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
  entries.push({ heading: "Add to collage" });
  for (const name of collages) {
    const has = store.get("collage", name)?.releases.includes(id);
    entries.push({ label: name, disabled: has, action: () => actions.addToCollage(name, id) });
  }
  entries.push({ label: "New collage…", action: () => void newCollage(id) }, "separator");
  entries.push({ label: "Set cover…", action: () => void pickImage().then((file) => file && actions.setReleaseCover(id, file)) });
  entries.push({ label: "Delete cover", disabled: !release.cover, action: () => actions.deleteReleaseCover(id) });
  entries.push("separator", { label: "Move to trash…", action: () => void deleteRelease(id) });
  return entries;
}

/** The actions on a track. */
export function trackMenu(id: string, context: { playlist?: string | undefined; play?: (() => void) | undefined }): MenuEntry[] {
  const playlists = [...store.all("playlist").keys()].sort();
  const entries: MenuEntry[] = [];
  if (context.play) entries.push({ label: "Play", action: context.play }, "separator");
  if (context.playlist !== undefined) {
    const playlist = context.playlist;
    entries.push({ label: `Remove from ${playlist}`, action: () => actions.removeFromPlaylist(playlist, id) });
  }
  entries.push({ heading: "Add to playlist" });
  for (const name of playlists) {
    const has = store.get("playlist", name)?.tracks.includes(id);
    entries.push({ label: name, disabled: has, action: () => actions.addToPlaylist(name, id) });
  }
  entries.push({ label: "New playlist…", action: () => void newPlaylist(id) });
  return entries;
}

export async function rate(id: string): Promise<void> {
  const release = store.get("release", id);
  const answer = await ask({
    title: "Rating",
    text: "From 1 to 100. Leave it empty to clear the rating.",
    input: release?.rating == null ? "" : String(release.rating),
    number: true,
    confirm: "Rate",
  });
  if (answer === null) return;
  actions.setRating(id, answer.trim() === "" ? null : Number(answer));
}

export async function deleteRelease(id: string): Promise<void> {
  const release = store.get("release", id);
  const answer = await ask({
    title: `Move ${release?.title ?? "the release"} to the trash?`,
    text: "Its directory is moved to the trash of this computer.",
    confirm: "Move to trash",
  });
  if (answer !== null) actions.deleteRelease(id);
}

export async function newCollage(release?: string): Promise<string | null> {
  const name = (await ask({ title: "New collage", input: "", confirm: "Create" }))?.trim();
  if (!name) return null;
  actions.createCollage(name);
  if (release) actions.addToCollage(name, release);
  return name;
}

export async function newPlaylist(track?: string): Promise<string | null> {
  const name = (await ask({ title: "New playlist", input: "", confirm: "Create" }))?.trim();
  if (!name) return null;
  actions.createPlaylist(name);
  if (track) actions.addToPlaylist(name, track);
  return name;
}

/** The actions on a collage or a playlist. `renamed` is called with the new name. */
export function listMenu(kind: "collage" | "playlist", name: string, renamed: (name: string | null) => void): MenuEntry[] {
  const entries: MenuEntry[] = [
    {
      label: "Rename…",
      action: () =>
        void ask({ title: `Rename ${name}`, input: name, confirm: "Rename" }).then((answer) => {
          const newName = answer?.trim();
          if (!newName || newName === name) return;
          if (kind === "collage") actions.renameCollage(name, newName);
          else actions.renamePlaylist(name, newName);
          renamed(newName);
        }),
    },
  ];
  if (kind === "playlist") {
    const playlist = store.get("playlist", name);
    entries.push(
      { label: "Set cover…", action: () => void pickImage().then((file) => file && actions.setPlaylistCover(name, file)) },
      { label: "Delete cover", disabled: !playlist?.cover, action: () => actions.deletePlaylistCover(name) },
    );
  }
  entries.push("separator", {
    label: "Delete…",
    action: () =>
      void ask({ title: `Delete the ${kind} ${name}?`, confirm: "Delete" }).then((answer) => {
        if (answer === null) return;
        if (kind === "collage") actions.deleteCollage(name);
        else actions.deletePlaylist(name);
        renamed(null);
      }),
  });
  return entries;
}

/** Whether the window is as narrow as a phone's. */
export function useIsPhone(): boolean {
  const query = "(max-width: 760px)";
  const [phone, setPhone] = useState(() => matchMedia(query).matches);
  useEffect(() => {
    const media = matchMedia(query);
    const change = () => setPhone(media.matches);
    media.addEventListener("change", change);
    return () => media.removeEventListener("change", change);
  }, []);
  return phone;
}

export const foldQuery = (query: string): string => fold(query.trim());
