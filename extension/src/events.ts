/** Navigation, load and download events, pushed to the host (docs/protocol.md, Events). */
import { emit } from "./link";
import { anyHeld, sessionOf, load } from "./tabs";

export function watch() {
  const nav = (sameDocument: boolean) => async (d: { tabId: number; frameId: number; url: string }) => {
    if (d.frameId !== 0) return;
    await load();
    const s = sessionOf(d.tabId);
    if (s) emit("page.navigated", { tab: d.tabId, url: d.url, same_document: sameDocument, untrusted: true }, s);
  };
  chrome.webNavigation.onCommitted.addListener(nav(false));
  chrome.webNavigation.onHistoryStateUpdated.addListener(nav(true));
  chrome.webNavigation.onReferenceFragmentUpdated.addListener(nav(true));
  chrome.webNavigation.onCompleted.addListener(async (d) => {
    if (d.frameId !== 0) return;
    await load();
    const s = sessionOf(d.tabId);
    if (!s) return;
    const title = await chrome.tabs.get(d.tabId).then((t) => t.title ?? "", () => "");
    emit("page.loaded", { tab: d.tabId, url: d.url, title, untrusted: true }, s);
  });
  chrome.downloads.onCreated.addListener((d) => {
    recorded = recorded.then(async () => {
      await load();
      if (!anyHeld()) return; // the user's own download: not abu's to report
      const ids = await agentDownloads();
      ids.push(d.id);
      await chrome.storage.session.set({ agentDownloads: ids.slice(-200) });
    }).catch(() => {});
  });
  chrome.downloads.onChanged.addListener(async (delta) => {
    const state = delta.state?.current;
    if (state !== "complete" && state !== "interrupted") return;
    await recorded;
    if (!(await agentDownloads()).includes(delta.id)) return;
    const [item] = await chrome.downloads.search({ id: delta.id });
    if (!item) return;
    if (state === "complete") {
      emit("download.finished", { id: item.id, url: shortUrl(item.finalUrl || item.url), path: item.filename, bytes: item.fileSize, mime: item.mime, untrusted: true });
    } else {
      emit("download.failed", { id: item.id, url: shortUrl(item.finalUrl || item.url), error: item.error ?? "interrupted", untrusted: true });
    }
  });
}

// Downloads that started while some session held a tab, oldest first. Only these are reported: the rest are
// the user's own, and their history (paths, signed URLs) is none of an agent's business.
let recorded: Promise<void> = Promise.resolve();
const agentDownloads = async () => ((await chrome.storage.session.get("agentDownloads")).agentDownloads ?? []) as number[];

/** A download URL without its query, fragment or data: payload (they can hold tokens), at most 300 characters. */
export function shortUrl(url: string): string {
  if (url.startsWith("data:")) return url.slice(0, Math.min(100, url.search(/[,;]|$/))) + ",…";
  const cut = url.search(/[?#]/);
  return (cut < 0 ? url : url.slice(0, cut) + "?…").slice(0, 300);
}

/** Facts about a download still running that say why it may not finish by itself. */
export function stuck(i: chrome.downloads.DownloadItem): Record<string, unknown> {
  const out: Record<string, unknown> = {};
  if (i.state !== "in_progress") return out;
  if (i.danger && i.danger !== "safe" && i.danger !== "accepted") out.danger = i.danger;
  if (i.paused) out.paused = true;
  if (out.danger || out.paused || !i.filename) {
    out.note = "the browser is holding this download: it may be waiting for the user (a download warning or a save dialog)";
  }
  return out;
}

/** The newest 20 downloads that started while an agent was at work (since `since`, if given). */
export async function list(since?: number) {
  await recorded;
  const after = typeof since === "number" ? since * 1000 : -Infinity;
  const items = (await Promise.all((await agentDownloads()).map((id) => chrome.downloads.search({ id }).then((r) => r[0]))))
    .filter((i) => i && Date.parse(i.startTime) > after)
    .reverse()
    .slice(0, 20);
  return {
    downloads: items.map((i) => ({
      id: i.id, url: shortUrl(i.finalUrl || i.url), path: i.filename, state: i.state, bytes: i.fileSize, mime: i.mime,
      ended: i.endTime ? Math.floor(Date.parse(i.endTime) / 1000) : null, ...stuck(i),
    })),
    untrusted: true,
  };
}
