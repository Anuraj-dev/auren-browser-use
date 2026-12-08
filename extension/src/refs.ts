/**
 * Durable refs (docs/decisions/0004): one per (frameId, loaderId, backendNodeId), minted from a per-tab
 * counter that is persisted in chrome.storage.session and never reused, even across service-worker restarts.
 * The map itself lives in memory: after a restart old refs are simply stale.
 */
export interface Ref {
  ref: string;
  frameId: string;
  loaderId: string;
  backendNodeId: number;
  role: string; // as the AX tree reports it: what an action re-checks
  name: string;
  shown: string; // the role the snapshot shows (e.g. "clickable" for a generic with a click handler)
}

const maps = new Map<number, { byKey: Map<string, Ref>; byRef: Map<string, Ref> }>();
let counters: Promise<Record<string, number>> | null = null; // one object for every tab, loaded once

const key = (frameId: string, loaderId: string, node: number) => `${frameId}|${loaderId}|${node}`;

export const lookup = (tab: number, ref: string): Ref | undefined => maps.get(tab)?.byRef.get(ref);

/** A closed tab's refs. Its counter stays: tab ids aren't reused, and a ref is never minted twice anyway. */
export const forget = (tab: number) => maps.delete(tab);

/** A snapshot's view of the tab's refs: reuse or mint, then save() before any ref is handed out. */
export async function minter(tab: number) {
  counters ??= chrome.storage.session.get("refCounters").then((v) => (v.refCounters ?? {}) as Record<string, number>);
  const c = await counters;
  if (!maps.has(tab)) maps.set(tab, { byKey: new Map(), byRef: new Map() });
  const m = maps.get(tab)!;
  const drop = (r: Ref) => {
    m.byKey.delete(key(r.frameId, r.loaderId, r.backendNodeId));
    m.byRef.delete(r.ref);
  };
  return {
    /** Forgets refs of frames that are gone and of documents a frame no longer shows. */
    documents(live: Map<string, string>) {
      for (const r of [...m.byRef.values()]) if (live.get(r.frameId) !== r.loaderId) drop(r);
    },
    ref(frameId: string, loaderId: string, backendNodeId: number, role: string, name: string, shown: string): string {
      const k = key(frameId, loaderId, backendNodeId);
      const old = m.byKey.get(k);
      if (old && old.role === role && old.name === name) {
        old.shown = shown;
        return old.ref;
      }
      if (old) drop(old); // same node, new meaning: a new ref, and the old one is stale
      const r: Ref = { ref: `e${(c[tab] = (c[tab] ?? 0) + 1)}`, frameId, loaderId, backendNodeId, role, name, shown };
      m.byKey.set(k, r);
      m.byRef.set(r.ref, r);
      return r.ref;
    },
    save: () => chrome.storage.session.set({ refCounters: c }),
  };
}
