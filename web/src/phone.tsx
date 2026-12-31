// The phone layout, after Poweramp: one screen at a time, from the library down to a release, with
// the dock (the playing track and the tabs) floating over it, and the player a screen of its own.

import { type ReactNode, useMemo, useState } from "react";
import {
  Button as AriaButton,
  GridList,
  GridListItem,
  type Key,
  ListLayout,
  Modal,
  ModalOverlay,
  ToggleButton as AriaToggleButton,
  Toolbar,
  Virtualizer,
} from "react-aria-components";
import {
  actions,
  Changes,
  collageMenu,
  foldQuery,
  newCollage,
  newPlaylist,
  playlistMenu,
  rate,
  RefusedToast,
  releaseMenu,
  trackMenu,
  useUrl,
  useWriteStates,
  WRITE_MARKS,
  type WriteState,
} from "./common";
import { FACETED, filterReleases, filterTracks, sortValues, useSortedViews, useViewData, type ViewData } from "./library";
import { artistLine, formatDuration, plural, playlistCover, releaseCover, tracksOf, yearOf } from "./model";
import { player, useCurrentTrack, usePlayer } from "./player";
import { Elapsed, NowPlaying, PlayButton, Duration, SeekBar, Transport } from "./playerui";
import { useOutbox, useStatus, useUnit, useUnits } from "./store";
import type { Entity, Release, Track } from "./types";
import { Button, Cover, cx, focusRing, Icon, IconButton, type IconName, type MenuEntry, openMenu, openMenuBelow, DOCK, POPOVER, SearchInput, ToggleButton } from "./ui";

const ICONS: Record<Entity, IconName> = {
  release: "disc",
  track: "note",
  artist: "person",
  genre: "tag",
  descriptor: "tag",
  label: "tag",
  collage: "library",
  playlist: "list",
};

/** The room under a screen that scrolls, which the dock floats over. */
const UNDER_DOCK = "pb-47";

// Screens.

/** A screen: a header that stays, over what scrolls. */
function Screen({ label, header, children }: { label: string; header: ReactNode; children: ReactNode }) {
  return (
    <section aria-label={label} className="absolute inset-0 flex animate-screen flex-col">
      <header className="shrink-0 px-3 pt-3 pb-2">{header}</header>
      {children}
    </section>
  );
}

/** The button that goes up to the screen that this one was opened from. */
function Up({ label, onPress }: { label: string; onPress: () => void }) {
  return (
    <Button size="lg" icon="left" onPress={onPress} className="max-w-[70%]">
      <span className="truncate">{label}</span>
    </Button>
  );
}

const EMPTY = "px-4 py-5.5 text-dim";

const ITEM = cx(
  "flex cursor-default items-center gap-3 rounded-2xl pr-3.5 pl-3 outline-0",
  // A row lights up at once under a finger, and fades when it is let go.
  "transition-colors duration-300 ease-out data-pressed:bg-white/10 data-pressed:duration-0 data-focus-visible:inset-ring data-focus-visible:inset-ring-white",
);

/** A list of a screen, of rows of one height. Only the rows in view are rendered. */
function ItemList<T extends { id: string }>(props: {
  label: string;
  items: T[];
  rowSize: number;
  empty: string;
  onAction: (item: T, index: number) => void;
  /** What the rows show besides their items, which renders them again when it changes. */
  dependencies?: readonly unknown[];
  children: (item: T) => ReactNode;
}) {
  const { items } = props;
  const indexes = useMemo(() => new Map(items.map((item, index) => [item.id, index])), [items]);
  const act = (key: Key) => {
    const index = indexes.get(String(key));
    const item = index === undefined ? undefined : items[index];
    if (item !== undefined && index !== undefined) props.onAction(item, index);
  };
  return (
    <Virtualizer layout={ListLayout} layoutOptions={{ rowSize: props.rowSize }}>
      <GridList
        aria-label={props.label}
        items={items}
        dependencies={[...(props.dependencies ?? [])]}
        onAction={act}
        renderEmptyState={() => <p className={EMPTY}>{props.empty}</p>}
        className={cx("scrollbar-none min-h-0 flex-1 overflow-auto overscroll-contain outline-0", UNDER_DOCK)}
      >
        {props.children}
      </GridList>
    </Virtualizer>
  );
}

function ReleaseItem({ release, state, menu }: { release: Release; state: WriteState | undefined; menu: () => MenuEntry[] }) {
  return (
    <GridListItem id={release.id} textValue={release.title} onContextMenu={(event) => openMenu(event, menu())} className={cx(ITEM, "h-full", state && WRITE_MARKS[state])}>
      <Cover src={releaseCover(release, 64)} className="size-9 rounded-lg" />
      <div className="min-w-0 flex-1">
        <p className="truncate text-md/4.5 font-semibold">{release.title}</p>
        <p className="truncate text-xs text-soft">{artistLine(release.artists)}</p>
      </div>
      {release.favorite && <Icon name="heart" className="size-2.75 text-soft" />}
      <span className="shrink-0 text-xs text-dim">{yearOf(release)}</span>
    </GridListItem>
  );
}

function TrackItem({ track, number, detail, menu, className }: { track: Track; number?: string; detail?: string | undefined; menu: () => MenuEntry[]; className: string }) {
  const current = useCurrentTrack();
  return (
    <GridListItem
      id={track.id}
      textValue={track.title}
      onContextMenu={(event) => openMenu(event, menu())}
      className={cx(ITEM, className, track.id === current && "bg-raised")}
    >
      {number !== undefined && <span className="w-6.5 shrink-0 text-right text-sm text-dim">{number}</span>}
      <div className="min-w-0 flex-1">
        <p className="truncate text-md/4.5 font-semibold">{track.title}</p>
        {detail && <p className="truncate text-xs text-soft">{detail}</p>}
      </div>
      <span className="shrink-0 text-xs text-dim">{formatDuration(track.duration)}</span>
      <IconButton icon="more" size="lg" label={`Actions on ${track.title}`} onPress={(event) => openMenuBelow(event.target, menu())} className="-mr-3 text-faint" />
    </GridListItem>
  );
}

/** The library: the views. */
function LibraryScreen() {
  const views = useSortedViews();
  const [, setUrl] = useUrl();
  return (
    <Screen label="Library" header={<h1 className="pt-1.5 pl-3 text-2xl font-bold">Library</h1>}>
      <GridList
        aria-label="Views"
        onAction={(key) => setUrl({ view: String(key) })}
        className={cx("scrollbar-none min-h-0 flex-1 overflow-auto overscroll-contain outline-0", UNDER_DOCK)}
      >
        {views.map((view) => (
          <GridListItem key={view.name} id={view.name} textValue={view.name} className={cx(ITEM, "h-11.5 gap-4 pl-2")}>
            <span className="grid size-11 shrink-0 place-items-center rounded-full bg-raised text-soft">
              <Icon name={ICONS[view.entity]} className="size-6" />
            </span>
            <span className="truncate text-lg font-semibold">{view.name}</span>
          </GridListItem>
        ))}
      </GridList>
    </Screen>
  );
}

/** The screen of one release: its cover, its actions, and its tracks. */
function ReleaseScreen({ id, back, collage }: { id: string; back: string; collage: string | undefined }) {
  const release = useUnit("release", id);
  const allTracks = useUnits("track");
  const tracks = useMemo(() => tracksOf(allTracks, id), [allTracks, id]);
  const [, setUrl] = useUrl();
  const up = <Up label={back} onPress={() => setUrl({ selected: null })} />;
  if (!release) {
    return (
      <Screen label="Release" header={up}>
        <p className={EMPTY}>This release is no longer in the library.</p>
      </Screen>
    );
  }
  const ids = tracks.map((t) => t.id);
  const play = (index: number) => player.play(ids, index, release.title);
  const fields = [
    ["Genres", release.genres.join(", ")],
    ["Descriptors", release.descriptors.join(", ")],
    ["Labels", release.labels.join(", ")],
    ["Released", release.releasedate],
    ["Added", release.added_at.slice(0, 10)],
  ] as const;
  return (
    <Screen label={release.title} header={up}>
      <div className={cx("scrollbar-none min-h-0 flex-1 overflow-auto overscroll-contain", UNDER_DOCK)}>
        <div className="px-3">
          <div className="my-3 flex items-center gap-3.5">
            <Cover src={releaseCover(release, 512)} className="size-21 rounded-xl" />
            <div className="min-w-0 flex-1">
              <h1 className="line-clamp-2 text-xl/6 font-bold">{release.title}</h1>
              <p className="mt-0.5 truncate font-semibold">{artistLine(release.artists)}</p>
              <p className="mt-0.5 truncate text-xs text-dim">{[yearOf(release), release.type, plural(tracks.length, "track")].filter(Boolean).join(" · ")}</p>
            </div>
          </div>
          <Toolbar aria-label="Actions on the release" className="flex items-center gap-1 pb-2">
            <Button size="lg" tone="solid" icon="play" onPress={() => play(0)}>
              Play
            </Button>
            <Button
              size="lg"
              icon="shuffle"
              aria-label="Shuffle"
              onPress={() => {
                player.setShuffle(true);
                play(Math.floor(Math.random() * ids.length));
              }}
            />
            <ToggleButton size="lg" icon="heart" aria-label="Favorite" isSelected={release.favorite} onChange={(favorite) => actions.setFavorite(id, favorite)} className="ml-auto" />
            <ToggleButton size="lg" isSelected={release.new} onChange={(isNew) => actions.setNew(id, isNew)}>
              New
            </ToggleButton>
            <Button size="lg" aria-label={`Rating: ${release.rating ?? "none"}`} onPress={() => void rate(id)}>
              {release.rating ?? "–"}
            </Button>
            <Button size="lg" icon="more" aria-label="More actions" onPress={(event) => openMenuBelow(event.target, releaseMenu(id, { collage }))} />
          </Toolbar>
        </div>
        <GridList aria-label="Tracks" items={tracks} dependencies={[release]} onAction={(key) => play(ids.indexOf(String(key)))} className="outline-0">
          {(track) => (
            <TrackItem
              track={track}
              number={track.tracknumber}
              detail={artistLine(track.artists) === artistLine(release.artists) ? undefined : artistLine(track.artists)}
              menu={() => trackMenu(track.id, {})}
              className="h-10"
            />
          )}
        </GridList>
        <dl className="grid grid-cols-[86px_minmax(0,1fr)] gap-x-2 gap-y-1.5 px-4 pt-3.5 text-base">
          {fields
            .filter(([, value]) => value)
            .map(([key, value]) => (
              <div key={key} className="contents">
                <dt className="text-dim">{key}</dt>
                <dd className="wrap-anywhere">{value}</dd>
              </div>
            ))}
        </dl>
      </div>
    </Screen>
  );
}

/** The search: the releases and the tracks of the whole library that match. */
function SearchScreen() {
  const [url, setUrl] = useUrl();
  const releases = useUnits("release");
  const tracks = useUnits("track");
  const states = useWriteStates();
  const query = foldQuery(url.query);
  const releaseRows = useMemo(() => (query ? filterReleases([...releases.values()], query, ["title"]).slice(0, 200) : []), [releases, query]);
  const trackRows = useMemo(() => (query ? filterTracks([...tracks.values()], query, ["title"], releases).slice(0, 200) : []), [tracks, releases, query]);
  const rows = useMemo<(Release | Track)[]>(() => [...releaseRows, ...trackRows], [releaseRows, trackRows]);
  return (
    <Screen
      label="Search"
      header={
        <>
          <h1 className="mb-2.5 pt-1.5 pl-3 text-2xl font-bold">Search</h1>
          <SearchInput variant="large" label="Releases and tracks" value={url.query} onChange={(query) => setUrl({ query }, { replace: true })} />
        </>
      }
    >
      <ItemList
        label="Results"
        items={rows}
        rowSize={46}
        empty={query ? "Nothing matches." : "Type to search the library."}
        dependencies={[states, releases]}
        onAction={(row, index) => {
          if ("release" in row) player.play(trackRows.map((t) => t.id), index - releaseRows.length, "Search");
          else setUrl({ selected: row.id });
        }}
      >
        {(row) =>
          "release" in row ? (
            <TrackItem
              track={row}
              detail={`${artistLine(row.artists)} · ${releases.get(row.release)?.title ?? ""}`}
              menu={() => trackMenu(row.id, {})}
              className="h-full"
            />
          ) : (
            <ReleaseItem release={row} state={states.get(row.id)} menu={() => releaseMenu(row.id, {})} />
          )
        }
      </ItemList>
    </Screen>
  );
}

/** The values of a view: its artists, its genres, its collages. */
function ValuesScreen({ data }: { data: ViewData }) {
  const [url, setUrl] = useUrl();
  const states = useWriteStates();
  const entity = data.view?.entity;
  const rows = useMemo(() => sortValues(data.values ?? [], foldQuery(url.query)).map((row) => ({ id: row.value, ...row })), [data.values, url.query]);
  const create = entity === "collage" ? newCollage : entity === "playlist" ? newPlaylist : null;
  const menuOf = entity === "collage" ? collageMenu : entity === "playlist" ? playlistMenu : null;
  const name = data.view?.name ?? "";
  return (
    <Screen
      label={name}
      header={
        <>
          <div className="mb-2 flex items-center justify-between">
            <Up label="Library" onPress={() => setUrl({ view: null })} />
            {create && <Button size="lg" icon="plus" aria-label={`New ${entity}`} onPress={() => void create()} />}
          </div>
          <SearchInput variant="large" label={name} value={url.query} onChange={(query) => setUrl({ query }, { replace: true })} />
        </>
      }
    >
      <ItemList
        label={name}
        items={rows}
        rowSize={42}
        empty="There is nothing here."
        dependencies={[states]}
        onAction={(row) => setUrl({ facet: row.value, query: "" })}
      >
        {({ value, count }) => {
          const state = states.get(value);
          return (
            <GridListItem
              id={value}
              textValue={value}
              onContextMenu={(event) => menuOf && openMenu(event, menuOf(value, () => {}))}
              className={cx(ITEM, "h-full pl-5", state && WRITE_MARKS[state])}
            >
              <span className="min-w-0 flex-1 truncate text-md font-semibold">{value}</span>
              <span className="shrink-0 text-xs text-dim">{count}</span>
            </GridListItem>
          );
        }}
      </ItemList>
    </Screen>
  );
}

/** The releases or the tracks of a view, or of one of its values. */
function RowsScreen({ data }: { data: ViewData }) {
  const [url, setUrl] = useUrl();
  const releases = useUnits("release");
  const states = useWriteStates();
  const query = foldQuery(url.query);
  const entity = data.view?.entity;
  const faceted = entity !== undefined && FACETED.includes(entity);
  const collage = entity === "collage" ? (url.facet ?? undefined) : undefined;
  const playlist = entity === "playlist" ? (url.facet ?? undefined) : undefined;
  const releaseRows = useMemo(
    () => (data.releases ? filterReleases(data.releases, query, data.ordered ? [] : ["-added_at"]) : null),
    [data.releases, data.ordered, query],
  );
  const trackRows = useMemo(
    () => (data.tracks ? filterTracks(data.tracks, query, data.ordered ? [] : ["title"], releases) : null),
    [data.tracks, data.ordered, query, releases],
  );
  const title = url.facet ?? data.view?.name ?? "";
  const renamed = (name: string | null) => setUrl({ facet: name });
  const menu = collage !== undefined ? collageMenu(collage, renamed) : playlist !== undefined ? playlistMenu(playlist, renamed) : null;
  const header = (
    <>
      <div className="mb-2 flex items-center justify-between">
        <Up
          label={faceted ? (data.view?.name ?? "") : "Library"}
          onPress={() => (faceted ? setUrl({ facet: null, query: "" }) : setUrl({ view: null }))}
        />
        {menu && <Button size="lg" icon="more" aria-label={`Actions on ${title}`} onPress={(event) => openMenuBelow(event.target, menu)} />}
      </div>
      <SearchInput variant="large" label={title} value={url.query} onChange={(query) => setUrl({ query }, { replace: true })} />
    </>
  );
  return (
    <Screen label={title} header={header}>
      {trackRows ? (
        <ItemList
          label="Tracks"
          items={trackRows}
          rowSize={46}
          empty={query ? "Nothing matches." : "There are no tracks here."}
          dependencies={[releases, playlist]}
          onAction={(_, index) => player.play(trackRows.map((t) => t.id), index, title)}
        >
          {(track) => (
            <TrackItem
              track={track}
              detail={`${artistLine(track.artists)} · ${releases.get(track.release)?.title ?? ""}`}
              menu={() => trackMenu(track.id, { playlist })}
              className="h-full"
            />
          )}
        </ItemList>
      ) : (
        <ItemList
          label="Releases"
          items={releaseRows ?? []}
          rowSize={46}
          empty={query ? "Nothing matches." : "There are no releases here."}
          dependencies={[states, collage]}
          onAction={(release) => setUrl({ selected: release.id })}
        >
          {(release) => <ReleaseItem release={release} state={states.get(release.id)} menu={() => releaseMenu(release.id, { collage })} />}
        </ItemList>
      )}
    </Screen>
  );
}

/** The screen that the URL is at. */
function Screens() {
  const [url] = useUrl();
  const data = useViewData(url.view, url.facet);
  const releases = useUnits("release");
  const entity = data.view?.entity;
  const collage = entity === "collage" ? (url.facet ?? undefined) : undefined;
  // A release, from a list or from the search.
  if (url.selected !== null && releases.has(url.selected)) {
    const back = url.search ? "Search" : (url.facet ?? data.view?.name ?? "Library");
    return <ReleaseScreen key={url.selected} id={url.selected} back={back} collage={collage} />;
  }
  if (url.search) return <SearchScreen />;
  if (url.view === null) return <LibraryScreen />;
  if (entity !== undefined && FACETED.includes(entity) && url.facet === null) return <ValuesScreen key={url.view} data={data} />;
  return <RowsScreen key={`${url.view} ${url.facet}`} data={data} />;
}

// The player.

/** The player, as a screen. */
function PlayerScreen({ leaving, close, onLeft }: { leaving: boolean; close: () => void; onLeft: () => void }) {
  const id = useCurrentTrack();
  const track = useUnit("track", id);
  const release = useUnit("release", track?.release);
  const repeat = usePlayer((state) => state.repeat);
  const shuffle = usePlayer((state) => state.shuffle);
  const source = usePlayer((state) => state.source);
  const [, setUrl] = useUrl();
  const playlists = useUnits("playlist");
  const cover = releaseCover(release, 512) ?? playlistCover(playlists.get(source), 512);
  return (
    <section
      aria-label="Player"
      // The player rises from the dock, and goes back down into it.
      onAnimationEnd={(event) => leaving && event.target === event.currentTarget && onLeft()}
      className={cx(
        "absolute inset-0 z-5 flex touch-none flex-col bg-black bg-page px-2 pt-2 pb-[calc(74px+env(safe-area-inset-bottom))]",
        leaving ? "animate-sheet-out" : "animate-sheet",
      )}
    >
      {/* The cover is the largest square that fits what the controls leave. */}
      <div className="grid min-h-30 flex-1 place-items-center [container-type:size]">
        <div className="relative size-[min(100cqw,100cqh)]">
          <Cover src={cover} className="absolute inset-0 size-full rounded-2xl" />
          <div className="absolute inset-x-2 bottom-2 flex gap-1.5">
            {release && (
              <>
                <ToggleButton size="lg" tone="overlay" icon="heart" aria-label="Favorite" isSelected={release.favorite} onChange={(favorite) => actions.setFavorite(release.id, favorite)} />
                <Button size="lg" tone="overlay" aria-label={`Rating: ${release.rating ?? "none"}`} onPress={() => void rate(release.id)}>
                  {release.rating ?? "–"}
                </Button>
              </>
            )}
            <Button size="lg" tone="overlay" icon="down" aria-label="Close the player" onPress={close} className="ml-auto" />
          </div>
        </div>
      </div>
      <div className="flex flex-col items-start gap-0.75 px-1.5 pt-3.5 pb-2.5">
        <AriaButton
          isDisabled={!release}
          onPress={() => {
            if (!release) return;
            close();
            setUrl({ selected: release.id });
          }}
          className={cx("max-w-full truncate rounded-md px-2 text-xl/7 font-bold", focusRing)}
        >
          {track?.title ?? "Nothing is playing"}
        </AriaButton>
        <p className="max-w-full truncate px-2 text-base/5.5 font-semibold text-soft">{track ? `${artistLine(track.artists)} · ${release?.title ?? ""}` : ""}</p>
      </div>
      <Toolbar aria-label="Actions on the track" className="flex gap-1.5 px-1.5">
        {release && (
          <ToggleButton size="lg" tone="quiet" isSelected={release.new} onChange={(isNew) => actions.setNew(release.id, isNew)}>
            New
          </ToggleButton>
        )}
        {track && <Button size="lg" tone="quiet" icon="plus" aria-label="Add to playlist" onPress={(event) => openMenuBelow(event.target, trackMenu(track.id, {}))} />}
        <ToggleButton size="lg" tone="quiet" icon="repeat" aria-label="Repeat" isSelected={repeat} onChange={player.setRepeat} className="ml-auto" />
        <ToggleButton size="lg" tone="quiet" icon="shuffle" aria-label="Shuffle" isSelected={shuffle} onChange={player.setShuffle} />
      </Toolbar>
      <Transport size="big" className="justify-center pt-3.5 pb-2.5" />
      <SeekBar variant="big" className="mx-3.5 shrink-0" />
      <div className="flex justify-between px-3.5 pb-3 text-sm font-semibold">
        <span>
          <Elapsed />
        </span>
        <span className="truncate px-2.5 text-xs font-medium text-dim">{source}</span>
        <span>
          <Duration />
        </span>
      </div>
    </section>
  );
}

/** A tab of the dock. */
function Tab({ label, icon, selected, onPress, badge }: { label: string; icon: IconName; selected: boolean; onPress: () => void; badge?: ReactNode }) {
  return (
    <AriaToggleButton
      aria-label={label}
      isSelected={selected}
      onChange={onPress}
      className={cx(
        "relative grid h-10.5 flex-1 cursor-default place-items-center rounded-full text-faint data-selected:text-white",
        "transition-[background-color,color,scale] duration-200 ease-out data-pressed:scale-[0.94] data-pressed:bg-white/15 data-pressed:duration-75",
        focusRing,
      )}
    >
      <Icon name={icon} className="size-6.25" />
      {badge}
    </AriaToggleButton>
  );
}

/** How many writes are not confirmed, on the tab of the changes. */
function ChangesBadge() {
  const outbox = useOutbox();
  const status = useStatus();
  const failed = outbox.some((entry) => entry.error !== null);
  const text = outbox.length > 0 ? String(outbox.length) : status.connection === "offline" ? "!" : null;
  if (text === null) return null;
  return (
    <span className={cx("absolute top-0.75 left-1/2 ml-1.75 h-4.25 min-w-4.25 rounded-full px-1 text-center text-2xs/4.25 font-semibold text-black", failed ? "bg-failed" : "bg-pending")}>
      {text}
    </span>
  );
}

export function Phone() {
  const [url, setUrl] = useUrl();
  const [open, setOpen] = useState<"player" | "changes" | null>(null);
  // The player stays for as long as it takes to leave.
  const [leaving, setLeaving] = useState(false);
  const closePlayer = () => setLeaving(true);
  const playerShown = open === "player" && !leaving;
  const current = useCurrentTrack();
  const go = (search: boolean) => {
    if (open === "player") closePlayer();
    else setOpen(null);
    setUrl({ view: null, search, selected: null, facet: null, query: "" });
  };
  return (
    <div className="relative isolate h-full touch-pan-y overflow-hidden bg-page text-base select-none">
      <Screens />
      {open === "player" && (
        <PlayerScreen
          leaving={leaving}
          close={closePlayer}
          onLeft={() => {
            setLeaving(false);
            setOpen(null);
          }}
        />
      )}
      <div className="pointer-events-none absolute inset-x-0 bottom-0 z-2 h-37.5 bg-fade" />
      <ModalOverlay isOpen={open === "changes"} onOpenChange={(isOpen) => !isOpen && setOpen(null)} isDismissable className="fixed inset-0 z-8 bg-black/60 data-entering:animate-fade data-exiting:animate-fade-out">
        <Modal className={cx("absolute inset-x-2 bottom-35 max-h-[calc(100%-240px)] overflow-hidden rounded-3xl data-entering:animate-rise", POPOVER)}>
          <Changes />
        </Modal>
      </ModalOverlay>
      <RefusedToast />
      {/* The dock: the only part of the layout that floats. */}
      <div className={`absolute inset-x-2 bottom-[calc(8px+env(safe-area-inset-bottom))] z-7 touch-none overflow-hidden rounded-[27px] ${DOCK}`}>
        {current && !playerShown && (
          <section aria-label="Player">
            <div className="flex h-12 items-center pt-1.5 pr-2 pl-3.5">
              <AriaButton aria-label="Open the player" onPress={() => setOpen("player")} className={cx("flex min-w-0 flex-1 rounded-lg", focusRing)}>
                <NowPlaying />
              </AriaButton>
              <PlayButton size="mini" />
            </div>
            <SeekBar variant="mini" className="mx-3.5" />
          </section>
        )}
        <Toolbar aria-label="Screens" className="flex h-13 items-center px-1.5">
          <Tab label="Library" icon="library" selected={!playerShown && open !== "changes" && !url.search} onPress={() => go(false)} />
          <Tab label="Changes" icon="sync" selected={open === "changes"} onPress={() => {
              if (open === "player") setLeaving(false);
              setOpen(open === "changes" ? null : "changes");
            }} badge={<ChangesBadge />} />
          <Tab label="Search" icon="search" selected={!playerShown && open !== "changes" && url.search} onPress={() => go(true)} />
        </Toolbar>
      </div>
    </div>
  );
}
