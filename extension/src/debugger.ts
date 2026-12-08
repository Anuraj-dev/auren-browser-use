/**
 * chrome.debugger lifecycle: attach on demand, focus emulation (background tabs act focused), dialog and
 * file-chooser interception, detach at turn.end or when idle, and the user's Cancel always wins.
 * Attachments and cancellations are journaled in chrome.storage.session, so a restarted worker can let go of
 * what the previous one attached and still honours the user's Cancel.
 */
import { fail } from "./errors";
import { emit } from "./link";
import { getPolicy } from "./policy";
import { inTab } from "./queue";
import { sessionOf } from "./tabs";

const attached = new Set<number>();
const cancelled = new Set<number>();
const turns = new Map<string, Set<number>>();
const idle = new Map<number, ReturnType<typeof setTimeout>>();
const dialogs = new Map<number, { id: string; type: string }>();
const choosers = new Map<string, { tab: number; backendNodeId: number; frameId: string; multiple: boolean }>();
const generations = new Map<number, number>();
// Ids stay unique across worker restarts: a late answer to an old worker's dialog can't hit a new one.
const prefix = crypto.randomUUID().slice(0, 8);
let counter = 0;
const nextId = (kind: string) => `${kind}${prefix}.${++counter}`;

type Listener = (tab: number, method: string, params: any) => void;
const listeners = new Set<Listener>();
/** Lets other modules (the page model) follow CDP events. Returns a function that stops it. */
export function onCdpEvent(l: Listener): () => void {
  listeners.add(l);
  return () => listeners.delete(l);
}

/** Counts attachments of a tab: what an earlier attachment created (isolated worlds) is gone in a new one. */
export const generation = (tab: number) => generations.get(tab) ?? 0;

const journal = () => chrome.storage.session.set({ debugJournal: [...attached], debugCancelled: [...cancelled] });

/**
 * One DevTools command, bounded: a command Chrome doesn't answer within `ms` resets the attachment (so the
 * tab's queue is released and nothing half-done lingers) and fails with `timeout`. Commands left waiting
 * behind an open dialog are not reset: answering the dialog unblocks them.
 */
export async function cdp<T = any>(tab: number, method: string, params: object = {}, ms = 30_000): Promise<T> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const late = Symbol();
  try {
    const r = await Promise.race([
      chrome.debugger.sendCommand({ tabId: tab }, method, params),
      new Promise<typeof late>((resolve) => (timer = setTimeout(() => resolve(late), ms))),
    ]);
    if (r === late) {
      if (!dialogs.has(tab)) await detach(tab);
      return fail("timeout", "Chrome didn't answer a DevTools command in time", undefined, { method });
    }
    return r as T;
  } catch (e) {
    const msg = String(e instanceof Error ? e.message : e);
    if (/not attached|detached/i.test(msg) && attached.delete(tab)) void journal();
    return fail("cdp_error", "Chrome refused a DevTools command", undefined, { method, detail: msg.slice(0, 300), untrusted: true });
  } finally {
    clearTimeout(timer);
  }
}

/** Puts a tab into the session's turn as soon as a request for it arrives (turn.end waits for it). */
export function enterTurn(session: string, tab: unknown) {
  if (typeof tab !== "number") return;
  if (!turns.has(session)) turns.set(session, new Set());
  turns.get(session)!.add(tab);
}

const SETUP: [string, object][] = [
  ["Page.enable", {}],
  ["Emulation.setFocusEmulationEnabled", { enabled: true }],
  ["Page.setInterceptFileChooserDialog", { enabled: true }],
];

/** Attaches if needed (all or nothing) and counts this as page work for the session's turn. */
export async function attach(tab: number, session: string): Promise<void> {
  const refuseIfCancelled = () => {
    if (cancelled.has(tab)) fail("user_cancelled", "the user cancelled debugging in this tab: it can be used again after turn.end");
  };
  refuseIfCancelled();
  if (!attached.has(tab)) {
    try {
      await chrome.debugger.attach({ tabId: tab }, "1.3");
    } catch (e) {
      const msg = String(e instanceof Error ? e.message : e);
      if (/already attached/i.test(msg)) fail("debugger_busy", "DevTools or another extension is debugging this tab");
      fail("unsupported_page", "this page can't be debugged (a browser or extension page)");
    }
    attached.add(tab);
    generations.set(tab, generation(tab) + 1);
    try {
      await journal();
      for (const [method, params] of SETUP) {
        await cdp(tab, method, params);
        refuseIfCancelled();
        if (!attached.has(tab)) fail("cdp_error", "the debugger went away while attaching");
      }
    } catch (e) {
      await detach(tab);
      refuseIfCancelled();
      throw e;
    }
  }
  enterTurn(session, tab);
  touch(tab);
}

/** Restarts the tab's idle timer. Only page work calls this (not heartbeats or status). */
function touch(tab: number) {
  clearTimeout(idle.get(tab));
  const seconds = getPolicy()?.idle_detach ?? 30;
  idle.set(tab, setTimeout(() => inTab(tab, () => detach(tab)), seconds * 1000));
}

/** Everything that only means something while attached. */
function forget(tab: number) {
  clearTimeout(idle.get(tab));
  idle.delete(tab);
  dialogs.delete(tab);
  for (const [k, c] of choosers) if (c.tab === tab) choosers.delete(k);
}

async function detach(tab: number): Promise<boolean> {
  forget(tab);
  if (!attached.delete(tab)) return false;
  await journal();
  await chrome.debugger.detach({ tabId: tab }).catch(() => {});
  return true;
}

/**
 * A barrier: queues a detach behind the work on every tab of the session's turn, all at once (so a request
 * that arrives later, on any of those tabs, runs after it), then waits for them.
 */
export async function turnEnd(session: string) {
  const tabs = [...(turns.get(session) ?? [])];
  turns.delete(session);
  const results = await Promise.all(tabs.map((tab) =>
    inTab(tab, async () => {
      const holder = sessionOf(tab);
      if (holder && holder !== session) return false; // handed to another session: its attachment now
      return detach(tab);
    }).catch(() => false)));
  let changed = false;
  for (const tab of [...cancelled]) if (sessionOf(tab) === session || tabs.includes(tab)) changed = cancelled.delete(tab) || changed;
  if (changed) await journal();
  return { detached: tabs.filter((_, i) => results[i]) };
}

export const attachedTabs = () => [...attached];
export const openDialog = (tab: number) => dialogs.get(tab);

export async function answerDialog(tab: number, dialog: string, accept: boolean, text?: string) {
  const d = dialogs.get(tab);
  if (!d || d.id !== dialog) fail("stale_ref", "that dialog isn't open any more");
  const params: Record<string, unknown> = { accept: Boolean(accept) };
  if (typeof text === "string") params.promptText = text;
  await cdp(tab, "Page.handleJavaScriptDialog", params);
  dialogs.delete(tab);
}

export function chooser(id: string, tab: number) {
  const c = choosers.get(id);
  if (!c || c.tab !== tab) fail("stale_ref", "that file chooser isn't open any more");
  return c!;
}
export const dropChooser = (id: string) => choosers.delete(id);

export function watch() {
  chrome.debugger.onDetach.addListener((source, reason) => {
    const tab = source.tabId;
    if (tab === undefined) return;
    attached.delete(tab);
    forget(tab);
    if (reason === "canceled_by_user") cancelled.add(tab);
    void journal();
    const holder = sessionOf(tab);
    if (holder) emit("debugger.detached", { tab, reason }, holder);
  });
  chrome.tabs.onRemoved.addListener((tab) => {
    forget(tab);
    if (attached.delete(tab) || cancelled.delete(tab)) void journal();
  });
  chrome.debugger.onEvent.addListener((source, method, params: any) => {
    const tab = source.tabId;
    if (tab === undefined) return;
    const holder = sessionOf(tab);
    if (method === "Page.javascriptDialogOpening") {
      const id = nextId("d");
      dialogs.set(tab, { id, type: params.type });
      if (holder) emit("dialog.opened", { tab, dialog: id, type: params.type, message: params.message, default: params.defaultPrompt ?? "", untrusted: true }, holder);
    } else if (method === "Page.javascriptDialogClosed") {
      dialogs.delete(tab);
    } else if (method === "Page.fileChooserOpened") {
      const id = nextId("c");
      for (const [k, c] of choosers) if (c.tab === tab) choosers.delete(k); // one open chooser per tab
      choosers.set(id, { tab, backendNodeId: params.backendNodeId, frameId: params.frameId, multiple: params.mode === "selectMultiple" });
      if (holder) emit("filechooser.opened", { tab, chooser: id, multiple: params.mode === "selectMultiple" }, holder);
    } else if (method === "Page.frameNavigated") {
      // a new document in the chooser's frame (or the whole page) ends it
      const top = !params.frame?.parentId;
      for (const [k, c] of choosers) if (c.tab === tab && (top || c.frameId === params.frame?.id)) choosers.delete(k);
    }
    for (const l of listeners) l(tab, method, params);
  });
}

/**
 * After a service-worker restart: let go of the attachments the journal says the previous worker made
 * (Chrome keeps them; this worker knows nothing of their turns), and keep honouring the user's cancels.
 */
export async function cleanSlate() {
  const saved = await chrome.storage.session.get(["debugJournal", "debugCancelled"]);
  const live = new Set((await chrome.tabs.query({})).map((t) => t.id));
  for (const tab of (saved.debugCancelled ?? []) as number[]) if (live.has(tab)) cancelled.add(tab);
  for (const tab of (saved.debugJournal ?? []) as number[]) await chrome.debugger.detach({ tabId: tab }).catch(() => {});
  await journal();
}
