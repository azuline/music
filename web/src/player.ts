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

const SAVED = "music-player";

class Player {
  private audio = new Audio();
  private listeners = new Set<() => void>();
  private timeListeners = new Set<() => void>();
  state: PlayerState = { queue: [], index: 0, playing: false, repeat: false, shuffle: false, volume: 1, source: "" };

  constructor() {
    try {
      const saved = JSON.parse(localStorage.getItem(SAVED) ?? "null") as Partial<PlayerState> | null;
      if (saved) this.state = { ...this.state, ...saved, playing: false };
    } catch {
      // Start with an empty queue.
    }
    this.audio.preload = "auto";
    this.audio.volume = this.state.volume;
    this.audio.addEventListener("timeupdate", () => this.emitTime());
    this.audio.addEventListener("durationchange", () => this.emitTime());
    this.audio.addEventListener("ended", () => this.next(true));
    this.audio.addEventListener("play", () => this.set({ playing: true }));
    this.audio.addEventListener("pause", () => this.set({ playing: false }));
    if (this.current) this.audio.src = this.url(this.current);
    if ("mediaSession" in navigator) {
      navigator.mediaSession.setActionHandler("play", () => this.toggle());
      navigator.mediaSession.setActionHandler("pause", () => this.toggle());
      navigator.mediaSession.setActionHandler("previoustrack", () => this.previous());
      navigator.mediaSession.setActionHandler("nexttrack", () => this.next());
    }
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
    this.state = { ...this.state, ...change };
    const { playing: _, ...saved } = this.state;
    localStorage.setItem(SAVED, JSON.stringify(saved));
    for (const listener of [...this.listeners]) listener();
  }

  private emitTime(): void {
    for (const listener of [...this.timeListeners]) listener();
  }

  /** The tracks of the queue that the shuffle has played. */
  private shuffled = new Set<number>();

  private load(index: number, play: boolean): void {
    this.set({ index });
    const id = this.current;
    if (!id) return;
    this.audio.src = this.url(id);
    if (play) void this.audio.play().catch(() => {});
    this.emitTime();
    const track = store.get("track", id);
    const release = track && store.get("release", track.release);
    if (track && "mediaSession" in navigator) {
      const cover = releaseCover(release, 512);
      navigator.mediaSession.metadata = new MediaMetadata({
        title: track.title,
        artist: artistLine(track.artists),
        album: release?.title,
        artwork: cover ? [{ src: cover }] : [],
      });
    }
  }

  /** Play a list of tracks, starting at one of them. */
  play(queue: readonly string[], index: number, source: string): void {
    this.set({ queue, source });
    this.shuffled.clear();
    this.load(index, true);
  }

  toggle(): void {
    if (!this.current) return;
    if (this.audio.paused) void this.audio.play().catch(() => {});
    else this.audio.pause();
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
