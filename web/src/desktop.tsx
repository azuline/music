// The desktop layout: the views, the table of the open view, and the selection, as three connected
// panes. The play bar floats over them.

import { memo, type ReactNode, useEffect, useMemo, useRef, useState } from "react";
import {
  actions,
  Cover,
  deleteRelease,
  foldQuery,
  Icon,
  listMenu,
  newCollage,
  newPlaylist,
  openMenu,
  openMenuAt,
  rate,
  releaseMenu,
  trackMenu,
  useUrl,
  VirtualList,
  writeStates,
} from "./common";
import { FACETED, filterReleases, filterTracks, sortValues, useSortedViews, useViewData } from "./library";
import { artistLine, formatDuration, plural, releaseCover, tracksOf, yearOf } from "./model";
import { player, useCurrentTrack, usePlayer } from "./player";
import { Elapsed, NowPlaying, PlayButton, Remaining, SeekBar } from "./playerui";
import { useOutbox, useStatus, useUnit, useUnits } from "./store";
import { sync } from "./sync";
import type { OutboxEntry, Release, TableSettings, Track } from "./types";

const ROW = 22;

// Tables.

interface Column<T> {
  id: string;
  label: string;
  /** The width in pixels. The column without one takes the space that is left. */
  width?: number;
  right?: boolean;
  render: (row: T, index: number) => ReactNode;
}

interface TableProps<T> {
  /** The kind of table, which its settings in `[web.ui.tables]` are under. */
  kind: string;
  columns: Column<T>[];
  /** The columns that are shown when none are configured. */
  defaults: string[];
  /** The columns that are shown on top of the configured ones. */
  auto?: string[];
  rows: T[];
  rowId: (row: T) => string;
  selected: string | null;
  onSelect: (row: T) => void;
  onActivate: (row: T, index: number) => void;
  onMenu?: (event: React.MouseEvent, row: T, index: number) => void;
  rowClass?: (row: T) => string;
  sort: readonly string[];
  onSort?: (sort: string[]) => void;
  id: string;
  label: string;
  empty?: ReactNode;
}

const NO_SETTINGS: TableSettings = { columns: null, auto_columns: null, widths: {}, sort: null };

function useTableSettings(kind: string): TableSettings {
  return useUnit("ui", "ui")?.tables[kind] ?? NO_SETTINGS;
}

function Table<T>(props: TableProps<T>) {
  const { kind, rows, rowId, selected } = props;
  const settings = useTableSettings(kind);
  const [dragged, setDragged] = useState<Record<string, number> | null>(null);
  const widths = dragged ?? settings.widths;
  const columns = useMemo(() => {
    const ids = [...(settings.columns ?? props.defaults)];
    for (const id of settings.auto_columns ?? props.auto ?? []) {
      // The columns that appear on their own go before the last column.
      if (!ids.includes(id)) ids.splice(Math.max(ids.length - 1, 0), 0, id);
    }
    return ids.flatMap((id) => props.columns.filter((column) => column.id === id));
  }, [settings.columns, settings.auto_columns, props.defaults, props.auto, props.columns]);
  const flexible = columns.some((column) => column.width === undefined && widths[column.id] === undefined);
  const template = columns
    .map((column, i) => {
      const width = widths[column.id] ?? column.width;
      if (width !== undefined && (flexible || i < columns.length - 1)) return `${width}px`;
      return "minmax(80px,1fr)";
    })
    .join(" ");
  const style = { "--g": `3px ${template}`, "--mw": "0" } as React.CSSProperties;
  const index = selected === null ? -1 : rows.findIndex((row) => rowId(row) === selected);

  const resize = (event: React.PointerEvent, column: Column<T>) => {
    event.preventDefault();
    event.stopPropagation();
    const cell = event.currentTarget.parentElement;
    if (!cell) return;
    const start = event.clientX;
    const from = cell.getBoundingClientRect().width;
    let next = { ...settings.widths };
    const move = (e: PointerEvent) => {
      next = { ...settings.widths, [column.id]: Math.max(30, Math.round(from + e.clientX - start)) };
      setDragged(next);
    };
    const up = () => {
      removeEventListener("pointermove", move);
      removeEventListener("pointerup", up);
      actions.setUi(`tables.${kind}.widths`, next);
      setDragged(null);
    };
    addEventListener("pointermove", move);
    addEventListener("pointerup", up);
  };

  const columnMenu = (event: React.MouseEvent) =>
    openMenu(event, [
      { heading: "Columns" },
      ...props.columns
        .filter((column) => column.label)
        .map((column) => {
          const shown = columns.includes(column);
          return {
            label: column.label,
            hint: shown ? "✓" : "",
            action: () => {
              const ids = columns.map((c) => c.id);
              const next = shown ? ids.filter((id) => id !== column.id) : [...ids, column.id];
              actions.setUi(`tables.${kind}.columns`, next);
              // The column is now one that the user chose, so it no longer appears on its own.
              actions.setUi(`tables.${kind}.auto_columns`, []);
            },
          };
        }),
      "separator",
      { label: "Reset the columns", action: () => {
        actions.setUi(`tables.${kind}.columns`, null);
        actions.setUi(`tables.${kind}.auto_columns`, null);
        actions.setUi(`tables.${kind}.widths`, null);
      } },
    ]);

  const header = (
    <div className="row head" onContextMenu={columnMenu}>
      <span />
      {columns.map((column) => {
        const direction = props.sort[0] === column.id ? " ↑" : props.sort[0] === `-${column.id}` ? " ↓" : "";
        return (
          <div
            key={column.id}
            className={`hc${column.right ? " r" : ""}${direction ? " on" : ""}`}
            onClick={() => props.onSort?.([props.sort[0] === column.id ? `-${column.id}` : column.id])}
          >
            <span>
              {column.label}
              {direction}
            </span>
            <i className="rz R" onPointerDown={(event) => resize(event, column)} onClick={(e) => e.stopPropagation()} />
          </div>
        );
      })}
    </div>
  );

  const move = (event: React.KeyboardEvent) => {
    const to =
      event.key === "ArrowDown"
        ? Math.min(index + 1, rows.length - 1)
        : event.key === "ArrowUp"
          ? Math.max(index - 1, 0)
          : event.key === "Home"
            ? 0
            : event.key === "End"
              ? rows.length - 1
              : -1;
    const row = rows[to];
    if (row !== undefined) {
      event.preventDefault();
      props.onSelect(row);
    } else if (event.key === "Enter" && rows[index] !== undefined) {
      props.onActivate(rows[index], index);
    }
  };

  return (
    <div style={style} className="contents">
      <VirtualList
        id={props.id}
        className="tb"
        label={props.label}
        rows={rows}
        rowHeight={ROW}
        header={header}
        headerHeight={ROW}
        footer={rows.length ? null : props.empty}
        reveal={index}
        onKeyDown={move}
        render={(row, i, position) => {
          const id = rowId(row);
          return (
            <div
              key={id}
              role="option"
              tabIndex={-1}
              aria-selected={id === selected}
              className={`row ${id === selected ? "sel" : ""} ${props.rowClass?.(row) ?? ""}`}
              style={position}
              onClick={() => props.onSelect(row)}
              onDoubleClick={() => props.onActivate(row, i)}
              onContextMenu={(event) => {
                props.onSelect(row);
                props.onMenu?.(event, row, i);
              }}
            >
              <span className="bar" />
              {columns.map((column) => (
                <span key={column.id} className={column.right ? "r" : ""}>
                  {column.render(row, i)}
                </span>
              ))}
            </div>
          );
        }}
      />
    </div>
  );
}

const Heart = memo(function Heart({ id, on }: { id: string; on: boolean }) {
  return (
    <button
      className={`ht${on ? " on" : ""}`}
      aria-label={on ? "Unfavorite" : "Favorite"}
      aria-pressed={on}
      onClick={(event) => {
        event.stopPropagation();
        actions.setFavorite(id, !on);
      }}
    >
      <Icon name="heart" />
    </button>
  );
});

const RELEASE_COLUMNS: Column<Release>[] = [
  { id: "cover", label: "", width: 18, render: (r) => <Cover src={releaseCover(r, 64)} /> },
  { id: "title", label: "Title", render: (r) => <span className={`ti${r.new ? " new" : ""}`}>{r.title}</span> },
  { id: "artists", label: "Artist", width: 200, render: (r) => artistLine(r.artists) },
  { id: "year", label: "Year", width: 44, right: true, render: (r) => <span className="d">{yearOf(r)}</span> },
  { id: "type", label: "Type", width: 80, render: (r) => <span className="d">{r.type}</span> },
  { id: "genres", label: "Genres", width: 180, render: (r) => <span className="d">{r.genres.join(", ")}</span> },
  { id: "labels", label: "Labels", width: 140, render: (r) => <span className="d">{r.labels.join(", ")}</span> },
  { id: "added_at", label: "Added", width: 86, render: (r) => <span className="d">{r.added_at.slice(0, 10)}</span> },
  { id: "rating", label: "Rating", width: 48, right: true, render: (r) => r.rating ?? "" },
  { id: "favorite", label: "Favorite", width: 22, render: (r) => <Heart id={r.id} on={r.favorite} /> },
];
const RELEASE_DEFAULTS = ["cover", "title", "artists", "year", "genres", "rating", "favorite"];
const TRACK_DEFAULTS = ["position", "title", "duration"];

function useTrackColumns(tracks: Track[]): { columns: Column<Track>[]; auto: string[] } {
  const releases = useUnits("release");
  const current = useCurrentTrack();
  return useMemo(() => {
    const columns: Column<Track>[] = [
      {
        id: "position",
        label: "#",
        width: 34,
        right: true,
        render: (t) => <span className="d">{t.tracknumber}</span>,
      },
      {
        id: "title",
        label: "Title",
        render: (t) => (
          <span className="ti">
            {t.id === current && <i className="now" />}
            {t.title}
          </span>
        ),
      },
      { id: "artists", label: "Artist", width: 150, render: (t) => artistLine(t.artists) },
      { id: "album", label: "Album", width: 160, render: (t) => <span className="d">{releases.get(t.release)?.title}</span> },
      { id: "duration", label: "Time", width: 44, right: true, render: (t) => <span className="d">{formatDuration(t.duration)}</span> },
    ];
    // The artist is shown when a track is not by the artists of its release, and the album when
    // the tracks are of more than one release.
    const auto: string[] = [];
    if (tracks.some((t) => artistLine(t.artists) !== artistLine(releases.get(t.release)?.artists ?? {}))) {
      auto.push("artists");
    }
    if (new Set(tracks.map((t) => t.release)).size > 1) auto.push("album");
    return { columns, auto };
  }, [tracks, releases, current]);
}

// The panes.

function useDrag(
  key: "sidebar_width" | "detail_width" | "detail_split",
  measure: (event: PointerEvent) => number,
): [number | null, (event: React.PointerEvent) => void] {
  const [dragged, setDragged] = useState<number | null>(null);
  const start = (event: React.PointerEvent) => {
    event.preventDefault();
    let value: number | null = null;
    const move = (e: PointerEvent) => setDragged((value = measure(e)));
    const up = () => {
      removeEventListener("pointermove", move);
      removeEventListener("pointerup", up);
      if (value !== null) actions.setUi(key, value);
      setDragged(null);
    };
    addEventListener("pointermove", move);
    addEventListener("pointerup", up);
  };
  return [dragged, start];
}

function Nav() {
  const views = useSortedViews();
  const [url, setUrl] = useUrl();
  return (
    <nav id="nav" aria-label="Library">
      <h2>Library</h2>
      {views.map((view) => (
        <a
          key={view.name}
          href={`/v/${encodeURIComponent(view.name)}`}
          aria-current={view.name === url.view ? "page" : undefined}
          onClick={(event) => {
            event.preventDefault();
            setUrl({ view: view.name });
          }}
        >
          <span>{view.name}</span>
        </a>
      ))}
    </nav>
  );
}

function Facet({ kind, values }: { kind: string; values: { value: string; count: number }[] }) {
  const [url, setUrl] = useUrl();
  const [query, setQuery] = useState("");
  const outbox = useOutbox();
  const states = useMemo(() => writeStates(outbox), [outbox]);
  const rows = useMemo(() => sortValues(values, foldQuery(query)), [values, query]);
  const list = kind === "collage" || kind === "playlist" ? kind : null;
  return (
    <section id="facet" aria-label="Browse values">
      <div className="fh">
        <input
          className="t"
          type="search"
          placeholder={`Filter ${kind}s`}
          aria-label={`Filter ${kind}s`}
          value={query}
          onChange={(event) => setQuery(event.target.value)}
        />
        {list && (
          <button
            className="ib"
            aria-label={`New ${list}`}
            onClick={() =>
              void (list === "collage" ? newCollage() : newPlaylist()).then((name) => name && setUrl({ facet: name }))
            }
          >
            <Icon name="plus" />
          </button>
        )}
      </div>
      <VirtualList
        className="fs"
        rows={rows}
        rowHeight={ROW}
        render={({ value, count }, _, position) => (
          <button
            key={value}
            style={{ position: "absolute", ...position }}
            className={states.get(value) ?? ""}
            aria-pressed={value === url.facet}
            onClick={() => setUrl({ facet: value })}
            onContextMenu={(event) => {
              if (list) openMenu(event, listMenu(list, value, (name) => url.facet === value && setUrl({ facet: name })));
            }}
          >
            <span className={states.get(value) === "s-f" ? "v-f" : states.get(value) === "s-p" ? "v-p" : ""}>{value}</span>
            <i>{count}</i>
          </button>
        )}
      />
    </section>
  );
}

function SyncButton() {
  const outbox = useOutbox();
  const status = useStatus();
  const [open, setOpen] = useState(false);
  const failed = outbox.filter((entry) => entry.error !== null).length;
  const pending = outbox.length - failed;
  return (
    <>
      <button
        id="sync"
        className={outbox.length ? "has" : ""}
        aria-expanded={open}
        aria-controls="changes"
        onClick={() => setOpen(!open)}
      >
        {failed > 0 && <span className="f">{failed} refused</span>}
        {pending > 0 && <span className="p">{pending} saving</span>}
        {!outbox.length && <span>{status.connection === "offline" ? "Offline" : "Saved"}</span>}
        {outbox.length > 0 && status.connection === "offline" && <span>Offline</span>}
      </button>
      {open && <Changes className="pop" id="changes" style={{ top: 44 }} close={() => setOpen(false)} />}
    </>
  );
}

/** The writes that the server has not confirmed, and the ones that it refused. */
export function Changes(props: { className: string; id?: string; style?: React.CSSProperties; close: () => void }) {
  const outbox = useOutbox();
  const status = useStatus();
  return (
    <div id={props.id} className={props.className} style={props.style} role="dialog" aria-label="Changes">
      <header>
        <h2>Changes</h2>
        <button className="ib" aria-label="Close" onClick={props.close}>
          <Icon name="close" />
        </button>
      </header>
      <p className="note">
        {status.connection === "offline"
          ? "The server cannot be reached. Changes are kept here and saved when it can."
          : outbox.length
            ? "Changes show at once, and are saved to the library in order."
            : "Every change is saved to the library."}
      </p>
      {outbox.map((entry) => (
        <ChangeRow key={entry.seq} entry={entry} />
      ))}
    </div>
  );
}

function ChangeRow({ entry }: { entry: OutboxEntry }) {
  const failed = entry.error !== null;
  return (
    <div className={`ch ${failed ? "s-f" : "s-p"}`}>
      <span className="bar" />
      <div>
        <p className="w">{entry.label}</p>
        {failed && <p className="df">{entry.error}</p>}
        <p className="st">{failed ? "Refused. The change was reverted." : "Saving"}</p>
      </div>
      {failed && (
        <div className="btns">
          <button className="btn sm" onClick={() => sync.retry(entry.seq)}>
            Apply again
          </button>
          <button className="btn sm" onClick={() => sync.dismiss(entry.seq)}>
            Dismiss
          </button>
        </div>
      )}
    </div>
  );
}

/** Says that a write was refused, when it is. */
export function RefusedToast({ id, className }: { id?: string; className?: string }) {
  const outbox = useOutbox();
  const [hidden, setHidden] = useState<number | null>(null);
  const entry = outbox.findLast((entry) => entry.error !== null);
  if (!entry || entry.seq === hidden) return null;
  return (
    <div id={id} className={className} role="status">
      <span>
        Not saved: {entry.label}. {entry.error}
      </span>
      <button className="btn sm" onClick={() => sync.retry(entry.seq)}>
        Apply again
      </button>
      <button className="btn sm" onClick={() => setHidden(entry.seq)}>
        Hide
      </button>
    </div>
  );
}

function Inspector({ release: id, track, playlist, split }: { release: string | null; track: string | null; playlist: string | undefined; split: number }) {
  const release = useUnit("release", id);
  const allTracks = useUnits("track");
  const tracks = useMemo(() => (id ? tracksOf(allTracks, id) : []), [allTracks, id]);
  const [url, setUrl] = useUrl();
  const { columns, auto } = useTrackColumns(tracks);
  const [picked, setPicked] = useState<string | null>(null);
  const body = useRef<HTMLElement>(null);
  const [dragged, startDrag] = useDrag("detail_split", (event) => {
    const box = body.current?.getBoundingClientRect();
    if (!box) return split;
    return Math.round(Math.min(0.9, Math.max(0.1, (event.clientY - box.top) / box.height)) * 100) / 100;
  });
  if (!release) {
    return (
      <aside id="insp" aria-label="Selection">
        <p className="empty">Select a release to see its tracks.</p>
      </aside>
    );
  }
  const play = (index: number) => player.play(tracks.map((t) => t.id), index, release.title);
  const duration = tracks.reduce((sum, t) => sum + t.duration, 0);
  const page = Math.min(url.page, 2);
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
          ["Type", release.type],
          ["Original", release.originaldate],
          ["Composed", release.compositiondate],
          ["Recorded", release.recordingdate],
          ["Edition", release.edition],
          ["Catalog #", release.catalognumber],
          ["Media", release.media],
          ["Discs", release.disctotal],
          ...Object.entries(release.artists).map(([role, artists]): [string, ReactNode] => [
            role,
            artists.map((a) => a.name).join(", "),
          ]),
          ["ID", <span key="id" className="path">{release.id}</span>],
        ];
  return (
    <aside id="insp" aria-label="Selection" ref={body}>
      <div id="tcard" style={{ "--split": `${(dragged ?? split) * 100}%` } as React.CSSProperties}>
        <div id="dh">
          <b>Tracks</b>
          <span className="d">
            {plural(tracks.length, "track")} · {formatDuration(duration)}
          </span>
          <button className="btn sm pri" onClick={() => play(0)}>
            <Icon name="play" /> Play
          </button>
        </div>
        <Table
          id="dt"
          label="Tracks of the selection"
          kind="tracks"
          columns={columns}
          defaults={TRACK_DEFAULTS}
          auto={auto}
          rows={tracks}
          rowId={(t) => t.id}
          selected={picked ?? track}
          onSelect={(t) => setPicked(t.id)}
          onActivate={(_, index) => play(index)}
          onMenu={(event, t, index) => openMenu(event, trackMenu(t.id, { playlist, play: () => play(index) }))}
          sort={[]}
        />
      </div>
      <i id="hs" role="separator" aria-orientation="horizontal" aria-label="Track table height" onPointerDown={startDrag} />
      <div id="meta">
        <div className="ih">
          <a href={releaseCover(release) ?? undefined} target="_blank" rel="noreferrer" aria-label="Open the cover">
            <Cover src={releaseCover(release, 512)} />
          </a>
          <div>
            <div className="pg">
              <button aria-label="Previous page" onClick={() => setUrl({ page: page === 1 ? 2 : 1 }, { replace: true })}>
                <Icon name="left" />
              </button>
              <span>{page} / 2</span>
              <button aria-label="Next page" onClick={() => setUrl({ page: page === 1 ? 2 : 1 }, { replace: true })}>
                <Icon name="right" />
              </button>
            </div>
            <h2>{release.title}</h2>
            <p className="a">{artistLine(release.artists)}</p>
            <p className="d">
              {[yearOf(release), release.type].filter(Boolean).join(" · ")}
            </p>
          </div>
        </div>
        <div className="acts">
          <button className="btn" aria-pressed={release.favorite} onClick={() => actions.setFavorite(release.id, !release.favorite)}>
            <Icon name="heart" /> Favorite
          </button>
          <button className="btn" aria-pressed={release.new} onClick={() => actions.setNew(release.id, !release.new)}>
            <span className="dot" /> New
          </button>
          <button className="btn" onClick={() => void rate(release.id)}>
            Rating <span className="d">{release.rating ?? "–"}</span>
          </button>
          <button
            className="ib"
            aria-label="More actions"
            onClick={(event) => openMenuAt(event.currentTarget, releaseMenu(release.id, {}))}
          >
            <Icon name="more" />
          </button>
        </div>
        <div className="fl">
          {fields
            .filter(([, value]) => value !== null && value !== "")
            .map(([key, value]) => (
              <div key={key}>
                <span className="k">{key}</span>
                <span>{value}</span>
              </div>
            ))}
          {page === 2 && (
            <div>
              <span className="k" />
              <button className="lk text-left" onClick={() => void deleteRelease(release.id)}>
                Move to trash…
              </button>
            </div>
          )}
        </div>
      </div>
    </aside>
  );
}

function PlayerBar() {
  const repeat = usePlayer((state) => state.repeat);
  const shuffle = usePlayer((state) => state.shuffle);
  const volume = usePlayer((state) => state.volume);
  const source = usePlayer((state) => state.source);
  return (
    <div id="player">
      <div className="np">
        <NowPlaying size={64} />
      </div>
      <div className="tr">
        <button aria-label="Previous" onClick={() => player.previous()}>
          <Icon name="previous" />
        </button>
        <PlayButton className="pp" />
        <button aria-label="Next" onClick={() => player.next()}>
          <Icon name="next" />
        </button>
      </div>
      <div className="sk">
        <span className="tm">
          <Elapsed />
        </span>
        <SeekBar />
        <span className="tm" id="t1">
          <Remaining />
        </span>
      </div>
      <div className="pr">
        <span className="from">{source}</span>
        <button className="ib" aria-label="Repeat" aria-pressed={repeat} onClick={() => player.setRepeat(!repeat)}>
          <Icon name="repeat" />
        </button>
        <button className="ib" aria-label="Shuffle" aria-pressed={shuffle} onClick={() => player.setShuffle(!shuffle)}>
          <Icon name="shuffle" />
        </button>
        <input
          type="range"
          aria-label="Volume"
          min={0}
          max={1}
          step={0.01}
          value={volume}
          onChange={(event) => player.setVolume(Number(event.target.value))}
        />
      </div>
    </div>
  );
}

export function Desktop() {
  const [url, setUrl] = useUrl();
  const views = useSortedViews();
  const ui = useUnit("ui", "ui");
  const releases = useUnits("release");
  const tracks = useUnits("track");
  const outbox = useOutbox();
  const filter = useRef<HTMLInputElement>(null);
  const data = useViewData(url.view, url.facet);
  const entity = data.view?.entity;

  // The first page is the first view.
  useEffect(() => {
    const first = views[0];
    if (url.view === null && first) setUrl({ view: first.name }, { replace: true });
  }, [url.view, views, setUrl]);
  // The slash key goes to the filter, as in the virtual filesystem's file managers.
  useEffect(() => {
    const key = (event: KeyboardEvent) => {
      const target = event.target as HTMLElement;
      if (event.key === "/" && !["INPUT", "TEXTAREA"].includes(target.tagName)) {
        event.preventDefault();
        filter.current?.focus();
      } else if (event.key === " " && !["INPUT", "TEXTAREA", "BUTTON"].includes(target.tagName)) {
        event.preventDefault();
        player.toggle();
      }
    };
    addEventListener("keydown", key);
    return () => removeEventListener("keydown", key);
  }, []);

  const [sidebar, dragSidebar] = useDrag("sidebar_width", (e) => Math.round(Math.min(400, Math.max(120, e.clientX))));
  const [detail, dragDetail] = useDrag("detail_width", (e) =>
    Math.round(Math.min(innerWidth - 400, Math.max(260, innerWidth - e.clientX))),
  );

  const table = data.tracks ? "tracks" : "releases";
  const settings = useTableSettings(table);
  const sort = useMemo(
    () => (url.sort ? url.sort.split(",") : (settings.sort ?? (data.ordered ? [] : data.tracks ? ["title"] : ["-added_at"]))),
    [url.sort, settings.sort, data.ordered, data.tracks],
  );
  const setSort = (sort: string[]) => {
    setUrl({ sort: sort.join(",") }, { replace: true });
    actions.setUi(`tables.${table}.sort`, sort);
  };
  const query = foldQuery(url.query);
  const releaseRows = useMemo(() => (data.releases ? filterReleases(data.releases, query, sort) : null), [data.releases, query, sort]);
  const trackRows = useMemo(
    () => (data.tracks ? filterTracks(data.tracks, query, sort, releases) : null),
    [data.tracks, query, sort, releases],
  );
  const trackColumns = useTrackColumns(trackRows ?? []);
  const states = useMemo(() => writeStates(outbox), [outbox]);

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

  return (
    <>
      <div
        id="app"
        style={
          {
            "--sw": `${sidebar ?? ui?.sidebar_width ?? 180}px`,
            "--dw": `${detail ?? ui?.detail_width ?? 420}px`,
          } as React.CSSProperties
        }
      >
        <Nav />
        <i className="vs" style={{ gridColumn: 2 }} role="separator" aria-orientation="vertical" aria-label="Sidebar width" onPointerDown={dragSidebar} />
        {faceted && data.values ? <Facet kind={entity} values={data.values} /> : null}
        <main>
          <div id="bar">
            <h1 id="h">{title}</h1>
            <span className="n">{count}</span>
            <input
              ref={filter}
              className="t"
              type="search"
              placeholder="Filter ( / )"
              aria-label="Filter this list"
              value={url.query}
              onChange={(event) => setUrl({ query: event.target.value }, { replace: true })}
              onKeyDown={(event) => event.key === "Escape" && event.currentTarget.blur()}
            />
            {faceted && url.facet !== null && (collage ?? playlist) !== undefined && (
              <button
                className="ib"
                aria-label="Actions"
                onClick={(event) =>
                  openMenuAt(
                    event.currentTarget,
                    listMenu(collage !== undefined ? "collage" : "playlist", url.facet ?? "", (name) => setUrl({ facet: name })),
                  )
                }
              >
                <Icon name="more" />
              </button>
            )}
            <SyncButton />
          </div>
          {releaseRows ? (
            <Table
              id="list"
              label="Releases"
              kind="releases"
              columns={RELEASE_COLUMNS}
              defaults={RELEASE_DEFAULTS}
              rows={releaseRows}
              rowId={(r) => r.id}
              selected={url.selected}
              onSelect={(r) => setUrl({ selected: r.id }, { replace: true })}
              onActivate={(r) => playRelease(r.id)}
              onMenu={(event, r) => openMenu(event, releaseMenu(r.id, { collage, play: () => playRelease(r.id) }))}
              rowClass={(r) => states.get(r.id) ?? ""}
              sort={sort}
              onSort={setSort}
              empty={<p className="empty">{query ? "Nothing matches the filter." : "There are no releases here."}</p>}
            />
          ) : trackRows ? (
            <Table
              id="list"
              label="Tracks"
              kind="tracks"
              columns={trackColumns.columns}
              defaults={TRACK_DEFAULTS}
              auto={trackColumns.auto}
              rows={trackRows}
              rowId={(t) => t.id}
              selected={url.selected}
              onSelect={(t) => setUrl({ selected: t.id }, { replace: true })}
              onActivate={(_, index) => playTracks(index)}
              onMenu={(event, t, index) => openMenu(event, trackMenu(t.id, { playlist, play: () => playTracks(index) }))}
              sort={sort}
              onSort={setSort}
              empty={<p className="empty">{query ? "Nothing matches the filter." : "There are no tracks here."}</p>}
            />
          ) : (
            <p className="empty">
              {data.view ? `Select one of the ${entity}s to see what is in it.` : "This view is not in the configuration."}
            </p>
          )}
        </main>
        <i className="vs" style={{ gridColumn: 5 }} role="separator" aria-orientation="vertical" aria-label="Final column width" onPointerDown={dragDetail} />
        <Inspector
          release={selectedRelease}
          track={selectedTrack?.id ?? null}
          playlist={playlist}
          split={ui?.detail_split ?? 0.6}
        />
      </div>
      <PlayerBar />
      <RefusedToast id="toast" />
    </>
  );
}
