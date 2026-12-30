// The controls of the player that the desktop and the phone layouts share.

import { useRef } from "react";
import { Cover, Icon } from "./common";
import { artistLine, formatDuration, releaseCover } from "./model";
import { player, useCurrentTrack, usePlayer, usePlayerTime } from "./player";
import { useUnit } from "./store";

/** A plain seek bar: the played part of the track, which is dragged to seek. */
export function SeekBar({ className = "" }: { className?: string }) {
  const time = usePlayerTime();
  const current = useCurrentTrack();
  const bar = useRef<HTMLDivElement>(null);
  const duration = player.duration;
  const seek = (event: React.PointerEvent) => {
    const box = bar.current?.getBoundingClientRect();
    if (box && box.width) player.seek(((event.clientX - box.left) / box.width) * player.duration);
  };
  return (
    <div
      ref={bar}
      className={`seek ${className}`}
      role="slider"
      tabIndex={0}
      aria-label="Position in track"
      aria-valuemin={0}
      aria-valuemax={Math.round(duration)}
      aria-valuenow={time}
      aria-valuetext={formatDuration(time)}
      onPointerDown={(event) => {
        event.currentTarget.setPointerCapture(event.pointerId);
        seek(event);
      }}
      onPointerMove={(event) => event.buttons && seek(event)}
      onClick={(event) => event.stopPropagation()}
      onKeyDown={(event) => {
        if (event.key === "ArrowRight") player.seek(player.time + 5);
        if (event.key === "ArrowLeft") player.seek(player.time - 5);
      }}
    >
      <i style={{ width: current && duration ? `${Math.min(100, (player.time / duration) * 100)}%` : 0 }} />
    </div>
  );
}

export function Elapsed() {
  return <>{formatDuration(usePlayerTime())}</>;
}

export function Remaining() {
  usePlayerTime();
  return <>{formatDuration(player.duration)}</>;
}

/** The playing track: its cover, its title, and its artists. */
export function NowPlaying({ size }: { size: 64 | 512 }) {
  const id = useCurrentTrack();
  const track = useUnit("track", id);
  const release = useUnit("release", track?.release);
  return (
    <>
      <Cover src={releaseCover(release, size)} />
      <div>
        <p>{track?.title ?? "Nothing is playing"}</p>
        <p>{track ? artistLine(track.artists) : ""}</p>
      </div>
    </>
  );
}

export function PlayButton({ className }: { className?: string }) {
  const playing = usePlayer((state) => state.playing);
  return (
    <button
      className={className}
      aria-label={playing ? "Pause" : "Play"}
      onClick={(event) => {
        event.stopPropagation();
        player.toggle();
      }}
    >
      <Icon name={playing ? "pause" : "play"} />
    </button>
  );
}
