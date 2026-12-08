/**
 * chrome.debugger lifecycle: attach on demand, focus emulation (background tabs act focused), dialog and
 * file-chooser interception, detach at turn.end or when idle, and the user's Cancel always wins.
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
let counter = 0;

type Listener = (tab: number, method: string, params: any) => void;
const listeners = new Set<Listener>();
/** Lets other modules (the page model) follow CDP events. Returns a function that stops it. */
export function onCdpEvent(l: Listener): () => void {
  listeners.add(l);
  return () => listeners.delete(l);
}

/** Counts attachments of a tab: what an earlier attachment created (isolated worlds) is gone in a new one. */
export const generation = (tab: number) => generations.get(tab) ?? 0;

export async function cdp<T = any>(tab: number, method: string, params: object = {}): Promise<T> {
  try {
    return (await chrome.debugger.sendCommand({ tabId: tab }, method, params)) as T;
  } catch (e) {
    const msg = String(e instanceof Error ? e.message : e);
    if (/not attached|detached/i.test(msg)) attached.delete(tab);
    return fail("cdp_error", `${method} failed: ${msg.slice(0, 200)}`);
  }
}

/** Attaches if needed and counts this as page work for the session's turn. */
export async function attach(tab: number, session: string): Promise<void> {
  if (cancelled.has(tab)) fail("user_cancelled", "the user cancelled debugging in this tab: it can be used again after turn.end");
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
    await cdp(tab, "Page.enable");
    await cdp(tab, "Emulation.setFocusEmulationEnabled", { enabled: true });
    await cdp(tab, "Page.setInterceptFileChooserDialog", { enabled: true });
  }
  if (!turns.has(session)) turns.set(session, new Set());
  turns.get(session)!.add(tab);
  touch(tab);
}

/** Restarts the tab's idle timer. Only page work calls this (not heartbeats or status). */
function touch(tab: number) {
  clearTimeout(idle.get(tab));
  const seconds = getPolicy()?.idle_detach ?? 30;
  idle.set(tab, setTimeout(() => inTab(tab, () => detach(tab)), seconds * 1000));
}

async function detach(tab: number): Promise<boolean> {
  clearTimeout(idle.get(tab));
  idle.delete(tab);
  if (!attached.delete(tab)) return false;
  await chrome.debugger.detach({ tabId: tab }).catch(() => {});
  return true;
}

/** A barrier: waits for the session's queued work, then detaches what it attached this turn. */
export async function turnEnd(session: string) {
  const tabs = [...(turns.get(session) ?? [])];
  turns.delete(session);
  const detached: number[] = [];
  for (const tab of tabs) {
    await inTab(tab, async () => {
      const holder = sessionOf(tab);
      if (holder && holder !== session) return; // handed to another session: its attachment now
      if (await detach(tab)) detached.push(tab);
    });
  }
  for (const tab of [...cancelled]) if (sessionOf(tab) === session || tabs.includes(tab)) cancelled.delete(tab);
  return { detached };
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
    clearTimeout(idle.get(tab));
    if (reason === "canceled_by_user") cancelled.add(tab);
    const holder = sessionOf(tab);
    if (holder) emit("debugger.detached", { tab, reason }, holder);
  });
  chrome.debugger.onEvent.addListener((source, method, params: any) => {
    const tab = source.tabId;
    if (tab === undefined) return;
    const holder = sessionOf(tab);
    if (method === "Page.javascriptDialogOpening") {
      const id = `d${++counter}`;
      dialogs.set(tab, { id, type: params.type });
      if (holder) emit("dialog.opened", { tab, dialog: id, type: params.type, message: params.message, default: params.defaultPrompt ?? "", untrusted: true }, holder);
    } else if (method === "Page.javascriptDialogClosed") {
      dialogs.delete(tab);
    } else if (method === "Page.fileChooserOpened") {
      const id = `c${++counter}`;
      for (const [k, c] of choosers) if (c.tab === tab) choosers.delete(k); // one open chooser per tab
      choosers.set(id, { tab, backendNodeId: params.backendNodeId, frameId: params.frameId, multiple: params.mode === "selectMultiple" });
      if (holder) emit("filechooser.opened", { tab, chooser: id, multiple: params.mode === "selectMultiple" }, holder);
    } else if (method === "Page.frameNavigated" && !params.frame?.parentId) {
      for (const [k, c] of choosers) if (c.tab === tab) choosers.delete(k);
    }
    for (const l of listeners) l(tab, method, params);
  });
}

/** After a service-worker restart: let go of attachments the previous worker left behind. */
export async function cleanSlate() {
  const targets = await chrome.debugger.getTargets();
  for (const t of targets) {
    if (t.attached && t.tabId !== undefined && t.extensionId === chrome.runtime.id) {
      await chrome.debugger.detach({ tabId: t.tabId }).catch(() => {});
    }
  }
}
