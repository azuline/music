// The copy of the library that the browser keeps, in IndexedDB: the units as the server sent them,
// and the writes that the server has not confirmed. Only the leader tab writes to it.

import type { OutboxEntry, Unit, UnitRef } from "./types";
import { keyOf } from "./types";

const NAME = "music";
const VERSION = 1;

function request<T>(r: IDBRequest<T>): Promise<T> {
  return new Promise((resolve, reject) => {
    r.onsuccess = () => resolve(r.result);
    r.onerror = () => reject(r.error);
  });
}

function done(tx: IDBTransaction): Promise<void> {
  return new Promise((resolve, reject) => {
    tx.oncomplete = () => resolve();
    tx.onerror = () => reject(tx.error);
    tx.onabort = () => reject(tx.error);
  });
}

export interface Stored {
  schema: number | null;
  units: Unit[];
  outbox: OutboxEntry[];
}

export class Database {
  private constructor(private db: IDBDatabase) {}

  static async open(): Promise<Database> {
    const r = indexedDB.open(NAME, VERSION);
    r.onupgradeneeded = () => {
      r.result.createObjectStore("units");
      r.result.createObjectStore("outbox", { keyPath: "seq" });
      r.result.createObjectStore("meta");
    };
    return new Database(await request(r));
  }

  async load(): Promise<Stored> {
    const tx = this.db.transaction(["units", "outbox", "meta"]);
    const [units, outbox, schema] = await Promise.all([
      request(tx.objectStore("units").getAll() as IDBRequest<Unit[]>),
      request(tx.objectStore("outbox").getAll() as IDBRequest<OutboxEntry[]>),
      request(tx.objectStore("meta").get("schema") as IDBRequest<number | undefined>),
    ]);
    return { schema: schema ?? null, units, outbox };
  }

  /** Replace every unit, as after a snapshot. */
  async replace(schema: number, units: Unit[]): Promise<void> {
    const tx = this.db.transaction(["units", "meta"], "readwrite");
    const store = tx.objectStore("units");
    store.clear();
    for (const unit of units) store.put(unit, keyOf(unit.kind, unit.id));
    tx.objectStore("meta").put(schema, "schema");
    await done(tx);
  }

  async apply(units: Unit[], deleted: UnitRef[]): Promise<void> {
    const tx = this.db.transaction("units", "readwrite");
    const store = tx.objectStore("units");
    for (const unit of units) store.put(unit, keyOf(unit.kind, unit.id));
    for (const unit of deleted) store.delete(keyOf(unit.kind, unit.id));
    await done(tx);
  }

  async putOutbox(entry: OutboxEntry): Promise<void> {
    const tx = this.db.transaction("outbox", "readwrite");
    tx.objectStore("outbox").put(entry);
    await done(tx);
  }

  async deleteOutbox(seqs: number[]): Promise<void> {
    const tx = this.db.transaction("outbox", "readwrite");
    for (const seq of seqs) tx.objectStore("outbox").delete(seq);
    await done(tx);
  }
}
