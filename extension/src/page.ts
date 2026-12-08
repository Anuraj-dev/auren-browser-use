/**
 * The page methods and the common path every page and input method takes: the tab's queue, the hold, the
 * site policy, the debugger, and no work while a JavaScript dialog blocks the page.
 */
import { acting, fail } from "./errors";
import * as debug from "./debugger";
import * as el from "./element";
import { baseline, DEFAULT, observe, settle, take, watch } from "./observe";
import { allows } from "./policy";
import { inTab } from "./queue";
import * as refs from "./refs";
import * as tabs from "./tabs";

type P = Record<string, any>;

/**
 * Runs page work on a held tab the policy allows, inside its queue, with the debugger attached. `acts`:
 * the work sends input, so the tab is kept rendering (element.live) until its observation is taken.
 */
export function withPage<T>(tab: number, session: string, work: () => Promise<T>, acts = false): Promise<T> {
  return inTab(tab, async () => {
    const t = await tabs.held(tab, session);
    el.checkPage(t.url || t.pendingUrl || "");
    await debug.attach(tab, session);
    if (debug.openDialog(tab)) fail("dialog_open", "a JavaScript dialog blocks the page: answer it with dialog.answer");
    const stop = acts ? await el.live(tab) : null;
    try {
      return await work();
    } finally {
      await stop?.();
      el.release(tab);
    }
  });
}

const page = async (tab: number) => {
  const t = await chrome.tabs.get(tab);
  return { url: t.url ?? "", title: t.title ?? "" };
};

export function navigate(tab: number, session: string, p: P) {
  const action = p.url !== undefined ? "url" : p.action;
  if (action === "url" ? typeof p.url !== "string" || !p.url : !["back", "forward", "reload"].includes(action)) {
    fail("bad_request", "page.navigate needs a url, or action back, forward or reload");
  }
  if (action === "url" && !allows(p.url)) fail("blocked_site", "that site is blocked by the site lists, or isn't http(s)");
  return acting(async (sent) => {
    const w = await watch(tab);
    let expectNav = true;
    await el.gate(tab, session);
    if (action === "url") {
      sent();
      expectNav = Boolean((await el.send(tab, "Page.navigate", { url: p.url })).loaderId); // none: same-document
    } else if (action === "reload") {
      sent();
      await el.send(tab, "Page.reload");
    } else {
      const h = await el.send(tab, "Page.getNavigationHistory");
      const entry = h.entries[h.currentIndex + (action === "back" ? -1 : 1)];
      if (!entry) w.stop(), fail("bad_request", `there's no page to go ${action} to`);
      await el.gate(tab, session);
      sent();
      await el.send(tab, "Page.navigateToHistoryEntry", { entryId: entry.id });
    }
    const settled = await settle(tab, w, expectNav);
    return { ...(await page(tab)), observation: await observe(session, tab, settled), untrusted: true };
  });
}

export async function snapshot(tab: number, session: string, p: P) {
  const max = p.max_chars ?? DEFAULT.max_chars;
  if (typeof max !== "number" || !(max >= 100)) fail("bad_request", "max_chars must be a number of at least 100");
  const { snap, revision } = await take(session, tab, { interactive: p.interactive === true, max_chars: Math.floor(max) });
  return { ...(await page(tab)), snapshot: snap.text, revision, refs: snap.refs, truncated: snap.truncated, untrusted: true };
}

export async function inspect(tab: number, _session: string, p: P) {
  const t = await el.resolve(tab, p.ref);
  const f = await el.facts(tab, t);
  const out: Record<string, unknown> = { role: t.shown, name: t.name, editable: f.editable, search: f.search, untrusted: true };
  if (!f.password && f.value !== null) out.value = f.value;
  const form = await el.formId(tab, t);
  if (form) out.form = form;
  if (!(await el.unchanged(tab, [t.frame]))) el.navigated(); // what was read may be another document's
  return out;
}

function base64(buf: ArrayBuffer): string {
  const u = new Uint8Array(buf);
  let s = "";
  for (let i = 0; i < u.length; i += 0x8000) s += String.fromCharCode(...u.subarray(i, i + 0x8000));
  return btoa(s);
}

/** The viewport as an image, at most 4096 px on its long side; `labels` draws the last snapshot's refs on it. */
export async function screenshot(tab: number, session: string, p: P) {
  const format = p.format ?? "png";
  if (format !== "png" && format !== "jpeg") fail("bad_request", "format must be png or jpeg");
  const quality = Math.max(0, Math.min(100, Number(p.quality ?? 80)));
  const doc = el.mainFrame(await el.gate(tab, session)).loaderId;
  const shot = await el.send(tab, "Page.captureScreenshot", format === "jpeg" ? { format, quality } : { format });
  await sameDocument(tab, session, doc);
  const mime = `image/${format}`;
  const bitmap = await createImageBitmap(await (await fetch(`data:${mime};base64,${shot.data}`)).blob());
  try {
    return await draw(tab, session, p, shot.data, mime, bitmap, quality);
  } finally {
    bitmap.close();
  }
}

/** The capture is of the page the gate allowed only if no other document came in meanwhile. */
async function sameDocument(tab: number, session: string, doc: string) {
  if (el.mainFrame(await el.gate(tab, session)).loaderId !== doc) el.navigated();
}

async function draw(tab: number, session: string, p: P, data: string, mime: string, bitmap: ImageBitmap, quality: number) {
  const scale = Math.min(1, 4096 / Math.max(bitmap.width, bitmap.height));
  const b = p.labels ? baseline(session, tab) : undefined;
  if (scale === 1 && !p.labels) return { data, mime, width: bitmap.width, height: bitmap.height };
  const W = Math.round(bitmap.width * scale), H = Math.round(bitmap.height * scale);
  const canvas = new OffscreenCanvas(W, H);
  const g = canvas.getContext("2d")!;
  g.drawImage(bitmap, 0, 0, W, H);
  if (b) {
    const vp = (await el.send(tab, "Page.getLayoutMetrics")).cssVisualViewport;
    const k = W / vp.clientWidth;
    g.font = `bold ${Math.round(11 * k)}px sans-serif`;
    g.lineWidth = Math.max(1, k);
    for (const ref of Object.keys(b.refs)) {
      const r = refs.lookup(tab, ref);
      const q = r && (await el.send(tab, "DOM.getContentQuads", { backendNodeId: r.backendNodeId }).catch(() => null));
      const quad: number[] | undefined = q?.quads?.[0];
      if (!quad) continue;
      const xs = [quad[0], quad[2], quad[4], quad[6]], ys = [quad[1], quad[3], quad[5], quad[7]];
      const [x, y, w, h] = [Math.min(...xs) * k, Math.min(...ys) * k, (Math.max(...xs) - Math.min(...xs)) * k, (Math.max(...ys) - Math.min(...ys)) * k];
      if (x + w < 0 || y + h < 0 || x > W || y > H) continue;
      g.strokeStyle = "#d6125a";
      g.strokeRect(x, y, w, h);
      const tw = g.measureText(ref).width + 4 * k, th = 14 * k;
      const lx = Math.max(0, Math.min(x, W - tw)), ly = y - th >= 0 ? y - th : Math.max(0, y);
      g.fillStyle = "#d6125a";
      g.fillRect(lx, ly, tw, th);
      g.fillStyle = "#fff";
      g.fillText(ref, lx + 2 * k, ly + th - 3 * k);
    }
  }
  const blob = await canvas.convertToBlob({ type: mime, quality: quality / 100 });
  const out: Record<string, unknown> = { data: base64(await blob.arrayBuffer()), mime, width: W, height: H };
  if (p.labels) out.revision = b?.revision ?? null;
  return out;
}

export async function evaluate(tab: number, session: string, p: P) {
  if (typeof p.expression !== "string") fail("bad_request", "page.eval needs an expression");
  const doc = el.mainFrame(await el.gate(tab, session)).loaderId;
  const r = await el.send(tab, "Runtime.evaluate", { expression: p.expression, returnByValue: true, awaitPromise: true });
  await sameDocument(tab, session, doc);
  if (r.exceptionDetails) {
    const detail = String(r.exceptionDetails.exception?.description ?? r.exceptionDetails.text).slice(0, 500);
    fail("cdp_error", "the expression threw", undefined, { exception: detail, untrusted: true });
  }
  return { value: r.result.value ?? null, untrusted: true };
}

/** Answers outside the queue (work queued behind the dialog is blocked until it's answered), then observes in it. */
export async function answer(tab: number, session: string, p: P) {
  const t = await tabs.held(tab, session);
  el.checkPage(t.url ?? ""); // a dialog of a page that may not be acted on isn't answered either
  if (t.url === "about:blank" && debug.openDialog(tab)) {
    // judged by its origin (maybe its opener's), read browser-side: the dialog blocks the page itself
    const id = (await chrome.debugger.getTargets()).find((x) => x.tabId === tab && x.type === "page")?.id ?? "";
    const main = { id, url: t.url, loaderId: "", origin: await el.inheritedOrigin(tab, id) };
    if (!el.frameAllowed(main, new Map())) fail("blocked_site", "this site is blocked by the site lists");
  }
  const w = await watch(tab);
  try {
    await debug.answerDialog(tab, String(p.dialog), p.accept, p.text);
  } catch (e) {
    w.stop();
    throw e;
  }
  return acting(async (sent) => {
    sent();
    return inTab(tab, async () => {
      await debug.attach(tab, session).catch(() => {}); // a "Leave site?" answered yes: the tab may be gone
      const stop = await el.live(tab);
      try {
        const settled = await settle(tab, w);
        return { observation: await observe(session, tab, settled), untrusted: true };
      } finally {
        await stop();
      }
    });
  });
}
