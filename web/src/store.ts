// The library as the interface shows it: the units of the server, with the writes that the server
// has not confirmed applied on top. Components subscribe to the slice that they render (one unit,
// or the units of one kind), so a change renders only what shows it.

import { useSyncExternalStore } from "react";
import { applyMutation } from "./mutations";
import type { Connection, DataOf, Kind, OutboxEntry, Unit, UnitRef } from "./types";
import { keyOf } from "./types";

type Listener = () => void;

export interface Status {
  connection: Connection;
  /** Whether the first copy of the library is still loading. */
  ready: boolean;
}

const EMPTY: ReadonlyMap<string, unknown> = new Map();

export class Store {
  /** The units as the server sent them. */
  private base = new Map<string, Unit>();
  /** The units that differ from `base` because of unconfirmed writes. Null is a deleted unit. */
  private overlay = new Map<string, Unit["data"] | null>();
  /** The data of the units of each kind, by ID. A map is replaced when a unit of its kind changes. */
  private kinds = new Map<Kind, Map<string, unknown>>();
  private keyListeners = new Map<string, Set<Listener>>();
  private kindListeners = new Map<string, Set<Listener>>();
  private outboxListeners = new Set<Listener>();
  private statusListeners = new Set<Listener>();
  outbox: readonly OutboxEntry[] = [];
  status: Status = { connection: "loading", ready: false };

  // Reads.

  get<K extends Kind>(kind: K, id: string): DataOf[K] | undefined {
    return this.kinds.get(kind)?.get(id) as DataOf[K] | undefined;
  }

  all<K extends Kind>(kind: K): ReadonlyMap<string, DataOf[K]> {
    return (this.kinds.get(kind) ?? EMPTY) as ReadonlyMap<string, DataOf[K]>;
  }

  baseUnits(): IterableIterator<Unit> {
    return this.base.values();
  }

  baseUnit(kind: Kind, id: string): Unit | undefined {
    return this.base.get(keyOf(kind, id));
  }

  // Writes. Each one notifies the subscribers of what it changed.

  reset(units: Unit[], outbox: OutboxEntry[]): void {
    const before = this.visible();
    this.base = new Map(units.map((unit) => [keyOf(unit.kind, unit.id), unit]));
    this.outbox = outbox;
    this.rebuild(before);
    this.emit(this.outboxListeners);
  }

  apply(units: Unit[], deleted: UnitRef[]): void {
    if (!units.length && !deleted.length) return;
    const before = this.visible();
    for (const unit of units) this.base.set(keyOf(unit.kind, unit.id), unit);
    for (const unit of deleted) this.base.delete(keyOf(unit.kind, unit.id));
    this.rebuild(before);
  }

  setOutbox(outbox: OutboxEntry[]): void {
    const before = this.visible();
    this.outbox = outbox;
    this.rebuild(before);
    this.emit(this.outboxListeners);
  }

  setStatus(status: Partial<Status>): void {
    const next = { ...this.status, ...status };
    if (next.connection === this.status.connection && next.ready === this.status.ready) return;
    this.status = next;
    this.emit(this.statusListeners);
  }

  /** The data of every unit that is shown, by key. */
  private visible(): Map<string, unknown> {
    const visible = new Map<string, unknown>();
    for (const [key, unit] of this.base) visible.set(key, unit.data);
    for (const [key, data] of this.overlay) {
      if (data === null) visible.delete(key);
      else visible.set(key, data);
    }
    return visible;
  }

  /** Apply the unconfirmed writes over the units of the server, and notify what changed. */
  private rebuild(before: Map<string, unknown>): void {
    const overlay = new Map<string, Unit["data"] | null>();
    const read = <K extends Kind>(kind: K, id: string): DataOf[K] | undefined => {
      const key = keyOf(kind, id);
      if (overlay.has(key)) return (overlay.get(key) ?? undefined) as DataOf[K] | undefined;
      return this.base.get(key)?.data as DataOf[K] | undefined;
    };
    const ids = (kind: Kind): string[] => {
      const found = new Set<string>();
      for (const unit of this.base.values()) if (unit.kind === kind) found.add(unit.id);
      const prefix = `${kind}:`;
      for (const [key, data] of overlay) {
        if (!key.startsWith(prefix)) continue;
        if (data === null) found.delete(key.slice(prefix.length));
        else found.add(key.slice(prefix.length));
      }
      return [...found];
    };
    for (const entry of this.outbox) {
      if (entry.error !== null) continue;
      applyMutation(entry.mutation, {
        get: read,
        ids,
        set: (kind, id, data) => overlay.set(keyOf(kind, id), data),
        delete: (kind, id) => overlay.set(keyOf(kind, id), null),
      });
    }
    this.overlay = overlay;

    const after = this.visible();
    const changedKinds = new Set<Kind>();
    const changedKeys: string[] = [];
    for (const [key, data] of after) {
      if (before.get(key) !== data) changedKeys.push(key);
    }
    for (const key of before.keys()) {
      if (!after.has(key)) changedKeys.push(key);
    }
    for (const key of changedKeys) changedKinds.add(key.slice(0, key.indexOf(":")) as Kind);
    for (const kind of changedKinds) {
      const prefix = `${kind}:`;
      const map = new Map<string, unknown>();
      for (const [key, data] of after) if (key.startsWith(prefix)) map.set(key.slice(prefix.length), data);
      this.kinds.set(kind, map);
    }
    for (const key of changedKeys) this.emit(this.keyListeners.get(key));
    for (const kind of changedKinds) this.emit(this.kindListeners.get(kind));
  }

  private emit(listeners: Set<Listener> | undefined): void {
    if (listeners) for (const listener of [...listeners]) listener();
  }

  // Subscriptions.

  private static listen(map: Map<string, Set<Listener>>, key: string, listener: Listener): () => void {
    let listeners = map.get(key);
    if (!listeners) map.set(key, (listeners = new Set()));
    listeners.add(listener);
    return () => {
      listeners.delete(listener);
      if (!listeners.size) map.delete(key);
    };
  }

  subscribeKey = (kind: Kind, id: string, listener: Listener): (() => void) =>
    Store.listen(this.keyListeners, keyOf(kind, id), listener);
  subscribeKind = (kind: Kind, listener: Listener): (() => void) => Store.listen(this.kindListeners, kind, listener);
  subscribeOutbox = (listener: Listener): (() => void) => {
    this.outboxListeners.add(listener);
    return () => this.outboxListeners.delete(listener);
  };
  subscribeStatus = (listener: Listener): (() => void) => {
    this.statusListeners.add(listener);
    return () => this.statusListeners.delete(listener);
  };
}

export const store = new Store();

/** One unit. Renders when that unit changes. */
export function useUnit<K extends Kind>(kind: K, id: string | null | undefined): DataOf[K] | undefined {
  return useSyncExternalStore(
    (listener) => (id == null ? () => {} : store.subscribeKey(kind, id, listener)),
    () => (id == null ? undefined : store.get(kind, id)),
  );
}

/** Every unit of a kind, by ID. Renders when any of them changes. */
export function useUnits<K extends Kind>(kind: K): ReadonlyMap<string, DataOf[K]> {
  return useSyncExternalStore(
    (listener) => store.subscribeKind(kind, listener),
    () => store.all(kind),
  );
}

export function useOutbox(): readonly OutboxEntry[] {
  return useSyncExternalStore(store.subscribeOutbox, () => store.outbox);
}

export function useStatus(): Status {
  return useSyncExternalStore(store.subscribeStatus, () => store.status);
}
