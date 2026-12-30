// The phone layout, after Poweramp: one screen at a time, from the library down to a release, with
// the dock (the playing track and the tabs) floating over it, and the player a screen of its own.

import { type ReactNode, useMemo, useState } from "react";
import {
  actions,
  Cover,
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
import { Changes, RefusedToast } from "./desktop";
import { FACETED, filterReleases, filterTracks, sortValues, useSortedViews, useViewData } from "./library";
import { artistLine, formatDuration, plural, playlistCover, releaseCover, tracksOf, yearOf } from "./model";
import { player, useCurrentTrack, usePlayer } from "./player";
import { Elapsed, NowPlaying, PlayButton, Remaining, SeekBar } from "./playerui";
import { useOutbox, useStatus, useUnit, useUnits } from "./store";
import type { Entity, Release, Track } from "./types";

const ICONS: Record<Entity, "disc" | "note" | "person" | "tag" | "list" | "library"> = {
  release: "disc",
  track: "note",
  artist: "person",
  genre: "tag",
  descriptor: "tag",
  label: "tag",
  collage: "library",
  playlist: "list",
};

function Up({ label, onClick }: { label: string; onClick: () => void }) {
  return (
    <button className="up" onClick={onClick}>
      <Icon name="left" />
      {label}
    </button>
  );
}

function ReleaseRow({ release, style, state, onClick, onMenu }: { release: Release; style: React.CSSProperties; state: string; onClick: () => void; onMenu: (event: React.MouseEvent) => void }) {
  return (
    <div className={`mr ${state}`} style={style} onClick={onClick} onContextMenu={onMenu}>
      <Cover src={releaseCover(release, 64)} />
      <div className="tx">
        <p>{release.title}</p>
        <p>{artistLine(release.artists)}</p>
      </div>
      <div className="en">
        {release.favorite && (
          <b>
            <Icon name="heart" />
          </b>
        )}
        <div>{yearOf(release)}</div>
      </div>
    </div>
  );
}

function TrackRow({ track, style, number, sub, onClick, onMenu }: { track: Track; style?: React.CSSProperties; number?: string; sub?: string | undefined; onClick: () => void; onMenu: (event: React.MouseEvent) => void }) {
  const current = useCurrentTrack();
  return (
    <div className={`mr al ${track.id === current ? "now" : ""}`} style={style} onClick={onClick} onContextMenu={onMenu}>
      {number !== undefined && <span className="no">{number}</span>}
      <div className="tx">
        <p>{track.title}</p>
        {sub && <p>{sub}</p>}
      </div>
      <div className="en">{formatDuration(track.duration)}</div>
      <button
        className="gr"
        aria-label="More"
        onClick={(event) => {
          event.stopPropagation();
          onMenu(event);
        }}
      >
        <Icon name="more" />
      </button>
    </div>
  );
}

/** The screen of one release: its cover, its actions, and its tracks. */
function ReleaseScreen({ id, back, collage }: { id: string; back: string; collage: string | undefined }) {
  const release = useUnit("release", id);
  const allTracks = useUnits("track");
  const tracks = useMemo(() => tracksOf(allTracks, id), [allTracks, id]);
  const [, setUrl] = useUrl();
  if (!release) {
    return (
      <section className="scr">
        <div className="hd">
          <Up label={back} onClick={() => setUrl({ selected: null })} />
          <p className="empty">This release is no longer in the library.</p>
        </div>
      </section>
    );
  }
  const ids = tracks.map((t) => t.id);
  const play = (index: number) => player.play(ids, index, release.title);
  return (
    <section className="scr" key={id}>
      <div className="hd">
        <Up label={back} onClick={() => setUrl({ selected: null })} />
        <div className="hr al">
          <Cover src={releaseCover(release, 512)} />
          <div>
            <h1>{release.title}</h1>
            <p>{artistLine(release.artists)}</p>
            <p>{[yearOf(release), release.type, plural(tracks.length, "track")].filter(Boolean).join(" · ")}</p>
          </div>
        </div>
        <div className="hb">
          <button className="pb on" onClick={() => play(0)}>
            <Icon name="play" /> Play
          </button>
          <button
            className="pb rd"
            aria-label="Shuffle"
            onClick={() => {
              player.setShuffle(true);
              play(Math.floor(Math.random() * ids.length));
            }}
          >
            <Icon name="shuffle" />
          </button>
          <span className="sp" />
          <button
            className={`pb rd ${release.favorite ? "on" : ""}`}
            aria-label="Favorite"
            aria-pressed={release.favorite}
            onClick={() => actions.setFavorite(id, !release.favorite)}
          >
            <Icon name="heart" />
          </button>
          <button className={`pb ${release.new ? "on" : ""}`} aria-pressed={release.new} onClick={() => actions.setNew(id, !release.new)}>
            New
          </button>
          <button className="pb" aria-label="Rating" onClick={() => void rate(id)}>
            {release.rating ?? "–"}
          </button>
          <button className="pb rd" aria-label="More" onClick={(event) => openMenuAt(event.currentTarget, releaseMenu(id, { collage }))}>
            <Icon name="more" />
          </button>
        </div>
      </div>
      <div className="rows">
        {tracks.map((track, index) => (
          <TrackRow
            key={track.id}
            track={track}
            number={track.tracknumber}
            sub={artistLine(track.artists) === artistLine(release.artists) ? undefined : artistLine(track.artists)}
            onClick={() => play(index)}
            onMenu={(event) => openMenu(event, trackMenu(track.id, {}))}
          />
        ))}
      </div>
      <div className="fl">
        {(
          [
            ["Genres", release.genres.join(", ")],
            ["Descriptors", release.descriptors.join(", ")],
            ["Labels", release.labels.join(", ")],
            ["Released", release.releasedate],
            ["Added", release.added_at.slice(0, 10)],
          ] as const
        )
          .filter(([, value]) => value)
          .map(([key, value]) => (
            <div key={key}>
              <span className="k">{key}</span>
              <span>{value}</span>
            </div>
          ))}
      </div>
      <div className="pad" />
    </section>
  );
}

/** A screen with a list: the header scrolls away with the rows. */
function ListScreen<T>(props: { header: ReactNode; rows: T[]; rowHeight: number; render: (row: T, index: number, style: React.CSSProperties) => ReactNode; empty: string }) {
  return (
    <VirtualList
      className="scr"
      rows={props.rows}
      rowHeight={props.rowHeight}
      header={<div className="hd">{props.header}</div>}
      headerHeight={110}
      footer={
        <>
          {!props.rows.length && <p className="empty">{props.empty}</p>}
          <div className="pad" />
        </>
      }
      render={(row, index, position) => props.render(row, index, { position: "absolute", left: 0, right: 0, ...position })}
    />
  );
}

function Screens() {
  const [url, setUrl] = useUrl();
  const views = useSortedViews();
  const data = useViewData(url.view, url.facet);
  const releases = useUnits("release");
  const tracks = useUnits("track");
  const outbox = useOutbox();
  const states = useMemo(() => writeStates(outbox), [outbox]);
  const query = foldQuery(url.query);
  const entity = data.view?.entity;

  const searching = url.search;
  const releaseRows = useMemo(() => {
    if (searching) return query ? filterReleases([...releases.values()], query, ["title"]).slice(0, 200) : [];
    return data.releases ? filterReleases(data.releases, query, data.ordered ? [] : ["-added_at"]) : null;
  }, [searching, data.releases, data.ordered, query, releases]);
  const trackRows = useMemo(() => {
    if (searching) return query ? filterTracks([...tracks.values()], query, ["title"], releases).slice(0, 200) : [];
    return data.tracks ? filterTracks(data.tracks, query, data.ordered ? [] : ["title"], releases) : null;
  }, [searching, data.tracks, data.ordered, query, tracks, releases]);
  const values = useMemo(() => (data.values ? sortValues(data.values, url.facet === null ? query : "") : null), [data.values, url.facet, query]);

  const field = (placeholder: string) => (
    <div className="sf">
      <input
        type="search"
        placeholder={placeholder}
        aria-label={placeholder}
        value={url.query}
        onChange={(event) => setUrl({ query: event.target.value }, { replace: true })}
      />
      {url.query && (
        <button aria-label="Clear" onClick={() => setUrl({ query: "" }, { replace: true })}>
          <Icon name="close" />
        </button>
      )}
    </div>
  );
  const collage = entity === "collage" ? (url.facet ?? undefined) : undefined;
  const playlist = entity === "playlist" ? (url.facet ?? undefined) : undefined;
  const releaseRow = (release: Release, _: number, style: React.CSSProperties) => (
    <ReleaseRow
      key={release.id}
      release={release}
      style={style}
      state={states.get(release.id) ?? ""}
      onClick={() => setUrl({ selected: release.id })}
      onMenu={(event) => openMenu(event, releaseMenu(release.id, { collage }))}
    />
  );
  const trackRow = (rows: Track[], source: string) => (track: Track, index: number, style: React.CSSProperties) => (
    <TrackRow
      key={track.id}
      track={track}
      style={style}
      sub={`${artistLine(track.artists)} · ${releases.get(track.release)?.title ?? ""}`}
      onClick={() => player.play(rows.map((t) => t.id), index, source)}
      onMenu={(event) => openMenu(event, trackMenu(track.id, { playlist }))}
    />
  );

  // A release, from a list or from the search.
  if (url.selected !== null && releases.has(url.selected)) {
    return <ReleaseScreen id={url.selected} back={searching ? "Search" : (url.facet ?? data.view?.name ?? "Library")} collage={collage} />;
  }
  // The library: the views.
  if (!searching && url.view === null) {
    return (
      <section className="scr" key="library">
        <div className="hd root">
          <h1>Library</h1>
        </div>
        <div className="rows">
          {views.map((view) => (
            <div key={view.name} className="mr mi" onClick={() => setUrl({ view: view.name })}>
              <span className="ic">
                <Icon name={ICONS[view.entity]} />
              </span>
              <div className="tx">
                <p>{view.name}</p>
              </div>
            </div>
          ))}
        </div>
        <div className="pad" />
      </section>
    );
  }
  if (searching) {
    const rows: (Release | Track)[] = [...(releaseRows ?? []), ...(trackRows ?? [])];
    return (
      <ListScreen
        key="search"
        header={
          <>
            <h1>Search</h1>
            <div className="h-[10px]" />
            {field("Releases and tracks")}
          </>
        }
        rows={rows}
        rowHeight={46}
        empty={query ? "Nothing matches." : "Type to search the library."}
        render={(row, index, style) =>
          "release" in row ? trackRow(trackRows ?? [], "Search")(row, index - (releaseRows?.length ?? 0), style) : releaseRow(row, index, style)
        }
      />
    );
  }
  const faceted = entity !== undefined && FACETED.includes(entity);
  const list = entity === "collage" || entity === "playlist" ? entity : null;
  // The values of a view: its artists, its genres, its collages.
  if (faceted && url.facet === null) {
    return (
      <ListScreen
        key={`values ${url.view}`}
        header={
          <>
            <div className="hb">
              <Up label="Library" onClick={() => setUrl({ view: null })} />
              <span className="sp" />
              {list && (
                <button
                  className="pb rd"
                  aria-label={`New ${list}`}
                  onClick={() => void (list === "collage" ? newCollage() : newPlaylist())}
                >
                  <Icon name="plus" />
                </button>
              )}
            </div>
            <div className="h-[8px]" />
            {field(data.view?.name ?? "")}
          </>
        }
        rows={values ?? []}
        rowHeight={42}
        empty="There is nothing here."
        render={({ value, count }, _, style) => (
          <div
            key={value}
            className={`mr va ${states.get(value) ?? ""}`}
            style={style}
            onClick={() => setUrl({ facet: value, query: "" })}
            onContextMenu={(event) => list && openMenu(event, listMenu(list, value, () => {}))}
          >
            <div className="tx">
              <p>{value}</p>
            </div>
            <div className="en">{count}</div>
          </div>
        )}
      />
    );
  }
  const title = url.facet ?? data.view?.name ?? "";
  const header = (
    <>
      <div className="hb">
        <Up
          label={faceted ? (data.view?.name ?? "") : "Library"}
          onClick={() => (faceted ? setUrl({ facet: null, query: "" }) : setUrl({ view: null }))}
        />
        <span className="sp" />
        {list && url.facet !== null && (
          <button
            className="pb rd"
            aria-label="Actions"
            onClick={(event) => openMenuAt(event.currentTarget, listMenu(list, url.facet ?? "", (name) => setUrl({ facet: name })))}
          >
            <Icon name="more" />
          </button>
        )}
      </div>
      <div className="h-[8px]" />
      {field(title)}
    </>
  );
  if (trackRows) {
    return (
      <ListScreen
        key={`tracks ${url.view} ${url.facet}`}
        header={header}
        rows={trackRows}
        rowHeight={46}
        empty={query ? "Nothing matches." : "There are no tracks here."}
        render={trackRow(trackRows, title)}
      />
    );
  }
  return (
    <ListScreen
      key={`releases ${url.view} ${url.facet}`}
      header={header}
      rows={releaseRows ?? []}
      rowHeight={46}
      empty={query ? "Nothing matches." : "There are no releases here."}
      render={releaseRow}
    />
  );
}

/** The player, as a screen. */
function PlayerScreen({ close }: { close: () => void }) {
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
    <section className="ps" aria-label="Player">
      <div className="stage">
        <div className="art">
          <Cover src={cover} />
        </div>
        {release && (
          <div className="ov">
            <button
              className={`pl ${release.favorite ? "on" : ""}`}
              aria-label="Favorite"
              aria-pressed={release.favorite}
              onClick={() => actions.setFavorite(release.id, !release.favorite)}
            >
              <Icon name="heart" />
            </button>
            <button className="pl num" aria-label="Rating" onClick={() => void rate(release.id)}>
              {release.rating ?? "–"}
            </button>
            <button className="pl rd" aria-label="Close the player" onClick={close}>
              <Icon name="right" />
            </button>
          </div>
        )}
      </div>
      <div className="tt">
        <button
          className="t1"
          onClick={() => {
            if (!release) return;
            close();
            setUrl({ selected: release.id });
          }}
        >
          {track?.title ?? "Nothing is playing"}
        </button>
        <span className="t2 px-[8px]">{track ? `${artistLine(track.artists)} · ${release?.title ?? ""}` : ""}</span>
      </div>
      <div className="mid">
        {release && (
          <button className={`pl ${release.new ? "on" : ""}`} aria-pressed={release.new} onClick={() => actions.setNew(release.id, !release.new)}>
            New
          </button>
        )}
        {track && (
          <button className="pl" aria-label="Add to playlist" onClick={(event) => openMenuAt(event.currentTarget, trackMenu(track.id, {}))}>
            <Icon name="plus" />
          </button>
        )}
        <span />
        <button className={`pl ${repeat ? "on" : ""}`} aria-label="Repeat" aria-pressed={repeat} onClick={() => player.setRepeat(!repeat)}>
          <Icon name="repeat" />
        </button>
        <button className={`pl ${shuffle ? "on" : ""}`} aria-label="Shuffle" aria-pressed={shuffle} onClick={() => player.setShuffle(!shuffle)}>
          <Icon name="shuffle" />
        </button>
      </div>
      <div className="ctl">
        <button className="c1" aria-label="Previous" onClick={() => player.previous()}>
          <Icon name="previous" />
        </button>
        <PlayButton className="c2" />
        <button className="c1" aria-label="Next" onClick={() => player.next()}>
          <Icon name="next" />
        </button>
      </div>
      <SeekBar className="big" />
      <div className="tms">
        <span>
          <Elapsed />
        </span>
        <span className="from">{source}</span>
        <span>
          <Remaining />
        </span>
      </div>
    </section>
  );
}

export function Phone() {
  const [url, setUrl] = useUrl();
  const [open, setOpen] = useState<"player" | "changes" | null>(null);
  const outbox = useOutbox();
  const status = useStatus();
  const current = useCurrentTrack();
  const failed = outbox.some((entry) => entry.error !== null);
  const tab = (to: () => void) => () => {
    setOpen(null);
    to();
  };
  return (
    <div id="m" className={open === "player" ? "pon" : ""}>
      <div className="scrs">
        <Screens />
      </div>
      {open === "player" && <PlayerScreen close={() => setOpen(null)} />}
      <div className="fade" />
      {open === "changes" && (
        <>
          <div className="scrim top" onClick={() => setOpen(null)} />
          <Changes className="mpop" style={{ bottom: 140 }} close={() => setOpen(null)} />
        </>
      )}
      <RefusedToast className="mt" />
      <div className="dock">
        {current && (
          <div className="mini">
            <div className="mrow" role="button" tabIndex={0} aria-label="Open player" onClick={() => setOpen("player")}>
              <NowPlaying size={64} />
              <PlayButton />
            </div>
            <SeekBar />
          </div>
        )}
        <div className="tabs">
          <button
            aria-label="Library"
            className={!open && !url.search ? "on" : ""}
            onClick={tab(() => setUrl({ view: null, search: false, selected: null, facet: null, query: "" }))}
          >
            <Icon name="library" />
          </button>
          <button aria-label="Changes" className={open === "changes" ? "on" : ""} onClick={() => setOpen(open === "changes" ? null : "changes")}>
            <Icon name="sync" />
            {outbox.length > 0 ? <em className={failed ? "f" : ""}>{outbox.length}</em> : status.connection === "offline" ? <em>!</em> : null}
          </button>
          <button
            aria-label="Search"
            className={!open && url.search ? "on" : ""}
            onClick={tab(() => setUrl({ view: null, search: true, selected: null, facet: null, query: "" }))}
          >
            <Icon name="search" />
          </button>
        </div>
      </div>
    </div>
  );
}
