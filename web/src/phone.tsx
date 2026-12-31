// The phone layout, after Poweramp: one screen at a time, from the library down to a release, with
// the dock (the playing track and the tabs) floating over it, and the player a screen of its own.

import { type CSSProperties, type ReactNode, useEffect, useMemo, useRef, useState } from "react";
import {
  Button as AriaButton,
  GridList,
  GridListItem,
  type Key,
  ListLayout,
  Slider,
  SliderThumb,
  SliderTrack,
  ToggleButton as AriaToggleButton,
  Toolbar,
  Virtualizer,
} from "react-aria-components";
import {
  actions,
  ChangeList,
  collageMenu,
  ENTITY_ICONS,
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
import { artistLine, fold, formatDuration, playlistCover, releaseCover, trackOrder, tracksOf, typeOf, yearOf } from "./model";
import { player, useCurrentTrack, usePlayer } from "./player";
import { Elapsed, NowPlaying, PlayButton, Duration, SeekBar, Transport } from "./playerui";
import { useOutbox, useStatus, useUnit, useUnits } from "./store";
import type { Release, Track } from "./types";
import { Button, Cover, cx, DOCK, focusRing, Icon, IconButton, type IconName, type MenuEntry, openMenu, openMenuBelow, SearchInput, ToggleButton } from "./ui";

/** The room under a screen that scrolls, which the dock floats over. The layout sets how high the dock reaches. */
const UNDER_DOCK = "pb-[calc(var(--dock)+12px)]";

/** The height of a row of a list: one line, as in the compact lists of Poweramp. */
const ROW = 24;

// Screens.

/** A screen: a header that stays, over what scrolls. */
function Screen({ label, header, children }: { label: string; header: ReactNode; children: ReactNode }) {
  return (
    <section aria-label={label} className="absolute inset-0 flex animate-screen flex-col">
      <header className="shrink-0">{header}</header>
      {children}
    </section>
  );
}

/** The button that goes up to the screen that this one was opened from. Over a cover art, it has a ground of its own. */
function Up({ label, onPress, over }: { label: string; onPress: () => void; over?: boolean }) {
  return (
    <AriaButton
      onPress={onPress}
      className={cx(
        "flex h-[31px] max-w-[250px] cursor-default items-center gap-1.25 rounded-full border pr-3 pl-1.75 text-3xs",
        "transition-[background-color,scale] duration-150 ease-out data-pressed:scale-[0.96] data-pressed:bg-pressed data-pressed:duration-75",
        over ? "border-transparent bg-black/60" : "border-outline",
        focusRing,
      )}
    >
      <Icon name="upward" className="size-4" />
      <span className="truncate">{label}</span>
    </AriaButton>
  );
}

/** The row of the buttons of a screen. It is as high with the menu, whose button is the highest, as without it. */
const ACTIONS = "flex h-[35px] items-center gap-1 pr-3.5 pl-[11px]";

/** The top of a screen of a list: the way up, what the list is, and the actions on it. */
function ListHeader({ up, onUp, icon, title, children }: { up: string; onUp: () => void; icon: IconName; title: string; children: ReactNode }) {
  return (
    <>
      <div className="pt-[7px] pl-[11px]">
        <Up label={up} onPress={onUp} />
      </div>
      <div className="mt-[22px] flex items-center gap-[18px] pr-6 pl-[11px]">
        <span className="grid size-[42px] shrink-0 place-items-center rounded-full bg-raised text-soft">
          <Icon name={icon} className="size-5.5" />
        </span>
        <h1 className="truncate text-xl font-light">{title}</h1>
      </div>
      <Toolbar aria-label={`Actions on ${title}`} className={cx(ACTIONS, "mt-4 mb-2")}>
        {children}
      </Toolbar>
    </>
  );
}

/** The field that filters a list, which the search button of the list shows. */
function Filter({ label, shown }: { label: string; shown: boolean }) {
  const [url, setUrl] = useUrl();
  const input = useRef<HTMLInputElement>(null);
  useEffect(() => {
    if (shown) input.current?.focus();
  }, [shown]);
  if (!shown) return null;
  return <SearchInput inputRef={input} variant="large" label={label} value={url.query} onChange={(query) => setUrl({ query }, { replace: true })} className="mr-5 mb-2 ml-[11px]" />;
}

const EMPTY = "px-4 py-1.5 text-3xs text-faint";

/** A row of a list: one line in a pill, which lights up under a finger, and stays lit on what plays. */
const ITEM = cx(
  "mt-px mr-3 ml-1 flex h-5.5 cursor-default items-center gap-2 rounded-full pr-2 pl-3 outline-0",
  "transition-colors duration-300 ease-out data-pressed:bg-white/10 data-pressed:duration-0 data-focus-visible:inset-ring data-focus-visible:inset-ring-white",
);
const ITEM_TITLE = "min-w-0 flex-1 truncate text-2xs font-medium";

/** What is at the end of a row or under the title of a release: an icon, and short facts with a line between them. */
function Meta({ icon, facts, favorite, className }: { icon: IconName; facts: (string | number)[]; favorite?: boolean; className?: string }) {
  return (
    <span className={cx("flex shrink-0 items-center text-4xs font-medium tabular-nums", className)}>
      {favorite && <Icon name="heart" className="mr-1 size-2" />}
      <Icon name={icon} className="mr-1 size-2.25" />
      {facts.map((fact, index) => (
        <span key={index} className={cx(index > 0 && "ml-1 flex items-center gap-1 before:h-1.75 before:w-px before:bg-current before:opacity-50")}>
          {fact}
        </span>
      ))}
    </span>
  );
}

/** What the letters of a list jump to: the top of the list, the digits, the letters, and the rest. */
const LETTERS = ["top", "0", ..."ABCDEFGHIJKLMNOPQRSTUVWXYZ", "#"];

/** The letter that a row is under. */
function letterOf(text: string): string {
  const first = fold(text).charAt(0).toUpperCase();
  return first >= "0" && first <= "9" ? "0" : first >= "A" && first <= "Z" ? first : "#";
}

/** The letters down the side of a sorted list. A finger slides down them, and the list follows it. */
function Letters({ label, onJump }: { label: string; onJump: (letter: string) => void }) {
  const last = LETTERS.length - 1;
  return (
    <Slider
      aria-label={`Jump in ${label}`}
      orientation="vertical"
      minValue={0}
      maxValue={last}
      defaultValue={last}
      // The slider counts up from its bottom, and the letters go down from its top. A tap on the
      // letter that the slider is at changes nothing, and jumps to it all the same.
      onChange={(value) => onJump(LETTERS[last - value] ?? "top")}
      onChangeEnd={(value) => onJump(LETTERS[last - value] ?? "top")}
      className="absolute top-[65px] right-0 bottom-[calc(var(--dock)+8px)] z-1 w-3.5 touch-none"
    >
      {/* The track runs from the middle of the first letter to the middle of the last one, and the letters, which overhang it by half of one, are what a finger lands on. */}
      <SliderTrack className="top-[1.724%] h-[96.552%]">
        <SliderThumb className="left-1/2 h-5 w-full rounded-sm outline-0 outline-white data-focus-visible:outline-1" />
        <div aria-hidden="true" className="absolute inset-x-0 -inset-y-[1.786%] flex flex-col text-center text-4xs/none font-medium text-dim">
          {LETTERS.map((letter) => (
            <span key={letter} className="grid min-h-0 flex-1 place-items-center">
              {letter === "top" ? <Icon name="top" className="size-2.5" /> : letter}
            </span>
          ))}
        </div>
      </SliderTrack>
    </Slider>
  );
}

/** A list of a screen, of rows of one height. Only the rows in view are rendered. */
function ItemList<T extends { id: string }>(props: {
  label: string;
  items: T[];
  empty: string;
  onAction: (item: T, index: number) => void;
  /** What the rows show besides their items, which renders them again when it changes. */
  dependencies?: readonly unknown[];
  /** The text that the list is sorted by, which gives it the letters to jump to. */
  sortedBy?: ((item: T) => string) | undefined;
  children: (item: T) => ReactNode;
}) {
  const { items, sortedBy } = props;
  const list = useRef<HTMLDivElement>(null);
  const indexes = useMemo(() => new Map(items.map((item, index) => [item.id, index])), [items]);
  const act = (key: Key) => {
    const index = indexes.get(String(key));
    const item = index === undefined ? undefined : items[index];
    if (item !== undefined && index !== undefined) props.onAction(item, index);
  };
  const jump = (letter: string) => {
    if (!sortedBy) return;
    // A letter that no row is under goes to the rows of the next one that has some. The rows are
    // looked up by their letter, not by their place: a name that starts with punctuation is
    // sorted before the letters.
    const letters = items.map((item) => letterOf(sortedBy(item)));
    let index = letter === "top" ? 0 : -1;
    for (let at = LETTERS.indexOf(letter); index < 0 && at < LETTERS.length; at++) index = letters.indexOf(LETTERS[at] ?? "");
    list.current?.scrollTo({ top: (index < 0 ? items.length - 1 : index) * ROW });
  };
  return (
    <>
      <Virtualizer layout={ListLayout} layoutOptions={{ rowSize: ROW }}>
        <GridList
          ref={list}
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
      {sortedBy && items.length > 0 && <Letters label={props.label} onJump={jump} />}
    </>
  );
}

/** A release on one line, as its directory is named: its artists, its year, and its title. */
const releaseLine = (r: Release): string => [artistLine(r.artists), [yearOf(r), r.title].filter(Boolean).join(". ")].filter(Boolean).join(" - ");

/** How many tracks each release has, and how long they play. */
function useReleaseLengths(): Map<string, { count: number; duration: number }> {
  const tracks = useUnits("track");
  return useMemo(() => {
    const lengths = new Map<string, { count: number; duration: number }>();
    for (const track of tracks.values()) {
      const length = lengths.get(track.release) ?? { count: 0, duration: 0 };
      lengths.set(track.release, { count: length.count + 1, duration: length.duration + track.duration });
    }
    return lengths;
  }, [tracks]);
}

function ReleaseItem({ release, length, state, menu }: { release: Release; length: { count: number; duration: number } | undefined; state: WriteState | undefined; menu: () => MenuEntry[] }) {
  return (
    <GridListItem id={release.id} textValue={release.title} onContextMenu={(event) => openMenu(event, menu())} className={cx(ITEM, state && WRITE_MARKS[state])}>
      <span className={ITEM_TITLE}>{releaseLine(release)}</span>
      <Meta icon="note" facts={[length?.count ?? 0, formatDuration(length?.duration ?? 0)]} favorite={release.favorite} className="text-dim" />
    </GridListItem>
  );
}

function TrackItem({ track, detail, facts, menu }: { track: Track; detail?: string | undefined; facts: string[]; menu: () => MenuEntry[] }) {
  const current = useCurrentTrack();
  return (
    <GridListItem
      id={track.id}
      textValue={track.title}
      onContextMenu={(event) => openMenu(event, menu())}
      className={cx(ITEM, track.id === current && "bg-raised")}
    >
      {/* The ellipsis has the color of the line, which is that of the detail that it cuts. */}
      <span className={cx(ITEM_TITLE, detail && "text-dim")}>
        <span className="text-white">{track.title}</span>
        {detail && <span className="font-normal"> - {detail}</span>}
      </span>
      <Meta icon="note" facts={facts} className="text-dim" />
    </GridListItem>
  );
}

/** The name of a screen that a tab of the dock opens. */
function RootTitle({ children }: { children: string }) {
  return (
    <div className="flex h-[66px] items-center pl-[26px]">
      <h1 className="text-xl font-light">{children}</h1>
    </div>
  );
}

/** The library: the views. */
function LibraryScreen() {
  const views = useSortedViews();
  const [, setUrl] = useUrl();
  return (
    <Screen
      label="Library"
      header={
        <RootTitle>Library</RootTitle>
      }
    >
      <GridList
        aria-label="Views"
        onAction={(key) => setUrl({ view: String(key) })}
        className={cx("scrollbar-none min-h-0 flex-1 overflow-auto overscroll-contain outline-0", UNDER_DOCK)}
      >
        {views.map((view) => (
          <GridListItem
            key={view.name}
            id={view.name}
            textValue={view.name}
            className={cx(
              "mx-[7px] flex h-11.5 cursor-default items-center gap-[18px] rounded-full pl-3.5 outline-0",
              "transition-colors duration-300 ease-out data-pressed:bg-white/10 data-pressed:duration-0 data-focus-visible:inset-ring data-focus-visible:inset-ring-white",
            )}
          >
            <span className="grid size-8 shrink-0 place-items-center rounded-full bg-raised text-soft">
              <Icon name={ENTITY_ICONS[view.entity]} className="size-4.5" />
            </span>
            <span className="truncate text-xs">{view.name}</span>
          </GridListItem>
        ))}
      </GridList>
    </Screen>
  );
}

/** The screen of one release: its cover, which fades into the page, its actions, and its tracks. */
function ReleaseScreen({ id, back, collage }: { id: string; back: string; collage: string | undefined }) {
  const release = useUnit("release", id);
  const allTracks = useUnits("track");
  const tracks = useMemo(() => tracksOf(allTracks, id), [allTracks, id]);
  const [, setUrl] = useUrl();
  const up = (over: boolean) => (
    <div className="absolute top-[7px] left-[11px] z-1">
      <Up over={over} label={back} onPress={() => setUrl({ selected: null })} />
    </div>
  );
  if (!release) {
    return (
      <Screen label="Release" header={up(false)}>
        <p className={cx(EMPTY, "mt-12")}>This release is no longer in the library.</p>
      </Screen>
    );
  }
  const ids = tracks.map((t) => t.id);
  const play = (index: number) => player.play(ids, index, release.title);
  const duration = tracks.reduce((sum, t) => sum + t.duration, 0);
  const cover = releaseCover(release, 512);
  const fields = [
    ["Genres", release.genres.join(", ")],
    ["Descriptors", release.descriptors.join(", ")],
    ["Labels", release.labels.join(", ")],
    ["Released", release.releasedate],
    ["Added", release.added_at.slice(0, 10)],
  ] as const;
  return (
    <Screen label={release.title} header={up(true)}>
      <div className={cx("scrollbar-none relative min-h-0 flex-1 overflow-auto overscroll-contain", UNDER_DOCK)}>
        {cover && <img src={cover} alt="" className="absolute inset-x-0 top-0 h-55 w-full object-cover object-[50%_32%] opacity-50 [mask-image:linear-gradient(#000_30%,#0000)]" />}
        <div className={cx("relative px-4", cover ? "pt-[180px]" : "pt-14")}>
          <h1 className="truncate text-xs font-semibold">{release.title}</h1>
          <p className="mt-1 truncate text-3xs">{artistLine(release.artists)}</p>
          <Meta icon="note" facts={[tracks.length, formatDuration(duration), yearOf(release), typeOf(release)].filter(Boolean)} className="mt-1.75 text-soft" />
        </div>
        <Toolbar aria-label="Actions on the release" className={cx(ACTIONS, "relative mt-2 mb-2")}>
          <Button
            size="lg"
            icon="shuffle"
            aria-label="Shuffle"
            onPress={() => {
              player.setShuffle(true);
              play(Math.floor(Math.random() * ids.length));
            }}
          />
          <Button size="lg" icon="play" aria-label="Play" onPress={() => play(0)} />
          <ToggleButton size="lg" icon="heart" aria-label="Favorite" isSelected={release.favorite} onChange={(favorite) => actions.setFavorite(id, favorite)} />
          <ToggleButton size="lg" isSelected={release.new} onChange={(isNew) => actions.setNew(id, isNew)}>
            New
          </ToggleButton>
          <Button size="lg" aria-label={`Rating: ${release.rating ?? "none"}`} onPress={() => void rate(id)}>
            {release.rating ?? "–"}
          </Button>
          <IconButton size="lg" outlined icon="moreVertical" label="More actions" onPress={(event) => openMenuBelow(event.target, releaseMenu(id, { collage }))} className="ml-auto" />
        </Toolbar>
        <GridList aria-label="Tracks" items={tracks} dependencies={[release]} onAction={(key) => play(ids.indexOf(String(key)))} className="relative outline-0">
          {(track) => (
            <TrackItem
              track={track}
              detail={artistLine(track.artists) === artistLine(release.artists) ? undefined : artistLine(track.artists)}
              facts={[`${track.tracknumber} / ${track.discnumber}`, formatDuration(track.duration)]}
              menu={() => trackMenu(track.id, {})}
            />
          )}
        </GridList>
        <dl className="relative grid grid-cols-[64px_minmax(0,1fr)] gap-x-2 gap-y-1.25 px-4 pt-3.5 text-3xs">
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
  const lengths = useReleaseLengths();
  const query = foldQuery(url.query);
  const releaseRows = useMemo(() => (query ? filterReleases([...releases.values()], query, NAME_SORT).slice(0, 200) : []), [releases, query]);
  const trackRows = useMemo(() => (query ? filterTracks([...tracks.values()], query, ["title"], releases).slice(0, 200) : []), [tracks, releases, query]);
  const rows = useMemo<(Release | Track)[]>(() => [...releaseRows, ...trackRows], [releaseRows, trackRows]);
  return (
    <Screen
      label="Search"
      header={
        <>
          <RootTitle>Search</RootTitle>
          <SearchInput variant="large" label="Releases and tracks" value={url.query} onChange={(query) => setUrl({ query }, { replace: true })} className="mx-[11px] mb-2" />
        </>
      }
    >
      <ItemList
        label="Results"
        items={rows}
        empty={query ? "Nothing matches." : "Type to search the library."}
        dependencies={[states, releases, lengths]}
        onAction={(row, index) => {
          if ("release" in row) player.play(trackRows.map((t) => t.id), index - releaseRows.length, "Search");
          else setUrl({ selected: row.id });
        }}
      >
        {(row) =>
          "release" in row ? (
            <TrackItem track={row} detail={trackDetail(row, releases)} facts={[formatDuration(row.duration)]} menu={() => trackMenu(row.id, {})} />
          ) : (
            <ReleaseItem release={row} length={lengths.get(row.id)} state={states.get(row.id)} menu={() => releaseMenu(row.id, {})} />
          )
        }
      </ItemList>
    </Screen>
  );
}

/** The artists and the release of a track, after its title in a list of tracks of many releases. */
const trackDetail = (track: Track, releases: ReadonlyMap<string, Release>): string =>
  [artistLine(track.artists), releases.get(track.release)?.title].filter(Boolean).join(" - ");

/** The values of a view: its artists, its genres, its collages. */
function ValuesScreen({ data }: { data: ViewData }) {
  const [url, setUrl] = useUrl();
  const states = useWriteStates();
  const [searching, setSearching] = useState(url.query !== "");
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
          <ListHeader up="Library" onUp={() => setUrl({ view: null })} icon={entity ? ENTITY_ICONS[entity] : "library"} title={name}>
            <Button size="lg" icon="search" aria-label="Search" aria-expanded={searching} onPress={() => setSearching(!searching)} />
            {create && <Button size="lg" icon="plus" aria-label={`New ${entity}`} onPress={() => void create()} />}
          </ListHeader>
          <Filter label={name} shown={searching} />
        </>
      }
    >
      <ItemList
        label={name}
        items={rows}
        empty="There is nothing here."
        dependencies={[states]}
        sortedBy={(row) => row.value}
        onAction={(row) => setUrl({ facet: row.value, query: "" })}
      >
        {({ value, count }) => {
          const state = states.get(value);
          return (
            <GridListItem
              id={value}
              textValue={value}
              onContextMenu={(event) => menuOf && openMenu(event, menuOf(value, () => {}))}
              className={cx(ITEM, state && WRITE_MARKS[state])}
            >
              <span className={ITEM_TITLE}>{value}</span>
              <Meta icon={entity === "playlist" ? "note" : "disc"} facts={[count]} className="text-dim" />
            </GridListItem>
          );
        }}
      </ItemList>
    </Screen>
  );
}

/** A release is listed as its directory is named, so its list is in the order of the directories. */
const NAME_SORT = ["artists", "year", "title"];

/** The orders of a list of the phone, by the name that its button shows. The first is the one that a list starts in. */
const RELEASE_ORDERS: [name: string, sort: string[]][] = [
  ["Name", NAME_SORT],
  ["Year", ["-year", "artists", "title"]],
  ["Added", ["-added_at"]],
  ["Rating", ["-rating", ...NAME_SORT]],
];
const TRACK_ORDERS: [name: string, sort: string[]][] = [
  ["Title", ["title"]],
  ["Artist", ["artists", "title"]],
  ["Album", ["album", "position"]],
];

/** The releases or the tracks of a view, or of one of its values. */
function RowsScreen({ data }: { data: ViewData }) {
  const [url, setUrl] = useUrl();
  const releases = useUnits("release");
  const allTracks = useUnits("track");
  const states = useWriteStates();
  const lengths = useReleaseLengths();
  const [searching, setSearching] = useState(url.query !== "");
  const query = foldQuery(url.query);
  const entity = data.view?.entity;
  const faceted = entity !== undefined && FACETED.includes(entity);
  const collage = entity === "collage" ? (url.facet ?? undefined) : undefined;
  const playlist = entity === "playlist" ? (url.facet ?? undefined) : undefined;
  // A collage and a playlist are in an order of their own.
  const orders = data.ordered ? [] : data.tracks ? TRACK_ORDERS : RELEASE_ORDERS;
  const [order, sort] = orders.find(([, sort]) => sort.join(",") === url.sort) ?? orders[0] ?? [null, []];
  const releaseRows = useMemo(() => (data.releases ? filterReleases(data.releases, query, sort) : null), [data.releases, query, sort]);
  const trackRows = useMemo(() => (data.tracks ? filterTracks(data.tracks, query, sort, releases) : null), [data.tracks, query, sort, releases]);
  const title = url.facet ?? data.view?.name ?? "";
  const renamed = (name: string | null) => setUrl({ facet: name });
  const menu = collage !== undefined ? collageMenu(collage, renamed) : playlist !== undefined ? playlistMenu(playlist, renamed) : null;
  // The whole list plays: the tracks of a list of tracks, and those of every release of a list of releases.
  const queue = () => {
    if (trackRows) return trackRows.map((t) => t.id);
    // The tracks are grouped in one pass over the library, rather than in one per release.
    const byRelease = new Map<string, Track[]>();
    for (const track of allTracks.values()) {
      const tracks = byRelease.get(track.release);
      if (tracks) tracks.push(track);
      else byRelease.set(track.release, [track]);
    }
    return (releaseRows ?? []).flatMap((r) => (byRelease.get(r.id) ?? []).sort(trackOrder).map((t) => t.id));
  };
  const play = (shuffle: boolean) => {
    const ids = queue();
    if (!ids.length) return;
    if (shuffle) player.setShuffle(true);
    player.play(ids, shuffle ? Math.floor(Math.random() * ids.length) : 0, title);
  };
  const header = (
    <>
      <ListHeader
        up={faceted ? (data.view?.name ?? "") : "Library"}
        onUp={() => (faceted ? setUrl({ facet: null, query: "" }) : setUrl({ view: null }))}
        icon={entity ? ENTITY_ICONS[entity] : "library"}
        title={title}
      >
        <Button size="lg" icon="shuffle" aria-label="Shuffle" onPress={() => play(true)} />
        <Button size="lg" icon="play" aria-label="Play" onPress={() => play(false)} />
        <Button size="lg" icon="search" aria-label="Search" aria-expanded={searching} onPress={() => setSearching(!searching)} />
        {order !== null && (
          <Button
            size="lg"
            aria-label={`Order: ${order}`}
            onPress={(event) =>
              openMenuBelow(
                event.target,
                orders.map(([name, sort]) => ({ label: name, checked: name === order, action: () => setUrl({ sort: sort.join(",") }, { replace: true }) })),
              )
            }
          >
            {order}
          </Button>
        )}
        {menu && <IconButton size="lg" outlined icon="moreVertical" label={`Actions on ${title}`} onPress={(event) => openMenuBelow(event.target, menu)} className="ml-auto" />}
      </ListHeader>
      <Filter label={title} shown={searching} />
    </>
  );
  // The letters jump in a list that is in the order of its first letters.
  const byLetter = orders[0]?.[0] === order;
  return (
    <Screen label={title} header={header}>
      {trackRows ? (
        <ItemList
          label="Tracks"
          items={trackRows}
          empty={query ? "Nothing matches." : "There are no tracks here."}
          dependencies={[releases, playlist]}
          sortedBy={byLetter ? (track) => track.title : undefined}
          onAction={(_, index) => player.play(trackRows.map((t) => t.id), index, title)}
        >
          {(track) => <TrackItem track={track} detail={trackDetail(track, releases)} facts={[formatDuration(track.duration)]} menu={() => trackMenu(track.id, { playlist })} />}
        </ItemList>
      ) : (
        <ItemList
          label="Releases"
          items={releaseRows ?? []}
          empty={query ? "Nothing matches." : "There are no releases here."}
          dependencies={[states, collage, lengths]}
          sortedBy={byLetter ? releaseLine : undefined}
          onAction={(release) => setUrl({ selected: release.id })}
        >
          {(release) => <ReleaseItem release={release} length={lengths.get(release.id)} state={states.get(release.id)} menu={() => releaseMenu(release.id, { collage })} />}
        </ItemList>
      )}
    </Screen>
  );
}

/** The writes that the server has not confirmed. */
function ChangesScreen() {
  return (
    <Screen label="Changes" header={<RootTitle>Changes</RootTitle>}>
      <div className={cx("scrollbar-none min-h-0 flex-1 overflow-auto overscroll-contain", UNDER_DOCK)}>
        <ChangeList />
      </div>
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

/** A control of the row under the cover of the player: a pill that is only its icon, or a number. */
const PLAYER_PILL = cx(
  "grid h-8 w-[59px] shrink-0 cursor-default place-items-center rounded-full bg-white/5 text-3xs font-medium text-dim data-selected:bg-white/14 data-selected:text-white",
  "transition-[background-color,color,scale] duration-150 ease-out data-pressed:scale-[0.96] data-pressed:bg-pressed data-pressed:duration-75",
  focusRing,
);
const PLAYER_TIME = "grid h-5.5 min-w-8 shrink-0 place-items-center rounded-full bg-black px-2 text-4xs font-medium tabular-nums";
/** The icons that are on or off, as heavy as those of the buttons over a list. */
const PLAYER_ICON = "size-5.5 stroke-current stroke-[0.8] [stroke-linejoin:round]";

/** The player, as a screen: the cover, which carries what plays, over the controls. */
function PlayerScreen({ leaving, onLeft }: { leaving: boolean; onLeft: () => void }) {
  const id = useCurrentTrack();
  const track = useUnit("track", id);
  const release = useUnit("release", track?.release);
  const repeat = usePlayer((state) => state.repeat);
  const shuffle = usePlayer((state) => state.shuffle);
  const source = usePlayer((state) => state.source);
  const index = usePlayer((state) => state.index);
  const length = usePlayer((state) => state.queue.length);
  // What a shuffle plays next is not known before it plays.
  const next = useUnit("track", usePlayer((state) => (state.shuffle ? undefined : state.queue[state.index + 1])));
  const nextRelease = useUnit("release", next?.release);
  const [, setUrl] = useUrl();
  const playlists = useUnits("playlist");
  const cover = releaseCover(release, 512) ?? playlistCover(playlists.get(source), 512);
  const open = () => {
    if (release) setUrl({ selected: release.id, over: null });
  };
  const menu = (): MenuEntry[] => [
    ...(release ? [{ label: "Go to the release", action: open }, { label: release.new ? "Mark as not new" : "Mark as new", action: () => actions.setNew(release.id, !release.new) }, "separator" as const] : []),
    ...(track ? trackMenu(track.id, {}) : []),
  ];
  return (
    <section
      aria-label="Player"
      // The player rises from the dock, and goes back down into it.
      onAnimationEnd={(event) => leaving && event.target === event.currentTarget && onLeft()}
      className={cx(
        "absolute inset-0 z-5 flex touch-none flex-col bg-black bg-stage px-[7px] pt-[7px] pb-[calc(60px+env(safe-area-inset-bottom))]",
        leaving ? "animate-sheet-out" : "animate-sheet",
      )}
    >
      {/* The cover is a square as wide as the screen, unless the screen is too short for the controls under it. */}
      <div className="relative mx-auto aspect-square w-full max-w-[calc(100dvh-300px)] shrink-0 overflow-hidden rounded-[22px] bg-black">
        <Cover src={cover} className="absolute inset-0 size-full" />
        <div className="absolute inset-x-0 bottom-0 h-2/5 bg-linear-to-t from-black/75 to-transparent" />
        <AriaButton isDisabled={!release} onPress={open} className={cx("absolute bottom-[34px] left-3 max-w-[75%] truncate rounded-md px-2 text-xs font-semibold", focusRing)}>
          {track?.title ?? "Nothing is playing"}
        </AriaButton>
        {track && (
          <p className="absolute bottom-3 left-3 max-w-[75%] truncate rounded-full bg-black/60 px-2 text-3xs/[18px]">
            {[artistLine(track.artists), release?.title].filter(Boolean).join(" - ")}
          </p>
        )}
        {track && <IconButton icon="moreVertical" size="lg" label="More actions" onPress={(event) => openMenuBelow(event.target, menu())} className="absolute right-[7px] bottom-[7px] text-white" />}
      </div>
      <Toolbar aria-label="Actions on the track" className="mt-[7px] flex shrink-0 items-center gap-[4.5px]">
        {release && (
          <>
            <AriaToggleButton aria-label="Favorite" isSelected={release.favorite} onChange={(favorite) => actions.setFavorite(release.id, favorite)} className={PLAYER_PILL}>
              <Icon name="heart" className="size-5" />
            </AriaToggleButton>
            <AriaButton aria-label={`Rating: ${release.rating ?? "none"}`} onPress={() => void rate(release.id)} className={cx(PLAYER_PILL, release.rating !== null && "text-white")}>
              {release.rating ?? <Icon name="star" className="size-5" />}
            </AriaButton>
          </>
        )}
        <span className="mx-auto h-4.5 rounded-full bg-white/5 px-2 text-4xs/[18px] font-medium text-soft tabular-nums">{length ? `${index + 1} / ${length}` : ""}</span>
        <AriaToggleButton aria-label="Repeat" isSelected={repeat} onChange={player.setRepeat} className={PLAYER_PILL}>
          <Icon name="repeat" className={PLAYER_ICON} />
        </AriaToggleButton>
        <AriaToggleButton aria-label="Shuffle" isSelected={shuffle} onChange={player.setShuffle} className={PLAYER_PILL}>
          <Icon name="shuffle" className={PLAYER_ICON} />
        </AriaToggleButton>
      </Toolbar>
      {/* What is left of the screen goes around the controls, which stay together: a little more of it over them. */}
      <div className="min-h-1.5 flex-[5]" />
      <Transport size="big" className="shrink-0 justify-center" />
      <div className="mt-6 flex shrink-0 items-center gap-2 px-1">
        <span className={PLAYER_TIME}>
          <Elapsed />
        </span>
        <SeekBar className="min-w-0 flex-1" />
        <span className={PLAYER_TIME}>
          <Duration />
        </span>
      </div>
      <p className={cx("mt-5 flex h-4.5 max-w-[85%] shrink-0 items-center gap-1.5 self-center rounded-full bg-white/5 px-2.25 text-4xs font-medium text-soft uppercase", !next && "invisible")}>
        <Icon name="next" className="size-2.5" />
        <span className="truncate">{next ? [next.title, artistLine(next.artists), nextRelease?.title].filter(Boolean).join(" - ") : ""}</span>
      </p>
      <div className="min-h-1.5 flex-[4]" />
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
        "relative grid h-full flex-1 cursor-default place-items-center rounded-full text-faint data-selected:text-white",
        "transition-[color,scale] duration-200 ease-out data-pressed:scale-[0.9] data-pressed:text-white data-pressed:duration-75",
        focusRing,
      )}
    >
      <Icon name={icon} className="size-[26px]" />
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
    <span className={cx("absolute top-1 left-1/2 ml-1.75 h-3.5 min-w-3.5 rounded-full px-1 text-center text-4xs/3.5 font-semibold text-black tabular-nums", failed ? "bg-failed" : "bg-pending")}>
      {text}
    </span>
  );
}

export function Phone() {
  const [url, setUrl] = useUrl();
  const current = useCurrentTrack();
  const playerShown = url.over === "player" && current !== undefined;
  const changesShown = url.over === "changes";
  const docked = current !== undefined && !playerShown;
  // The player stays for as long as it takes to leave.
  const [playerMounted, setPlayerMounted] = useState(playerShown);
  if (playerShown && !playerMounted) setPlayerMounted(true);
  // The player has nothing to show once the track that was playing is gone, such as from an old link.
  const stale = url.over === "player" && current === undefined;
  useEffect(() => {
    if (stale) setUrl({ over: null }, { replace: true });
  }, [stale, setUrl]);
  // What is closed leaves the history, so that going back does not open it again.
  const closeOver = () => {
    if (history.state?.over) history.back();
    else setUrl({ over: null }, { replace: true });
  };
  const go = (search: boolean) => {
    // Under the player and the changes, a screen is where it was left. Its tab goes back to it
    // first, and then to its start.
    if (url.over !== null && search === url.search) closeOver();
    else setUrl({ view: null, search, selected: null, facet: null, query: "", over: null }, { replace: url.over !== null });
  };
  return (
    <div className="relative isolate h-full touch-pan-y overflow-hidden bg-page select-none" style={{ "--dock": `calc(${docked ? 117 : 52}px + env(safe-area-inset-bottom))` } as CSSProperties}>
      {/* The screen under the changes is only hidden, so that it is still scrolled to where it was. */}
      <div className={cx("contents", changesShown && "invisible")}>
        <Screens />
      </div>
      {changesShown && <ChangesScreen />}
      {playerMounted && <PlayerScreen leaving={!playerShown} onLeft={() => setPlayerMounted(false)} />}
      {/* The margin under the dock is too low for a row, so none shows in it. */}
      <div className="pointer-events-none absolute inset-x-0 bottom-0 z-2 h-[calc(30px+env(safe-area-inset-bottom))] bg-black" />
      <RefusedToast />
      {/* The dock: the only part of the layout that floats. Its margin is the same on its three sides. */}
      <div className={`absolute inset-x-[7px] bottom-[calc(7px+env(safe-area-inset-bottom))] z-7 touch-none overflow-hidden rounded-[22px] ${DOCK}`}>
        {docked && (
          <section aria-label="Player" className="h-[65px] pt-[7px]">
            <div className="flex h-8 items-center pr-2 pl-3.5">
              <AriaButton aria-label="Open the player" onPress={() => setUrl({ over: "player" })} className={cx("flex min-w-0 flex-1 rounded-lg", focusRing)}>
                <NowPlaying />
              </AriaButton>
              <PlayButton size="mini" />
            </div>
            <SeekBar className="mx-3.5 mt-[7px]" />
          </section>
        )}
        <Toolbar aria-label="Screens" className="flex h-[45px] items-center px-[1.5px]">
          <Tab label="Library" icon="grid" selected={url.over === null && !url.search} onPress={() => go(false)} />
          <Tab label="Search" icon="search" selected={url.over === null && url.search} onPress={() => go(true)} />
          <Tab label="Changes" icon="stack" selected={changesShown} onPress={() => (changesShown ? closeOver() : setUrl({ over: "changes" }))} badge={<ChangesBadge />} />
        </Toolbar>
      </div>
    </div>
  );
}
