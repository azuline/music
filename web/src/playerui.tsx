// The controls of the player that the desktop and the phone layouts share.

import { Button, Group } from "react-aria-components";
import { artistLine, formatDuration, releaseCover } from "./model";
import { player, useCurrentTrack, usePlayer, usePlayerTime } from "./player";
import { useUnit } from "./store";
import { Cover, cx, focusRing, Icon, type IconName, LevelSlider } from "./ui";

/** The played part of the track, which is dragged, or moved with the arrow keys, to seek. */
export function SeekBar({ variant, className }: { variant: "bar" | "mini" | "big"; className?: string }) {
  const time = usePlayerTime();
  return (
    <LevelSlider
      label="Position in track"
      variant={variant}
      value={time}
      max={player.duration}
      onChange={(seconds) => player.seek(seconds)}
      format={{ style: "unit", unit: "second", unitDisplay: "long" }}
      className={className}
    />
  );
}

export function Elapsed() {
  return <>{formatDuration(usePlayerTime())}</>;
}

export function Duration() {
  // The duration is known once the track loads, which moves the time.
  usePlayerTime();
  return <>{formatDuration(player.duration)}</>;
}

/** The playing track: its cover, its title, and its artists. */
export function NowPlaying() {
  const id = useCurrentTrack();
  const track = useUnit("track", id);
  const release = useUnit("release", track?.release);
  return (
    <div className="flex min-w-0 flex-1 items-center gap-2.5 text-left phone:gap-3">
      <Cover src={releaseCover(release, 64)} className="size-10 rounded-lg phone:size-9" />
      <div className="min-w-0">
        <p className="truncate text-base font-semibold">{track?.title ?? "Nothing is playing"}</p>
        <p className="truncate text-xs text-dim phone:font-medium phone:text-soft">{track ? artistLine(track.artists) : ""}</p>
      </div>
    </div>
  );
}

const TRANSPORT = {
  // The play bar of the desktop.
  bar: { side: "size-8.5 data-hovered:bg-selected", middle: "size-10.5 bg-black data-hovered:bg-neutral-900", sideIcon: "size-4.5", middleIcon: "size-5" },
  // The dock of the phone.
  mini: { side: "size-11", middle: "size-11", sideIcon: "size-4.5", middleIcon: "size-4.5" },
  // The player of the phone.
  big: { side: "size-15.5 bg-black", middle: "size-22.5 bg-black", sideIcon: "size-7.5", middleIcon: "size-11" },
} as const;

type TransportSize = keyof typeof TRANSPORT;

const TRANSPORT_BUTTON = "grid shrink-0 cursor-default place-items-center rounded-full transition-[background-color,scale] duration-150 ease-out data-pressed:scale-[0.92] data-pressed:bg-neutral-800 data-pressed:duration-75";

export function PlayButton({ size }: { size: TransportSize }) {
  const playing = usePlayer((state) => state.playing);
  const styles = TRANSPORT[size];
  return (
    <Button aria-label={playing ? "Pause" : "Play"} onPress={() => player.toggle()} className={cx(TRANSPORT_BUTTON, focusRing, styles.middle)}>
      <Icon name={playing ? "pause" : "play"} className={styles.middleIcon} />
    </Button>
  );
}

function SkipButton({ size, label, icon, onPress }: { size: TransportSize; label: string; icon: IconName; onPress: () => void }) {
  const styles = TRANSPORT[size];
  return (
    <Button aria-label={label} onPress={onPress} className={cx(TRANSPORT_BUTTON, focusRing, styles.side)}>
      <Icon name={icon} className={styles.sideIcon} />
    </Button>
  );
}

/** The previous track, play or pause, and the next track. */
export function Transport({ size, className }: { size: TransportSize; className?: string }) {
  return (
    <Group aria-label="Playback" className={cx("flex items-center gap-1", className)}>
      <SkipButton size={size} label="Previous" icon="previous" onPress={() => player.previous()} />
      <PlayButton size={size} />
      <SkipButton size={size} label="Next" icon="next" onPress={() => player.next()} />
    </Group>
  );
}
