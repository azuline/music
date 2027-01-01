// The player: one audio element, and the queue that it plays. It is apart from the library's store,
// so that the position of the playing track only renders the seek bars.

import { useSyncExternalStore } from "react";
import { artistLine, releaseCover } from "./model";
import { store } from "./store";

export interface PlayerState {
  /** The IDs of the tracks to play, in order. */
  queue: readonly string[];
  index: number;
  playing: boolean;
  repeat: boolean;
  shuffle: boolean;
  volume: number;
  /** What the queue was started from, as shown next to the controls. */
  source: string;
}

// The queue is saved apart from the rest of the state. A queue can be the whole library, so it is
// written when it changes, and not with each step of the volume.
const SAVED = "music-player";
const SAVED_QUEUE = "music-player-queue";

function read(key: string): unknown {
  try {
    return JSON.parse(localStorage.getItem(key) ?? "null");
  } catch {
    return null;
  }
}

/** Save a value, and return whether the browser kept it: the storage can be full, or forbidden. */
function write(key: string, value: unknown): boolean {
  try {
    localStorage.setItem(key, JSON.stringify(value));
    return true;
  } catch {
    return false;
  }
}

function forget(key: string): void {
  try {
    localStorage.removeItem(key);
  } catch {
    // The storage is forbidden, so nothing is saved in it.
  }
}

function sameQueue(a: readonly string[], b: readonly string[]): boolean {
  return a === b || (a.length === b.length && a.every((id, i) => id === b[i]));
}

class Player {
  private audio = new Audio();
  private listeners = new Set<() => void>();
  private timeListeners = new Set<() => void>();
  state: PlayerState = { queue: [], index: 0, playing: false, repeat: false, shuffle: false, volume: 1, source: "" };

  constructor() {
    const saved = read(SAVED) as Partial<PlayerState> | null;
    const queue = read(SAVED_QUEUE);
    if (saved && typeof saved === "object") this.state = { ...this.state, ...saved, playing: false };
    this.state.queue = Array.isArray(queue) ? (queue as string[]) : [];
    // The queue is not saved when it does not fit, and the saved index is then of no track.
    if (!this.current) this.state.index = 0;
    // What is saved is what was read, so that a later change is compared with it.
    write(SAVED, this.settings());
    window.addEventListener("storage", (event) => {
      if (event.key === SAVED_QUEUE || event.key === null) this.overwritten = true;
    });
    this.audio.preload = "auto";
    this.audio.volume = this.state.volume;
    this.audio.addEventListener("timeupdate", () => this.emitTime());
    this.audio.addEventListener("durationchange", () => this.emitTime());
    this.audio.addEventListener("ended", () => this.next(true));
    this.audio.addEventListener("play", () => this.set({ playing: true }));
    this.audio.addEventListener("pause", () => this.set({ playing: false }));
    if (this.current) this.audio.src = this.url(this.current);
    if ("mediaSession" in navigator) {
      // The system can send an action twice (a headset does), so each one sets the state that it names.
      navigator.mediaSession.setActionHandler("play", () => this.resume());
      navigator.mediaSession.setActionHandler("pause", () => this.pause());
      navigator.mediaSession.setActionHandler("previoustrack", () => this.previous());
      navigator.mediaSession.setActionHandler("nexttrack", () => this.next());
    }
    this.describeState();
    this.describe();
  }

  get current(): string | undefined {
    return this.state.queue[this.state.index];
  }

  get time(): number {
    return this.audio.currentTime;
  }

  get duration(): number {
    const track = this.current ? store.get("track", this.current) : undefined;
    return Number.isFinite(this.audio.duration) ? this.audio.duration : (track?.duration ?? 0);
  }

  private url(track: string): string {
    return `/api/tracks/${encodeURIComponent(track)}/audio`;
  }

  private set(change: Partial<PlayerState>): void {
    const before = this.state;
    this.state = { ...before, ...change };
    const saved = this.settings();
    const changed = Object.entries(saved).some(([key, value]) => before[key as keyof PlayerState] !== value);
    if (!sameQueue(this.state.queue, before.queue) || (changed && this.overwritten)) {
      // A queue that cannot be saved is forgotten, so that a reload does not start the one before it.
      if (!write(SAVED_QUEUE, this.state.queue)) forget(SAVED_QUEUE);
      this.overwritten = false;
    }
    if (changed) write(SAVED, saved);
    this.describeState();
    for (const listener of [...this.listeners]) listener();
  }

  /** Whether another tab saved its queue over the queue of this one, whose index is then not of it. */
  private overwritten = false;

  /** The state that is saved apart from the queue. */
  private settings(): Omit<PlayerState, "playing" | "queue"> {
    const { playing: _, queue: __, ...saved } = this.state;
    return saved;
  }

  private describeState(): void {
    if (!("mediaSession" in navigator)) return;
    navigator.mediaSession.playbackState = !this.current ? "none" : this.state.playing ? "playing" : "paused";
  }

  private described: (() => void)[] = [];

  /** Tell the system what plays, for its controls. */
  private describe = (): void => {
    if (!("mediaSession" in navigator)) return;
    for (const stop of this.described) stop();
    const id = this.current;
    const track = id ? store.get("track", id) : undefined;
    const release = track && store.get("release", track.release);
    // The library loads after the player, and an edit changes what the system shows.
    this.described = id ? [store.subscribeKey("track", id, this.describe)] : [];
    if (track) this.described.push(store.subscribeKey("release", track.release, this.describe));
    const cover = releaseCover(release, 512);
    navigator.mediaSession.metadata = track
      ? new MediaMetadata({
          title: track.title,
          artist: artistLine(track.artists),
          album: release?.title,
          artwork: cover ? [{ src: cover }] : [],
        })
      : null;
  };

  private emitTime(): void {
    for (const listener of [...this.timeListeners]) listener();
  }

  /** The tracks of the queue that the shuffle has played. */
  private shuffled = new Set<number>();

  private load(index: number, play: boolean): void {
    this.set({ index });
    this.describe();
    const id = this.current;
    if (!id) return;
    this.audio.src = this.url(id);
    if (play) this.resume();
    this.emitTime();
  }

  /** Play a list of tracks, starting at one of them. */
  play(queue: readonly string[], index: number, source: string): void {
    this.set({ queue, source });
    this.shuffled.clear();
    this.load(index, true);
  }

  resume(): void {
    if (this.current) void this.audio.play().catch(() => {});
  }

  pause(): void {
    this.audio.pause();
  }

  toggle(): void {
    if (this.audio.paused) this.resume();
    else this.pause();
  }

  next(ended = false): void {
    const { queue, index, shuffle, repeat } = this.state;
    if (!queue.length) return;
    if (shuffle && queue.length > 1) {
      this.shuffled.add(index);
      let rest = queue.map((_, i) => i).filter((i) => !this.shuffled.has(i));
      if (!rest.length) {
        // Every track has played: the queue is over, unless it repeats or the user asked for more.
        if (ended && !repeat) return;
        this.shuffled = new Set([index]);
        rest = queue.map((_, i) => i).filter((i) => i !== index);
      }
      return this.load(rest[Math.floor(Math.random() * rest.length)] as number, true);
    }
    if (index + 1 < queue.length) return this.load(index + 1, true);
    if (repeat || !ended) return this.load(0, repeat || this.state.playing);
  }

  previous(): void {
    // Like every player, go back to the start of a track that has played for a while.
    if (this.audio.currentTime > 3 || this.state.index === 0) {
      this.audio.currentTime = 0;
      return this.emitTime();
    }
    this.load(this.state.index - 1, true);
  }

  seek(seconds: number): void {
    if (!this.current) return;
    this.audio.currentTime = Math.max(0, Math.min(seconds, this.duration));
    this.emitTime();
  }

  setVolume(volume: number): void {
    this.audio.volume = volume;
    this.set({ volume });
  }

  setRepeat = (repeat: boolean) => this.set({ repeat });
  setShuffle = (shuffle: boolean) => this.set({ shuffle });

  subscribe = (listener: () => void) => {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  };
  subscribeTime = (listener: () => void) => {
    this.timeListeners.add(listener);
    return () => this.timeListeners.delete(listener);
  };
}

export const player = new Player();

/** A slice of the player's state. Renders when that slice changes. */
export function usePlayer<T>(select: (state: PlayerState) => T): T {
  return useSyncExternalStore(player.subscribe, () => select(player.state));
}

export const useCurrentTrack = (): string | undefined => usePlayer((state) => state.queue[state.index]);

/** The position in the playing track, in whole seconds. */
export function usePlayerTime(): number {
  return useSyncExternalStore(player.subscribeTime, () => Math.floor(player.time));
}
