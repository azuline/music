// The desktop layout: the views, the table of the open view, and the selection, as three connected
// panes. The play bar floats over them.

import { type ReactNode, useEffect, useMemo, useRef, useState } from "react";
import {
  Cell,
  Column,
  ColumnResizer,
  type ColumnProps,
  Dialog,
  DialogTrigger,
  Group,
  Heading,
  Button as AriaButton,
  type Key,
  Link,
  ListBox,
  ListBoxItem,
  ListLayout,
  Popover,
  ResizableTableContainer,
  type ResizableTableContainerProps,
  Row,
  type SortDescriptor,
  Table,
  TableBody,
  TableHeader,
  TableLayout,
  Toolbar,
  Virtualizer,
} from "react-aria-components";
import {
  actions,
  ChangeList,
  collageMenu,
  deleteRelease,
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
  viewPath,
  WRITE_MARKS,
  type WriteState,
} from "./common";
import { FACETED, type FacetValue, filterReleases, filterTracks, sortValues, useSortedViews, useViewData } from "./library";
import { artistLine, formatDuration, plural, releaseCover, tracksOf, typeOf, yearOf } from "./model";
import { player, useCurrentTrack, usePlayer } from "./player";
import { Elapsed, NowPlaying, Duration, SeekBar, Transport } from "./playerui";
import { useOutbox, useStatus, useUnit, useUnits } from "./store";
import type { Release, TableSettings, Track, Ui } from "./types";
import {
  Button,
  Cover,
  cx,
  focusRing,
  Icon,
  IconButton,
  type IconName,
  IconToggleButton,
  LevelSlider,
  type MenuEntry,
  openMenu,
  openMenuBelow,
  PaneResizer,
  DOCK,
  POPOVER,
  POPOVER_MOTION,
  SearchInput,
  ToggleButton,
} from "./ui";

/** The height of a row of a table and of a list, in pixels. */
const ROW = 22;
/** The room under a pane that scrolls, which the play bar floats over, and which a row is not scrolled into. */
const UNDER_PLAY_BAR = "pb-20 scroll-pb-20";

// Tables.

type ColumnSize = NonNullable<ColumnProps["width"]>;
type ColumnSizes = Parameters<NonNullable<ResizableTableContainerProps["onResize"]>>[0];

interface TableColumn<T> {
  id: string;
  label: string;
  /** What the header shows in place of the label, which a narrow column has no room for. */
  icon?: IconName;
  /** The width in pixels. The columns without one share the space that is left. */
  width?: number;
  /** The share of the space that is left that a column without a width takes: 1 when it is not given. */
  share?: number;
  align?: "end" | "center";
  /** Whether the rows can be sorted by the column. */
  sortable: boolean;
  render: (row: T) => ReactNode;
}

/** Where a column puts its header and its cells. The last column, and the first one, keep to the margins of the pane. */
function columnPlace<T>(column: TableColumn<T>, columns: TableColumn<T>[]): string {
  return cx(
    column.align === "center" ? "justify-center" : column === columns[0] ? "pl-3" : "pl-2",
    column.align === "end" && "justify-end tabular-nums",
    column === columns.at(-1) && "pr-3",
  );
}

interface DataTableProps<T> {
  /** The kind of table, which its settings in `[web.ui.tables]` are under. */
  kind: "releases" | "tracks";
  label: string;
  columns: TableColumn<T>[];
  /** The columns that are shown when none are configured. */
  defaults: string[];
  /** The columns that are shown on top of the configured ones. */
  auto?: string[];
  rows: T[];
  selected: string | null;
  onSelect: (row: T) => void;
  /** Called when a row is double-clicked, or when Enter is pressed on it. */
  onActivate: (row: T, index: number) => void;
  menu?: (row: T, index: number) => MenuEntry[];
  writeState?: (row: T) => WriteState | undefined;
  /** The row of what plays, which stays lit. */
  playing?: string | undefined;
  /** The sort, as in `[web.ui.tables]`: the IDs of columns, with a dash before one that descends. */
  sort: readonly string[];
  onSort?: (sort: string[]) => void;
  empty?: string;
  className?: string;
}

const NO_SETTINGS: TableSettings = { columns: null, auto_columns: null, widths: {}, sort: null };

function useTableSettings(kind: string): TableSettings {
  return useUnit("ui", "ui")?.tables[kind] ?? NO_SETTINGS;
}

/** The columns of a table that are shown, in order. */
function shownColumns<T>(settings: TableSettings, props: Pick<DataTableProps<T>, "columns" | "defaults" | "auto">): TableColumn<T>[] {
  const ids = [...(settings.columns ?? props.defaults)];
  for (const id of settings.auto_columns ?? props.auto ?? []) {
    // The columns that appear on their own go before the last column.
    if (!ids.includes(id)) ids.splice(Math.max(ids.length - 1, 0), 0, id);
  }
  return ids.flatMap((id) => props.columns.filter((column) => column.id === id));
}

/** The menu that chooses the columns of a table. */
function columnMenu<T>(kind: string, all: TableColumn<T>[], shown: TableColumn<T>[]): MenuEntry[] {
  return [
    {
      section: "Columns",
      actions: all
        .filter((column) => column.label)
        .map((column) => ({
          label: column.label,
          checked: shown.includes(column),
          action: () => {
            const ids = shown.map((c) => c.id);
            actions.setUi(`tables.${kind}.columns`, shown.includes(column) ? ids.filter((id) => id !== column.id) : [...ids, column.id]);
            // The columns are now the ones that the user chose, so none appears on its own.
            actions.setUi(`tables.${kind}.auto_columns`, []);
          },
        })),
    },
    "separator",
    {
      label: "Reset the columns",
      action: () => {
        actions.setUi(`tables.${kind}.columns`, null);
        actions.setUi(`tables.${kind}.auto_columns`, null);
        actions.setUi(`tables.${kind}.widths`, null);
      },
    },
  ];
}

function sortDescriptorOf(sort: readonly string[]): SortDescriptor | undefined {
  const first = sort[0];
  if (first === undefined) return undefined;
  return first.startsWith("-") ? { column: first.slice(1), direction: "descending" } : { column: first, direction: "ascending" };
}

/**
 * A table of releases or of tracks. Only the rows in view are rendered. Its columns, their widths,
 * and its sort are the settings of `[web.ui.tables]`, which the table writes as they are changed.
 */
function DataTable<T extends { id: string }>(props: DataTableProps<T>) {
  const { kind, rows, selected } = props;
  const settings = useTableSettings(kind);
  const { columns: allColumns, defaults, auto } = props;
  const columns = useMemo(() => shownColumns(settings, { columns: allColumns, defaults, auto }), [settings, allColumns, defaults, auto]);
  const indexes = useMemo(() => new Map(rows.map((row, index) => [row.id, index])), [rows]);
  // A screen reader names a row by its title, or by its first column of text when the title is
  // hidden: the cover says nothing.
  const rowHeader = columns.find((column) => column.id === "title") ?? columns.find((column) => column.label) ?? columns[0];

  // While a column is resized, the table says the width of every column, and the widths of the
  // settings wait for the resize to end.
  const [resizing, setResizing] = useState<ColumnSizes | null>(null);
  const resized = useRef<{ widths: ColumnSizes; column: Key | null }>({ widths: new Map(), column: null });
  const track = (widths: ColumnSizes) => {
    // The table fixes the widths of the columns before the one that is resized, so the resized
    // column is the last one whose width changed.
    for (const column of columns) {
      if (widths.get(column.id) !== resized.current.widths.get(column.id)) resized.current.column = column.id;
    }
    resized.current.widths = widths;
  };
  const flexible = columns.some((column) => column.width === undefined && settings.widths[column.id] === undefined);
  const widthOf = (column: TableColumn<T>, index: number): ColumnSize => {
    const dragged = resizing?.get(column.id);
    if (dragged !== undefined) return dragged;
    const width = settings.widths[column.id] ?? column.width;
    // The columns without a width share the space that is left, and the last one takes it when
    // every column has one.
    return width !== undefined && (flexible || index < columns.length - 1) ? width : `${column.share ?? 1}fr`;
  };

  const activate = (key: Key) => {
    const index = indexes.get(String(key));
    const row = index === undefined ? undefined : rows[index];
    if (row !== undefined && index !== undefined) props.onActivate(row, index);
  };

  return (
    <ResizableTableContainer
      className={cx("scrollbar-thin relative overflow-auto", "min-h-0 flex-1", props.className)}
      onResizeStart={(widths) => {
        resized.current = { widths, column: null };
      }}
      onResize={(widths) => {
        track(widths);
        setResizing(widths);
      }}
      onResizeEnd={(widths) => {
        track(widths);
        const column = resized.current.column;
        const width = column === null ? undefined : widths.get(column);
        if (column !== null && typeof width === "number") {
          actions.setUi(`tables.${kind}.widths`, { ...settings.widths, [column]: Math.round(width) });
        }
        setResizing(null);
      }}
    >
      <Virtualizer layout={TableLayout} layoutOptions={{ rowHeight: ROW, headingHeight: ROW }}>
        <Table
          aria-label={props.label}
          selectionMode="single"
          selectionBehavior="replace"
          selectedKeys={selected === null ? [] : [selected]}
          onSelectionChange={(keys) => {
            const [key] = keys === "all" ? [] : keys;
            const index = key === undefined ? undefined : indexes.get(String(key));
            const row = index === undefined ? undefined : rows[index];
            if (row !== undefined) props.onSelect(row);
          }}
          onRowAction={activate}
          sortDescriptor={sortDescriptorOf(props.sort)}
          onSortChange={({ column, direction }) => props.onSort?.([direction === "descending" ? `-${column}` : String(column)])}
          className="outline-0"
        >
          <TableHeader columns={columns} dependencies={[columns, resizing, settings.widths]} className="group/header text-2xs font-medium text-faint">
            {(column) => {
              const index = columns.indexOf(column);
              return (
                <Column
                  id={column.id}
                  isRowHeader={column === rowHeader}
                  allowsSorting={column.sortable && props.onSort !== undefined}
                  width={widthOf(column, index)}
                  minWidth={column.width === undefined ? (column.share === undefined ? 120 : 64) : Math.min(column.width, 30)}
                  textValue={column.label || column.id}
                  className={cx("h-full cursor-default bg-header shadow-[0_1px_var(--color-line)] transition-colors duration-150 data-hovered:text-white", focusRing)}
                >
                  {({ sortDirection }) => (
                    <div
                      className={cx("relative flex h-full items-center", columnPlace(column, columns), sortDirection && "text-soft")}
                      onContextMenu={(event) => openMenu(event, columnMenu(kind, allColumns, columns))}
                    >
                      <span className="flex min-w-0 items-center gap-0.75">
                        {column.icon ? <Icon name={column.icon} className="size-2.75" /> : <span className="truncate">{column.label}</span>}
                        {sortDirection && <Icon name={sortDirection === "ascending" ? "up" : "down"} className="size-2 shrink-0" />}
                      </span>
                      <ColumnResizer
                        aria-label={`Width of ${column.label || column.id}`}
                        className={cx(
                          "absolute inset-y-0 -right-1 w-2 cursor-col-resize touch-none bg-clip-content px-[3.5px] py-1.25",
                          "transition-colors duration-150 group-hover/header:bg-white/20 data-hovered:bg-white data-resizing:bg-white data-focus-visible:bg-white",
                          focusRing,
                        )}
                      />
                    </div>
                  )}
                </Column>
              );
            }}
          </TableHeader>
          <TableBody
            items={rows}
            dependencies={[columns, props.writeState, props.menu, props.playing]}
            renderEmptyState={() => (props.empty ? <p className="max-w-[46ch] px-3 py-1 text-faint">{props.empty}</p> : null)}
          >
            {(row) => {
              const state = props.writeState?.(row);
              return (
                <Row
                  id={row.id}
                  columns={columns}
                  dependencies={[columns, state, row.id === props.playing]}
                  className={cx(
                    "group/row h-full cursor-default whitespace-nowrap outline-0 select-none data-hovered:bg-hover data-selected:bg-selected",
                    "data-focus-visible:inset-ring data-focus-visible:inset-ring-white/70",
                    row.id === props.playing && "bg-white/7",
                    state && WRITE_MARKS[state],
                  )}
                  onContextMenu={(event) => {
                    const index = indexes.get(row.id);
                    if (!props.menu || index === undefined) return;
                    props.onSelect(row);
                    openMenu(event, props.menu(row, index));
                  }}
                >
                  {(column) => (
                    <Cell
                      className={cx("flex h-full items-center truncate outline-0", columnPlace(column, columns))}
                    >
                      {column.render(row)}
                    </Cell>
                  )}
                </Row>
              );
            }}
          </TableBody>
        </Table>
      </Virtualizer>
    </ResizableTableContainer>
  );
}

const dim = (text: ReactNode) => <span className="truncate text-dim">{text}</span>;

const RELEASE_COLUMNS: TableColumn<Release>[] = [
  { id: "cover", label: "", width: 30, sortable: false, render: (r) => <Cover src={releaseCover(r, 64)} className="size-4.5 rounded-[3px]" /> },
  {
    id: "title",
    label: "Title",
    sortable: true,
    render: (r) => (
      <>
        <span className="truncate font-medium">{r.title}</span>
        {r.new && <span role="img" aria-label="New" className="ml-1.5 size-1.25 shrink-0 rounded-full bg-faint" />}
      </>
    ),
  },
  { id: "artists", label: "Artist", share: 0.7, sortable: true, render: (r) => <span className="truncate text-soft">{artistLine(r.artists)}</span> },
  { id: "year", label: "Year", width: 48, sortable: true, render: (r) => dim(yearOf(r)) },
  { id: "type", label: "Type", width: 88, sortable: true, render: (r) => dim(typeOf(r)) },
  { id: "genres", label: "Genres", share: 0.7, sortable: true, render: (r) => dim(r.genres.join(", ")) },
  { id: "labels", label: "Labels", width: 148, sortable: true, render: (r) => dim(r.labels.join(", ")) },
  { id: "added_at", label: "Added", width: 94, sortable: true, render: (r) => dim(r.added_at.slice(0, 10)) },
  { id: "rating", label: "Rating", width: 60, align: "end", sortable: true, render: (r) => dim(r.rating ?? "") },
  {
    id: "favorite",
    label: "Favorite",
    icon: "heart",
    width: 44,
    align: "center",
    sortable: true,
    // The heart of a release that is not a favorite shows only on the row that the pointer or the
    // selection is on, so that the column reads as the favorites.
    render: (r) => (
      <IconToggleButton
        icon="heart"
        size="sm"
        label="Favorite"
        isSelected={r.favorite}
        onChange={(favorite) => actions.setFavorite(r.id, favorite)}
        className={r.favorite ? undefined : "opacity-0 group-data-hovered/row:opacity-100 group-data-selected/row:opacity-100 data-focus-visible:opacity-100"}
      />
    ),
  },
];
const RELEASE_DEFAULTS = ["cover", "title", "artists", "year", "genres", "rating", "favorite"];
const TRACK_DEFAULTS = ["title", "duration"];
/** The tracks of one release are numbered. */
const RELEASE_TRACK_DEFAULTS = ["position", ...TRACK_DEFAULTS];

function useTrackColumns(tracks: Track[]): { columns: TableColumn<Track>[]; auto: string[] } {
  const releases = useUnits("release");
  const current = useCurrentTrack();
  return useMemo(() => {
    const single = new Set(tracks.map((t) => t.release)).size === 1;
    const columns: TableColumn<Track>[] = [
      { id: "position", label: "#", width: 34, align: "end", sortable: true, render: (t) => dim(t.tracknumber) },
      {
        id: "title",
        label: "Title",
        sortable: true,
        render: (t) => (
          <>
            {t.id === current && <Icon name="playing" className="mr-1.5 size-2.5" />}
            <span className="truncate font-medium">{t.title}</span>
          </>
        ),
      },
      { id: "artists", label: "Artist", share: 0.7, sortable: true, render: (t) => {
          // The artists of a track stand out where they are not those of its release.
          const line = artistLine(t.artists);
          return single && line === artistLine(releases.get(t.release)?.artists ?? {}) ? dim(line) : <span className="truncate text-soft">{line}</span>;
        } },
      { id: "album", label: "Album", share: 0.7, sortable: true, render: (t) => dim(releases.get(t.release)?.title) },
      { id: "duration", label: "Time", width: 56, align: "end", sortable: true, render: (t) => dim(formatDuration(t.duration)) },
    ];
    // The artist is shown when a track is not by the artists of its release, and the album when
    // the tracks are of more than one release.
    const auto: string[] = [];
    if (tracks.some((t) => artistLine(t.artists) !== artistLine(releases.get(t.release)?.artists ?? {}))) {
      auto.push("artists");
    }
    if (tracks.length > 0 && !single) auto.push("album");
    return { columns, auto };
  }, [tracks, releases, current]);
}

// The panes.

type PaneSetting = "sidebar_width" | "detail_width" | "detail_split";

/** The size that a pane has by default. In a small window, the selection leaves more room to the table, and its metadata is not under the play bar. */
const paneDefaults = (): Record<PaneSetting, number> => ({
  sidebar_width: 180,
  detail_width: innerWidth < 1200 ? 320 : 420,
  detail_split: innerHeight < 800 ? 0.5 : 0.6,
});

/** The size of a pane, from `[web.ui]`, and what its border needs to resize it. */
function usePaneSize(ui: Ui | undefined, setting: PaneSetting) {
  const [dragged, setDragged] = useState<number | null>(null);
  return {
    value: dragged ?? ui?.[setting] ?? paneDefaults()[setting],
    onChange: setDragged,
    // A width is a whole number of pixels, and a share is kept to a pixel of a tall window.
    onCommit: (value: number) => actions.setUi(setting, setting === "detail_split" ? Math.round(value * 1000) / 1000 : Math.round(value)),
    onReset: () => actions.setUi(setting, null),
  };
}

function Nav({ width }: { width: number }) {
  const views = useSortedViews();
  const [url] = useUrl();
  return (
    <nav aria-label="Library" style={{ width }} className={cx("scrollbar-none shrink-0 overflow-auto", UNDER_PLAY_BAR)}>
      <h2 className="flex h-10 items-center px-3 text-2xs font-medium text-faint">Library</h2>
      {views.map((view) => (
        <Link
          key={view.name}
          href={viewPath(view.name)}
          aria-current={view.name === url.view ? "page" : undefined}
          className={cx(
            "flex h-5.5 cursor-default items-center px-3 text-soft data-hovered:bg-hover",
            "data-current:bg-selected data-current:text-white",
            focusRing,
          )}
        >
          <Icon name={ENTITY_ICONS[view.entity]} className="mr-2 size-3 text-faint" />
          <span className="truncate">{view.name}</span>
        </Link>
      ))}
    </nav>
  );
}

/** The values of a view of artists, genres, collages, and so on: the one that is selected is what the table shows. */
function Facet({ kind, values }: { kind: string; values: FacetValue[] }) {
  const [url, setUrl] = useUrl();
  const [query, setQuery] = useState("");
  const states = useWriteStates();
  const rows = useMemo(() => sortValues(values, foldQuery(query)).map((row) => ({ id: row.value, ...row })), [values, query]);
  const create = kind === "collage" ? newCollage : kind === "playlist" ? newPlaylist : null;
  const menuOf = kind === "collage" ? collageMenu : kind === "playlist" ? playlistMenu : null;
  return (
    <section aria-label={`The ${kind}s`} className="flex min-h-0 w-46 shrink-0 flex-col border-r border-line">
      <div className="flex h-10 shrink-0 items-center gap-1.5 px-2">
        <SearchInput label={`Filter ${kind}s`} value={query} onChange={setQuery} className="flex-1" />
        {create && <IconButton icon="plus" label={`New ${kind}`} onPress={() => void create().then((name) => name && setUrl({ facet: name }))} />}
      </div>
      <Virtualizer layout={ListLayout} layoutOptions={{ rowSize: ROW }}>
        <ListBox
          aria-label={`The ${kind}s`}
          items={rows}
          dependencies={[states]}
          selectionMode="single"
          disallowEmptySelection
          selectedKeys={url.facet === null ? [] : [url.facet]}
          onSelectionChange={(keys) => {
            const [key] = keys === "all" ? [] : keys;
            if (key !== undefined) setUrl({ facet: String(key) });
          }}
          className={cx("scrollbar-thin min-h-0 flex-1 overflow-auto outline-0", UNDER_PLAY_BAR)}
        >
          {({ value, count }) => {
            const state = states.get(value);
            return (
              <ListBoxItem
                id={value}
                textValue={value}
                className={cx(
                  "group flex h-full cursor-default items-center justify-between gap-2 px-3 outline-0 data-hovered:bg-hover",
                  "data-selected:bg-selected data-focus-visible:inset-ring data-focus-visible:inset-ring-white/70",
                  state && WRITE_MARKS[state],
                )}
                onContextMenu={(event) => {
                  if (menuOf) openMenu(event, menuOf(value, (name) => url.facet === value && setUrl({ facet: name })));
                }}
              >
                <span className="truncate text-soft group-data-selected:text-white">{value}</span>
                <span className="text-2xs text-faint tabular-nums">{count}</span>
              </ListBoxItem>
            );
          }}
        </ListBox>
      </Virtualizer>
    </section>
  );
}

/** How many writes are being saved, and how many were refused. It opens the list of them. */
function SyncButton() {
  const outbox = useOutbox();
  const status = useStatus();
  const failed = outbox.filter((entry) => entry.error !== null).length;
  const saving = outbox.length - failed;
  const offline = status.connection === "offline";
  return (
    <DialogTrigger>
      <AriaButton
        className={cx(
          "ml-auto flex h-6.5 shrink-0 cursor-default items-center gap-2 rounded-full border px-2.5 text-2xs font-medium whitespace-nowrap text-faint",
          "transition-colors duration-150 data-hovered:bg-selected data-hovered:text-white data-pressed:bg-pressed",
          outbox.length ? "border-outline" : "border-transparent",
          focusRing,
        )}
      >
        {failed > 0 && <span className="text-failed">{failed} refused</span>}
        {saving > 0 && <span className="text-pending">{saving} saving</span>}
        {outbox.length === 0 && <span>{offline ? "Offline" : "Saved"}</span>}
        {outbox.length > 0 && offline && <span>Offline</span>}
      </AriaButton>
      <Popover placement="bottom end" offset={6} className={cx("max-h-[70vh] w-90 origin-top-right rounded-xl", POPOVER, POPOVER_MOTION)}>
        <Dialog className="scrollbar-thin max-h-[inherit] overflow-auto outline-0">
          <Heading slot="title" className="px-4 pt-3 pb-1 text-md font-semibold">
            Changes
          </Heading>
          <ChangeList />
        </Dialog>
      </Popover>
    </DialogTrigger>
  );
}

/** The selected release: its tracks on top, and its metadata below, on two pages. */
function Inspector(props: { release: string | null; track: string | null; playlist: string | undefined; width: number; split: ReturnType<typeof usePaneSize> }) {
  const release = useUnit("release", props.release);
  const allTracks = useUnits("track");
  const tracks = useMemo(() => (props.release ? tracksOf(allTracks, props.release) : []), [allTracks, props.release]);
  const [url, setUrl] = useUrl();
  const { columns, auto } = useTrackColumns(tracks);
  const [picked, setPicked] = useState<string | null>(null);
  const pane = useRef<HTMLElement>(null);
  const current = useCurrentTrack();
  if (!release) {
    return (
      <aside aria-label="Selection" style={{ width: props.width }} className={cx("grid shrink-0 place-items-center", UNDER_PLAY_BAR)}>
        <p className="px-3 text-faint">No release selected</p>
      </aside>
    );
  }
  const play = (index: number) => player.play(tracks.map((t) => t.id), index, release.title);
  const duration = tracks.reduce((sum, t) => sum + t.duration, 0);
  const page = Math.min(url.page, 2);
  const turn = () => setUrl({ page: page === 1 ? 2 : 1 }, { replace: true });
  const fields: [string, ReactNode][] =
    page === 1
      ? [
          ["Genres", release.genres.join(", ")],
          ["Secondary", release.secondary_genres.join(", ")],
          ["Descriptors", release.descriptors.join(", ")],
          ["Labels", release.labels.join(", ")],
          ["Released", release.releasedate],
          ["Added", release.added_at.slice(0, 10)],
        ]
      : [
          ["Type", typeOf(release)],
          ["Original", release.originaldate],
          ["Composed", release.compositiondate],
          ["Recorded", release.recordingdate],
          ["Edition", release.edition],
          ["Catalog #", release.catalognumber],
          ["Media", release.media],
          ["Discs", release.disctotal],
          ...Object.entries(release.artists).map(([role, artists]): [string, ReactNode] => [role, artists.map((a) => a.name).join(", ")]),
          ["ID", <span key="id" className="text-dim">{release.id}</span>],
        ];
  const cover = releaseCover(release);
  return (
    <aside ref={pane} aria-label="Selection" style={{ width: props.width }} className="flex min-h-0 shrink-0 flex-col">
      {/* The tracks take their share of the pane whatever their number, so the border goes where it is dragged, past the last of them. */}
      <div className="flex shrink-0 flex-col" style={{ height: `${props.split.value * 100}%` }}>
        <div className="flex h-10 shrink-0 items-center gap-2 px-3">
          <h2 className="text-md font-semibold">Tracks</h2>
          <span className="mr-auto pt-0.5 text-2xs font-medium whitespace-nowrap text-faint tabular-nums">
            {plural(tracks.length, "track")} · {formatDuration(duration)}
          </span>
          <Button size="sm" tone="solid" icon="play" onPress={() => play(0)}>
            Play
          </Button>
        </div>
        <DataTable
          label="Tracks of the selection"
          kind="tracks"
          columns={columns}
          defaults={RELEASE_TRACK_DEFAULTS}
          auto={auto}
          rows={tracks}
          selected={picked ?? props.track}
          onSelect={(t) => setPicked(t.id)}
          onActivate={(_, index) => play(index)}
          menu={(t, index) => trackMenu(t.id, { playlist: props.playlist, play: () => play(index) })}
          playing={current}
          sort={[]}
        />
      </div>
      <PaneResizer
        label="Height of the tracks"
        orientation="horizontal"
        min={0.15}
        max={0.85}
        perPixel={() => 1 / (pane.current?.clientHeight || 1)}
        {...props.split}
      />
      <div className={cx("scrollbar-thin relative min-h-0 flex-1 overflow-auto", UNDER_PLAY_BAR)}>
        <div className="relative grid grid-cols-[92px_minmax(0,1fr)] gap-3 p-3">
          {cover ? (
            <Link href={cover} target="_blank" rel="noreferrer" aria-label="Open the cover" className={cx("rounded-lg", focusRing)}>
              <Cover src={releaseCover(release, 512)} className="size-23 rounded-lg" />
            </Link>
          ) : (
            <Cover src={null} className="size-23 rounded-lg" />
          )}
          <div>
            <Group aria-label="Pages of metadata" className="float-right mb-1 ml-2 -mt-0.5 -mr-1.5 flex items-center text-2xs font-medium text-faint tabular-nums">
              <IconButton icon="left" size="sm" label="Previous page" onPress={turn} />
              <span className="px-0.5">{page} / 2</span>
              <IconButton icon="right" size="sm" label="Next page" onPress={turn} />
            </Group>
            <h2 className="text-md font-semibold text-balance wrap-anywhere">{release.title}</h2>
            <p className="mt-0.5 text-soft">{artistLine(release.artists)}</p>
            <p className="mt-0.5 text-dim">{[yearOf(release), typeOf(release)].filter(Boolean).join(" · ")}</p>
          </div>
        </div>
        <Toolbar aria-label="Actions on the release" className="relative flex flex-wrap items-center gap-1.25 px-3 pb-3">
          <ToggleButton icon="heart" isSelected={release.favorite} onChange={(favorite) => actions.setFavorite(release.id, favorite)}>
            Favorite
          </ToggleButton>
          <ToggleButton isSelected={release.new} onChange={(isNew) => actions.setNew(release.id, isNew)}>
            New
          </ToggleButton>
          <Button onPress={() => void rate(release.id)}>
            Rating <span className="text-dim">{release.rating ?? "–"}</span>
          </Button>
          <IconButton icon="more" label="More actions" onPress={(event) => openMenuBelow(event.target, releaseMenu(release.id, {}))} />
        </Toolbar>
        <dl className="relative grid grid-cols-[92px_minmax(0,1fr)] gap-x-3 gap-y-1 px-3 pb-3">
          {fields
            .filter(([, value]) => value !== null && value !== "")
            .map(([key, value]) => (
              <div key={key} className="contents">
                <dt className="text-dim">{key}</dt>
                <dd className="wrap-anywhere">{value}</dd>
              </div>
            ))}
        </dl>
        {page === 2 && (
          <div className="px-3 pb-3">
            <Button onPress={() => void deleteRelease(release.id)}>Move to trash…</Button>
          </div>
        )}
      </div>
    </aside>
  );
}

/** A time of the play bar, on a ground of its own, as in the player of the phone. */
const PLAY_BAR_TIME = "grid h-5 min-w-9.5 shrink-0 place-items-center rounded-full bg-black px-2 text-white";

/** What plays, and the controls of the player. It is the only part of the layout that floats. */
function PlayBar() {
  const repeat = usePlayer((state) => state.repeat);
  const shuffle = usePlayer((state) => state.shuffle);
  const volume = usePlayer((state) => state.volume);
  const source = usePlayer((state) => state.source);
  return (
    <section
      aria-label="Player"
      className={`fixed inset-x-3 bottom-3 z-10 grid h-14 grid-cols-[minmax(0,1fr)_auto_minmax(180px,1.5fr)_minmax(0,0.9fr)] items-center gap-5 rounded-2xl pr-4 pl-2 ${DOCK}`}
    >
      <NowPlaying />
      <Transport size="bar" />
      <div className="flex min-w-0 items-center gap-2 text-2xs font-medium tabular-nums">
        <span className={PLAY_BAR_TIME}>
          <Elapsed />
        </span>
        <SeekBar className="flex-1" />
        <span className={PLAY_BAR_TIME}>
          <Duration />
        </span>
      </div>
      <div className="flex min-w-0 items-center justify-end gap-1.5 text-2xs whitespace-nowrap text-faint">
        <span className="mr-1 truncate">{source}</span>
        <IconToggleButton icon="repeat" label="Repeat" isSelected={repeat} onChange={player.setRepeat} />
        <IconToggleButton icon="shuffle" label="Shuffle" isSelected={shuffle} onChange={player.setShuffle} />
        <LevelSlider
          label="Volume"
          variant="volume"
          value={volume}
          max={1}
          step={0.01}
          onChange={(value) => player.setVolume(value)}
          format={{ style: "percent" }}
          className="ml-1 w-19"
        />
      </div>
    </section>
  );
}

/** The keys that work anywhere in the layout, unless a control takes them. */
function useShortcuts(filter: React.RefObject<HTMLInputElement | null>) {
  useEffect(() => {
    const key = (event: KeyboardEvent) => {
      const target = event.target as HTMLElement;
      if (event.key === "/" && !target.closest("input, textarea")) {
        // The slash key goes to the filter, as in the file managers of the virtual filesystem.
        event.preventDefault();
        filter.current?.focus();
      } else if (event.key === " " && !target.closest("input, textarea, button, a, [role=menu], [role=dialog], [role=separator]")) {
        event.preventDefault();
        player.toggle();
      }
    };
    // The keys are taken on their way down to the control that has the focus: a row of a table
    // keeps the Space key to itself otherwise.
    addEventListener("keydown", key, true);
    return () => removeEventListener("keydown", key, true);
  }, [filter]);
}

export function Desktop() {
  const [url, setUrl] = useUrl();
  const views = useSortedViews();
  const ui = useUnit("ui", "ui");
  const releases = useUnits("release");
  const tracks = useUnits("track");
  const states = useWriteStates();
  const filter = useRef<HTMLInputElement>(null);
  const current = useCurrentTrack();
  const data = useViewData(url.view, url.facet);
  const entity = data.view?.entity;
  useShortcuts(filter);

  // The first page is the first view.
  useEffect(() => {
    const first = views[0];
    if (url.view === null && first) setUrl({ view: first.name }, { replace: true });
  }, [url.view, views, setUrl]);

  const sidebar = usePaneSize(ui, "sidebar_width");
  const detail = usePaneSize(ui, "detail_width");
  const split = usePaneSize(ui, "detail_split");

  const kind = data.tracks ? "tracks" : "releases";
  const settings = useTableSettings(kind);
  const sort = useMemo(
    () => (url.sort ? url.sort.split(",") : (settings.sort ?? (data.ordered ? [] : data.tracks ? ["title"] : ["-added_at"]))),
    [url.sort, settings.sort, data.ordered, data.tracks],
  );
  const setSort = (sort: string[]) => {
    setUrl({ sort: sort.join(",") }, { replace: true });
    actions.setUi(`tables.${kind}.sort`, sort);
  };
  const query = foldQuery(url.query);
  const releaseRows = useMemo(() => (data.releases ? filterReleases(data.releases, query, sort) : null), [data.releases, query, sort]);
  const trackRows = useMemo(
    () => (data.tracks ? filterTracks(data.tracks, query, sort, releases) : null),
    [data.tracks, query, sort, releases],
  );
  const trackColumns = useTrackColumns(trackRows ?? []);

  const selectedTrack = trackRows && url.selected ? tracks.get(url.selected) : undefined;
  const selectedRelease = trackRows ? (selectedTrack?.release ?? null) : url.selected;
  const collage = entity === "collage" ? (url.facet ?? undefined) : undefined;
  const playlist = entity === "playlist" ? (url.facet ?? undefined) : undefined;
  const title = url.facet ?? data.view?.name ?? "";
  const count = releaseRows ? plural(releaseRows.length, "release") : trackRows ? plural(trackRows.length, "track") : "";
  const playRelease = (id: string) =>
    player.play(tracksOf(tracks, id).map((t) => t.id), 0, releases.get(id)?.title ?? "");
  const playTracks = (index: number) => player.play((trackRows ?? []).map((t) => t.id), index, title);
  const faceted = entity !== undefined && FACETED.includes(entity);
  const renamed = (name: string | null) => setUrl({ facet: name });
  const listMenu = collage !== undefined ? collageMenu(collage, renamed) : playlist !== undefined ? playlistMenu(playlist, renamed) : null;
  const columnsMenu = trackRows
    ? columnMenu("tracks", trackColumns.columns, shownColumns(settings, { ...trackColumns, defaults: TRACK_DEFAULTS }))
    : releaseRows
      ? columnMenu("releases", RELEASE_COLUMNS, shownColumns(settings, { columns: RELEASE_COLUMNS, defaults: RELEASE_DEFAULTS }))
      : null;

  return (
    <>
      <div className="relative flex h-full min-h-0 bg-page">
        <Nav width={sidebar.value} />
        <PaneResizer
          label="Width of the sidebar"
          orientation="vertical"
          min={120}
          max={400}
          perPixel={() => 1}
          {...sidebar}
        />
        {faceted && data.values ? <Facet kind={entity} values={data.values} /> : null}
        <main className="flex min-h-0 min-w-0 flex-1 flex-col">
          <header className="flex h-10 shrink-0 items-center gap-2 px-3">
            <h1 className="max-w-75 min-w-12 truncate text-md font-semibold">{title}</h1>
            {/* In a small window, the count leaves its room to the title: it is also beside the value in the list of them. */}
            <span className={cx("mr-1 pt-0.5 text-2xs font-medium whitespace-nowrap text-faint tabular-nums", faceted && "max-xl:hidden")}>{count}</span>
            <SearchInput
              inputRef={filter}
              label="Filter this list"
              placeholder={`Filter ${kind}`}
              value={url.query}
              onChange={(query) => setUrl({ query }, { replace: true })}
              className="max-w-70 min-w-32 flex-1"
            />
            {listMenu && <IconButton icon="more" label={`Actions on ${title}`} onPress={(event) => openMenuBelow(event.target, listMenu)} />}
            <SyncButton />
            {columnsMenu && <IconButton icon="columns" label="Columns" onPress={(event) => openMenuBelow(event.target, columnsMenu)} />}
          </header>
          {releaseRows ? (
            <DataTable
              label="Releases"
              kind="releases"
              columns={RELEASE_COLUMNS}
              defaults={RELEASE_DEFAULTS}
              rows={releaseRows}
              selected={url.selected}
              onSelect={(r) => setUrl({ selected: r.id }, { replace: true })}
              onActivate={(r) => playRelease(r.id)}
              menu={(r) => releaseMenu(r.id, { collage, play: () => playRelease(r.id) })}
              writeState={(r) => states.get(r.id)}
              sort={sort}
              onSort={setSort}
              empty={query ? "Nothing matches the filter." : "There are no releases here."}
              className={UNDER_PLAY_BAR}
            />
          ) : trackRows ? (
            <DataTable
              label="Tracks"
              kind="tracks"
              columns={trackColumns.columns}
              defaults={TRACK_DEFAULTS}
              auto={trackColumns.auto}
              rows={trackRows}
              selected={url.selected}
              onSelect={(t) => setUrl({ selected: t.id }, { replace: true })}
              onActivate={(_, index) => playTracks(index)}
              menu={(t, index) => trackMenu(t.id, { playlist, play: () => playTracks(index) })}
              playing={current}
              sort={sort}
              onSort={setSort}
              empty={query ? "Nothing matches the filter." : "There are no tracks here."}
              className={UNDER_PLAY_BAR}
            />
          ) : (
            <p className="max-w-[46ch] px-3 py-1 text-faint">
              {data.view ? `Select one of the ${entity}s to see what is in it.` : "This view is not in the configuration."}
            </p>
          )}
        </main>
        <PaneResizer
          label="Width of the selection"
          orientation="vertical"
          min={260}
          max={Math.max(260, innerWidth - 400)}
          perPixel={() => -1}
          {...detail}
        />
        <Inspector release={selectedRelease} track={selectedTrack?.id ?? null} playlist={playlist} width={detail.value} split={split} />
        <div className="pointer-events-none absolute inset-x-0 bottom-0 z-3 h-24 bg-fade" />
      </div>
      <PlayBar />
      <RefusedToast />
    </>
  );
}
