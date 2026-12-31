// The controls of the player that the desktop and the phone layouts share.

import { Button, Group } from "react-aria-components";
import { artistLine, formatDuration, releaseCover } from "./model";
import { player, useCurrentTrack, usePlayer, usePlayerTime } from "./player";
import { useUnit } from "./store";
import { Cover, cx, focusRing, Icon, type IconName, LevelSlider } from "./ui";

/** The played part of the track, which is dragged, or moved with the arrow keys, to seek. */
export function SeekBar({ className }: { className?: string }) {
  const time = usePlayerTime();
  return (
    <LevelSlider
      label="Position in track"
      variant="groove"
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

/** The playing track: its cover, its title, and its artists. On the phone, its release too, on lines as small as those of its lists. */
export function NowPlaying() {
  const id = useCurrentTrack();
  const track = useUnit("track", id);
  const release = useUnit("release", track?.release);
  return (
    <div className="flex min-w-0 flex-1 items-center gap-2.5 text-left">
      {/* The small size of a cover is 64 pixels wide, which is too few of them on a dense display. */}
      <Cover src={releaseCover(release, 512)} className="size-10 rounded-lg phone:size-8 phone:rounded-[10px]" />
      <div className="min-w-0 phone:flex phone:flex-col phone:gap-px">
        <p className="truncate font-medium phone:text-3xs phone:font-normal">{track?.title ?? "Nothing is playing"}</p>
        <p className="truncate text-2xs text-dim phone:text-4xs phone:font-medium phone:text-white/90">
          {track ? artistLine(track.artists) : ""}
          {release && <span className="hidden phone:inline"> - {release.title}</span>}
        </p>
      </div>
    </div>
  );
}

const TRANSPORT = {
  // The play bar of the desktop.
  bar: { side: "size-8 bg-black data-hovered:bg-neutral-900", middle: "size-10.5 bg-black data-hovered:bg-neutral-900", sideIcon: "size-5", middleIcon: "size-5.5" },
  // The dock of the phone.
  mini: { side: "size-11", middle: "size-11", sideIcon: "size-5", middleIcon: "size-5" },
  // The player of the phone: black discs that grow towards the middle one.
  big: { side: "size-[55.7px] bg-black", middle: "size-[77px] bg-black", sideIcon: "size-[37px]", middleIcon: "size-10" },
} as const;

/** The discs at the two ends of the player of the phone, which jump in the track. */
const JUMP = { side: "size-[42px] bg-black", sideIcon: "size-6" };
const JUMP_SECONDS = 10;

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

function SkipButton({ styles, label, icon, onPress }: { styles: { side: string; sideIcon: string }; label: string; icon: IconName; onPress: () => void }) {
  return (
    <Button aria-label={label} onPress={onPress} className={cx(TRANSPORT_BUTTON, focusRing, styles.side)}>
      <Icon name={icon} className={styles.sideIcon} />
    </Button>
  );
}

/** The previous track, play or pause, and the next track. The player of the phone has a jump back and a jump ahead in the track around them. */
export function Transport({ size, className }: { size: TransportSize; className?: string }) {
  const styles = TRANSPORT[size];
  const jump = (seconds: number) => player.seek(Math.min(Math.max(player.time + seconds, 0), player.duration));
  return (
    <Group aria-label="Playback" className={cx("flex items-center", size === "big" ? "gap-0.5" : "gap-1", className)}>
      {size === "big" && <SkipButton styles={JUMP} label={`Back ${JUMP_SECONDS} seconds`} icon="back" onPress={() => jump(-JUMP_SECONDS)} />}
      <SkipButton styles={styles} label="Previous" icon="previous" onPress={() => player.previous()} />
      <PlayButton size={size} />
      <SkipButton styles={styles} label="Next" icon="next" onPress={() => player.next()} />
      {size === "big" && <SkipButton styles={JUMP} label={`Forward ${JUMP_SECONDS} seconds`} icon="forward" onPress={() => jump(JUMP_SECONDS)} />}
    </Group>
  );
}
