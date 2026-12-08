/** Navigation, load and download events, pushed to the host (docs/protocol.md, Events). */
import { emit } from "./link";
import { sessionOf, load } from "./tabs";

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
  chrome.downloads.onChanged.addListener(async (delta) => {
    const state = delta.state?.current;
    if (state !== "complete" && state !== "interrupted") return;
    const [item] = await chrome.downloads.search({ id: delta.id });
    if (!item) return;
    if (state === "complete") {
      emit("download.finished", { id: item.id, url: item.finalUrl || item.url, path: item.filename, bytes: item.fileSize, mime: item.mime, untrusted: true });
    } else {
      emit("download.failed", { id: item.id, url: item.finalUrl || item.url, error: item.error ?? "interrupted", untrusted: true });
    }
  });
}

export async function list(since?: number) {
  const query: chrome.downloads.DownloadQuery = { orderBy: ["-startTime"], limit: 100 };
  if (typeof since === "number") query.startedAfter = new Date(since * 1000).toISOString();
  const items = await chrome.downloads.search(query);
  return {
    downloads: items.map((i) => ({
      id: i.id, url: i.finalUrl || i.url, path: i.filename, state: i.state, bytes: i.fileSize, mime: i.mime,
      ended: i.endTime ? Math.floor(Date.parse(i.endTime) / 1000) : null,
    })),
    untrusted: true,
  };
}
