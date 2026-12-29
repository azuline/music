// Keeps the browser's copy of the library in sync with the server.
//
// One tab is the leader: it holds a lock, listens to the server's events, sends the writes, and is
// the only tab that writes to IndexedDB. It tells the other tabs what changed over a
// BroadcastChannel, and they send it their writes. When the leader closes, another tab takes the
// lock and picks up from IndexedDB.
//
// The server's events are hints: they name the units that changed. Whenever the events may have
// been missed (at the start, after a reconnect), the leader compares the hashes of its units
// against the server's manifest, and fetches the ones that differ.

import { Database } from "./db";
import { requestOf } from "./mutations";
import { store } from "./store";
import type { Connection, Kind, Mutation, OutboxEntry, Unit, UnitRef } from "./types";

type Message =
  | { type: "units"; units: Unit[]; deleted: UnitRef[] }
  | { type: "reset" }
  | { type: "outbox"; outbox: OutboxEntry[] }
  | { type: "status"; connection: Connection; ready: boolean }
  | { type: "leader" }
  | { type: "hello" }
  | { type: "mutate"; entry: OutboxEntry }
  | { type: "retry"; seq: number }
  | { type: "dismiss"; seq: number };

interface Manifest {
  schema: number;
  generation: number;
  units: Record<string, Record<string, string>>;
}

const LOCK = "music-leader";
const MAX_BACKOFF = 15_000;
const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

async function json<T>(response: Response): Promise<T> {
  if (!response.ok) throw new Error(`${response.url}: ${response.status}`);
  return (await response.json()) as T;
}

class Sync {
  private db: Database | null = null;
  private channel = new BroadcastChannel("music");
  private leader = false;
  /** The work of the leader that changes the units, which runs one piece at a time. */
  private work: Promise<void> = Promise.resolve();
  private hinted = new Map<string, UnitRef>();
  private pumping = false;
  /** The writes of this tab that no leader has taken yet. */
  private unsent = new Map<number, OutboxEntry>();
  private counter = 0;

  async start(): Promise<void> {
    try {
      this.db = await Database.open();
      const stored = await this.db.load();
      store.reset(stored.units, stored.outbox);
      store.setStatus({ ready: stored.units.length > 0 });
    } catch (e) {
      // Without storage (a private window), the library is fetched again on each load.
      console.warn("The library cannot be stored in this browser:", e);
      this.db = null;
    }
    this.channel.onmessage = (event: MessageEvent<Message>) => this.receive(event.data);
    if (navigator.locks) {
      // The lock is held until the tab closes.
      void navigator.locks.request(LOCK, () => new Promise<never>(() => void this.lead()));
      this.channel.postMessage({ type: "hello" } satisfies Message);
    } else {
      // Browsers only have locks on HTTPS and localhost. Elsewhere, each tab syncs on its own.
      void this.lead();
    }
    window.addEventListener("beforeunload", (event) => {
      if (store.outbox.some((entry) => entry.error === null)) event.preventDefault();
    });
  }

  // What the interface calls.

  mutate(mutation: Mutation, label: string): void {
    const entry: OutboxEntry = { seq: Date.now() * 1000 + (this.counter++ % 1000), mutation, label, error: null };
    if (this.leader) return void this.enqueue(entry);
    // Show the write now. The leader's outbox replaces this one when it has taken the write.
    store.setOutbox([...store.outbox, entry]);
    this.unsent.set(entry.seq, entry);
    this.channel.postMessage({ type: "mutate", entry } satisfies Message);
  }

  /** Send a refused write again. */
  retry(seq: number): void {
    if (!this.leader) return this.channel.postMessage({ type: "retry", seq } satisfies Message);
    const entry = store.outbox.find((entry) => entry.seq === seq);
    if (!entry) return;
    // It goes to the end of the outbox: the writes that were made since then stay before it.
    void this.removeEntry(seq).then(() => this.mutate(entry.mutation, entry.label));
  }

  /** Drop a refused write. */
  dismiss(seq: number): void {
    if (!this.leader) return this.channel.postMessage({ type: "dismiss", seq } satisfies Message);
    void this.removeEntry(seq);
  }

  // Messages between the tabs.

  private receive(message: Message): void {
    if (this.leader) {
      switch (message.type) {
        case "hello":
          this.channel.postMessage({ type: "outbox", outbox: [...store.outbox] } satisfies Message);
          this.channel.postMessage({ type: "status", ...store.status } satisfies Message);
          return;
        case "mutate":
          if (!store.outbox.some((entry) => entry.seq === message.entry.seq)) void this.enqueue(message.entry);
          return;
        case "retry":
          return this.retry(message.seq);
        case "dismiss":
          return this.dismiss(message.seq);
      }
      return;
    }
    switch (message.type) {
      case "units":
        return store.apply(message.units, message.deleted);
      case "reset":
        return void (this.db ? this.db.load().then((stored) => stored.units) : fetch("/api/snapshot").then((r) => json<{ units: Unit[] }>(r)).then((s) => s.units)).then(
          (units) => store.reset(units, [...store.outbox]),
        );
      case "outbox": {
        for (const entry of message.outbox) this.unsent.delete(entry.seq);
        return store.setOutbox([...message.outbox, ...this.unsent.values()]);
      }
      case "status":
        return store.setStatus(message);
      case "leader":
        for (const entry of this.unsent.values()) this.channel.postMessage({ type: "mutate", entry } satisfies Message);
        return;
    }
  }

  private post(message: Message): void {
    this.channel.postMessage(message);
  }

  private setStatus(status: { connection?: Connection; ready?: boolean }): void {
    store.setStatus(status);
    this.post({ type: "status", ...store.status });
  }

  // The leader.

  private async lead(): Promise<void> {
    this.leader = true;
    // The leader before this one may have written since this tab loaded.
    if (this.db) {
      const stored = await this.db.load();
      store.reset(stored.units, stored.outbox);
    }
    for (const entry of this.unsent.values()) await this.enqueue(entry);
    this.unsent.clear();
    this.post({ type: "leader" });
    this.post({ type: "outbox", outbox: [...store.outbox] });
    this.listen();
    void this.pump();
    // The tab may have slept through events.
    document.addEventListener("visibilitychange", () => {
      if (document.visibilityState === "visible") this.reconcile();
    });
  }

  private enqueueWork(work: () => Promise<void>): Promise<void> {
    this.work = this.work.then(work).catch((e) => {
      console.warn("Failed to sync:", e);
      this.setStatus({ connection: "offline" });
    });
    return this.work;
  }

  private listen(): void {
    const events = new EventSource("/api/events");
    // The server greets each connection, the first one and the ones after a disconnect.
    events.addEventListener("hello", () => this.reconcile());
    events.addEventListener("resync", () => this.reconcile());
    events.onmessage = (event: MessageEvent<string>) => {
      const hint = JSON.parse(event.data) as UnitRef & { hash?: string; deleted?: boolean };
      if (hint.deleted) {
        void this.enqueueWork(() => this.applyUnits([], [{ kind: hint.kind, id: hint.id }]));
      } else if (store.baseUnit(hint.kind, hint.id)?.hash !== hint.hash) {
        if (!this.hinted.size) setTimeout(() => this.fetchHinted(), 30);
        this.hinted.set(`${hint.kind}:${hint.id}`, { kind: hint.kind, id: hint.id });
      }
    };
    events.onerror = () => this.setStatus({ connection: "offline" });
  }

  private fetchHinted(): void {
    const units = [...this.hinted.values()];
    this.hinted.clear();
    void this.enqueueWork(() => this.fetchUnits(units));
  }

  private async fetchUnits(refs: UnitRef[]): Promise<void> {
    for (let i = 0; i < refs.length; i += 500) {
      const response = await fetch("/api/units", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ units: refs.slice(i, i + 500) }),
      });
      const { units, deleted } = await json<{ units: Unit[]; deleted: UnitRef[] }>(response);
      await this.applyUnits(units, deleted);
    }
  }

  private async applyUnits(units: Unit[], deleted: UnitRef[]): Promise<void> {
    if (!units.length && !deleted.length) return;
    await this.db?.apply(units, deleted);
    store.apply(units, deleted);
    this.post({ type: "units", units, deleted });
  }

  /** Compare the units against the server's, and fetch the ones that differ. */
  private reconcile(): void {
    void this.enqueueWork(async () => {
      const manifest = await json<Manifest>(await fetch("/api/manifest"));
      const stored = this.db ? (await this.db.load()).schema : null;
      const have = new Map<string, Unit>();
      for (const unit of store.baseUnits()) have.set(`${unit.kind}:${unit.id}`, unit);
      if (stored !== manifest.schema || !have.size) {
        const snapshot = await json<{ schema: number; units: Unit[] }>(await fetch("/api/snapshot"));
        await this.db?.replace(snapshot.schema, snapshot.units);
        store.reset(snapshot.units, [...store.outbox]);
        this.post({ type: "reset" });
      } else {
        const changed: UnitRef[] = [];
        for (const [kind, units] of Object.entries(manifest.units)) {
          for (const [id, hash] of Object.entries(units)) {
            const key = `${kind}:${id}`;
            if (have.get(key)?.hash !== hash) changed.push({ kind: kind as Kind, id });
            have.delete(key);
          }
        }
        const deleted = [...have.values()].map(({ kind, id }) => ({ kind, id }));
        await this.applyUnits([], deleted);
        await this.fetchUnits(changed);
      }
      this.setStatus({ connection: "online", ready: true });
    });
  }

  // The outbox.

  private async setOutbox(outbox: OutboxEntry[]): Promise<void> {
    store.setOutbox(outbox);
    this.post({ type: "outbox", outbox });
  }

  private async enqueue(entry: OutboxEntry): Promise<void> {
    await this.setOutbox([...store.outbox.filter((other) => other.seq !== entry.seq), entry]);
    // A write that cannot be stored (a cover over the quota, say) is still sent: it is only lost if the tab closes first.
    await this.db?.putOutbox(entry).catch(() => {});
    void this.pump();
  }

  private async removeEntry(seq: number): Promise<void> {
    await this.setOutbox(store.outbox.filter((entry) => entry.seq !== seq));
    await this.db?.deleteOutbox(seq);
  }

  /** Send the writes in order, one at a time. */
  private async pump(): Promise<void> {
    if (this.pumping) return;
    this.pumping = true;
    let backoff = 500;
    for (;;) {
      const entry = store.outbox.find((entry) => entry.error === null);
      if (!entry) break;
      const { method, url, body, type } = requestOf(entry.mutation);
      let response: Response;
      try {
        response = await fetch(url, { method, body, headers: { "Content-Type": type } });
      } catch {
        this.setStatus({ connection: "offline" });
        await sleep(backoff);
        backoff = Math.min(backoff * 2, MAX_BACKOFF);
        continue;
      }
      if (response.ok) {
        backoff = 500;
        const { units, deleted } = (await response.json()) as { units: Unit[]; deleted: UnitRef[] };
        await this.enqueueWork(() => this.applyUnits(units, deleted));
        await this.removeEntry(entry.seq);
      } else if (response.status >= 500) {
        // The library is busy, or the server is. The write stays first in line.
        await sleep(backoff);
        backoff = Math.min(backoff * 2, MAX_BACKOFF);
      } else {
        // The server refused the write. It is no longer shown as made, and stays in the list of
        // changes with the reason, to be applied again or dismissed.
        const reason = await response
          .json()
          .then((body: { error?: string }) => body.error)
          .catch(() => undefined);
        const failed = { ...entry, error: reason ?? `The server refused the change (${response.status}).` };
        await this.setOutbox(store.outbox.map((other) => (other.seq === entry.seq ? failed : other)));
        await this.db?.putOutbox(failed);
      }
    }
    this.pumping = false;
  }
}

export const sync = new Sync();
