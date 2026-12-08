/**
 * Elements behind refs: resolving a ref (stale checks, frame policy), calling into the page in an isolated
 * world (page code can't see or touch it), aiming a click, and the `expect` guards.
 */
import { fail } from "./errors";
import { cdp, generation, openDialog } from "./debugger";
import { allows } from "./policy";
import * as refs from "./refs";

export const DIALOG = Symbol("dialog");

/** Resolves with the promise, or with DIALOG as soon as a JavaScript dialog is open in the tab. */
export function orDialog<T>(tab: number, p: Promise<T>): Promise<T | typeof DIALOG> {
  return new Promise((resolve, reject) => {
    const check = () => openDialog(tab) && (clearInterval(iv), resolve(DIALOG));
    const iv = setInterval(check, 25);
    check();
    p.then((v) => (clearInterval(iv), resolve(v)), (e) => (clearInterval(iv), reject(e)));
  });
}

/** A CDP command that gives up with dialog_open when a dialog blocks the page (the renderer would hang). */
export async function send<T = any>(tab: number, method: string, params: object = {}): Promise<T> {
  const r = await orDialog(tab, cdp<T>(tab, method, params));
  if (r === DIALOG) fail("dialog_open", "a JavaScript dialog blocks the page: answer it with dialog.answer");
  return r as T;
}

export const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

/**
 * Keeps the tab rendering at full rate while an action runs. Chrome throttles a background tab's frames to
 * about one a second, so wheel scrolls and frame-driven page updates would land seconds late; a screencast
 * (tiny, almost never sending a frame) makes the tab render like a visible one. Returns the stop.
 */
export async function live(tab: number): Promise<() => Promise<void>> {
  const params = { format: "jpeg", quality: 1, maxWidth: 16, maxHeight: 16, everyNthFrame: 1000 };
  const on = await cdp(tab, "Page.startScreencast", params).then(() => true, () => false); // browser-side: never blocked by a dialog
  return () => (on ? cdp(tab, "Page.stopScreencast").then(() => {}, () => {}) : Promise.resolve());
}

export interface Frame { id: string; parentId?: string; url: string; loaderId: string; origin: string }

/** The tab's same-process frames (cross-site frames run elsewhere and aren't listed). */
export async function frames(tab: number): Promise<Map<string, Frame>> {
  const out = new Map<string, Frame>();
  const walk = (t: any) => {
    const f = t.frame;
    out.set(f.id, { id: f.id, parentId: f.parentId, url: f.url + (f.urlFragment ?? ""), loaderId: f.loaderId, origin: f.securityOrigin });
    for (const c of t.childFrames ?? []) walk(c);
  };
  walk((await send(tab, "Page.getFrameTree")).frameTree);
  return out;
}

export const mainFrame = (fs: Map<string, Frame>) => [...fs.values()].find((f) => !f.parentId)!;

/** Site policy for a frame; about:blank and about:srcdoc frames are their parent's. */
export function frameAllowed(f: Frame, fs: Map<string, Frame>): boolean {
  if (f.url.startsWith("about:") && f.parentId && fs.has(f.parentId)) return frameAllowed(fs.get(f.parentId)!, fs);
  return allows(f.url);
}

const worlds = new Map<string, number>();

async function world(tab: number, frameId: string, loaderId: string, fresh = false): Promise<number> {
  const k = `${tab}|${generation(tab)}|${frameId}|${loaderId}`;
  if (fresh || !worlds.has(k)) {
    const r = await send(tab, "Page.createIsolatedWorld", { frameId, worldName: "abu" });
    worlds.set(k, r.executionContextId);
  }
  return worlds.get(k)!;
}

/** Shared helpers for code run in the page's isolated world. */
const LIB = String.raw`
const TEXT_TYPES = ['text', 'search', 'email', 'password', 'number', 'tel', 'url'];
const plain = el => el.tagName === 'TEXTAREA' || (el.tagName === 'INPUT' && TEXT_TYPES.includes(el.type));
const rich = el => !['INPUT', 'TEXTAREA', 'SELECT'].includes(el.tagName) && (el.isContentEditable || el.getAttribute('role') === 'textbox');
const takes = n => plain(n) || n.isContentEditable;
const deepActive = () => { let a = document.activeElement; while (a && a.shadowRoot && a.shadowRoot.activeElement) a = a.shadowRoot.activeElement; return a; };
const within = (el, n) => { for (; n; n = n.parentNode || n.host) if (n === el) return true; return false; };
// The control that really takes the text: the field itself, or the input or editable part inside a wrapper.
const box = el => {
  if (!el || plain(el) || el.isContentEditable || !rich(el)) return el;
  const a = deepActive();
  if (a && within(el, a) && takes(a)) return a;
  return [...el.querySelectorAll('input, textarea, [contenteditable]:not([contenteditable=false])')].find(takes) || el;
};
const read = el => plain(el) ? el.value : el.isContentEditable ? el.innerText : null;
const canon = s => String(s).replace(/[\u200b-\u200d\u2060\ufeff]/g, '').replace(/[\u2018\u2019\u201a\u201b]/g, "'")
  .replace(/[\u201c\u201d\u201e\u201f]/g, '"').replace(/[^\S\n]+/g, ' ').replace(/\s*\n\s*/g, '\n').trim();
const TEXT_FIELDS = 'input:not([type=hidden]):not([type=button]):not([type=submit]):not([type=reset]):not([type=checkbox])'
  + ':not([type=radio]):not([type=file]):not([type=image]):not([type=range]):not([type=color]), textarea, '
  + '[contenteditable]:not([contenteditable=false]), [role=textbox]';
const fields = n => { const all = [...n.querySelectorAll(TEXT_FIELDS)]; return all.filter(f => !all.some(g => g !== f && g.contains(f))); };
// The form or composer box an element belongs to (Auren's same_box): its form; else for a text field the
// largest box around it with no other text field, and for anything else that field's box when the nearest
// box around it that holds a text field holds exactly one (and that one has no form).
const formOf = el => {
  if (el.form) return el.form;
  let field = el.matches(TEXT_FIELDS) ? el : null;
  if (!field) {
    let p = el.parentElement;
    while (p && !fields(p).length) p = p.parentElement;
    const fs = p ? fields(p) : [];
    if (fs.length !== 1 || fs[0].form) return null;
    field = fs[0];
  }
  let b = field;
  for (let p = field.parentElement; p && fields(p).length === 1; p = p.parentElement) b = p;
  return b;
};
`;

const fn = (body: string) => `function(...args) {${LIB}\nreturn (${body}).apply(this, args); }`;

export interface Target extends refs.Ref { frame: Frame }

/** Calls `body` (a function source) on the element in the isolated world; by value unless `byValue` is false. */
export async function callOn<T = any>(tab: number, t: Target, body: string, args: unknown[] = [], byValue = true): Promise<T> {
  let obj: any;
  for (const fresh of [false, true]) {
    const ctx = await world(tab, t.frameId, t.loaderId, fresh);
    obj = await send(tab, "DOM.resolveNode", { backendNodeId: t.backendNodeId, executionContextId: ctx, objectGroup: "abu" }).catch((e) => e);
    if (!(obj instanceof Error)) break;
    if ((obj as any).code === "dialog_open") throw obj;
  }
  if (obj instanceof Error) fail("stale_ref", "the element is no longer on the page: take a new snapshot");
  const r = await send(tab, "Runtime.callFunctionOn", {
    objectId: obj.object.objectId,
    functionDeclaration: fn(body),
    arguments: args.map((a: any) => (a && typeof a === "object" && "objectId" in a ? { objectId: a.objectId } : { value: a })),
    returnByValue: byValue,
    awaitPromise: true,
  });
  if (r.exceptionDetails) fail("cdp_error", "a page script of abu failed", undefined, { detail: String(r.exceptionDetails.exception?.description ?? r.exceptionDetails.text).slice(0, 300), untrusted: true });
  return byValue ? r.result.value : r.result;
}

/** Evaluates `body` (a function source, called with no arguments) in a frame's isolated world; by value unless `byValue` is false. */
export async function inFrame<T = any>(tab: number, f: Frame, body: string, byValue = true): Promise<T> {
  for (const fresh of [false, true]) {
    const contextId = await world(tab, f.id, f.loaderId, fresh);
    const r = await send(tab, "Runtime.evaluate", { expression: `(${fn(body)})()`, contextId, returnByValue: byValue, awaitPromise: true, objectGroup: "abu" }).catch((e) => e);
    if (r instanceof Error) {
      if (fresh || (r as any).code === "dialog_open") throw r;
      continue;
    }
    if (r.exceptionDetails) fail("cdp_error", "a page script of abu failed");
    return byValue ? r.result.value : r.result;
  }
  throw new Error("unreachable");
}

const stale = (): never => fail("stale_ref", "the element is no longer on the page: take a new snapshot");

/** The ref's element, if it is still the one the snapshot showed: same document, same role and name. */
export async function resolve(tab: number, ref: unknown, fs?: Map<string, Frame>): Promise<Target> {
  if (typeof ref !== "string" || !ref) fail("bad_request", "ref must be a ref from a snapshot, like e12");
  const r = refs.lookup(tab, ref as string) ?? stale();
  fs ??= await frames(tab);
  const f = fs.get(r.frameId);
  if (!f || f.loaderId !== r.loaderId) stale();
  if (!frameAllowed(f!, fs)) fail("blocked_site", "the element's frame is blocked by the site lists");
  const ax = await send(tab, "Accessibility.getPartialAXTree", { backendNodeId: r.backendNodeId, fetchRelatives: false }).catch((e) => {
    if (e.code === "dialog_open") throw e;
    return null;
  });
  const n = ax?.nodes?.find((x: any) => x.backendDOMNodeId === r.backendNodeId);
  if (!n || (n.role?.value ?? "") !== r.role || String(n.name?.value ?? "") !== r.name) stale();
  return { ...r, frame: f! };
}

/**
 * A point in the visible part of the element (top-level viewport, CSS px), after scrolling it into view, with
 * the size of that part and the page's scroll offset (`sx`, `sy`).
 */
export async function visiblePoint(tab: number, t: Target): Promise<{ x: number; y: number; w: number; h: number; sx: number; sy: number }> {
  await send(tab, "DOM.scrollIntoViewIfNeeded", { backendNodeId: t.backendNodeId }).catch((e) => {
    if (e.code === "dialog_open") throw e;
  });
  const q = await send(tab, "DOM.getContentQuads", { backendNodeId: t.backendNodeId }).catch((e) => {
    if (e.code === "dialog_open") throw e;
    return { quads: [] };
  });
  const vp = (await send(tab, "Page.getLayoutMetrics")).cssVisualViewport;
  let best: { x: number; y: number; w: number; h: number; sx: number; sy: number } | null = null;
  for (const quad of q.quads as number[][]) {
    const xs = [quad[0], quad[2], quad[4], quad[6]], ys = [quad[1], quad[3], quad[5], quad[7]];
    const left = Math.max(Math.min(...xs), 0), right = Math.min(Math.max(...xs), vp.clientWidth);
    const top = Math.max(Math.min(...ys), 0), bottom = Math.min(Math.max(...ys), vp.clientHeight);
    const w = right - left, h = bottom - top;
    if (w >= 1 && h >= 1 && (!best || w * h > best.w * best.h)) best = { x: (left + right) / 2, y: (top + bottom) / 2, w, h, sx: vp.pageX, sy: vp.pageY };
  }
  return best ?? fail("not_hit", "the element isn't visible on the page (hidden, empty or off-screen)", "no");
}

/**
 * Whether a real pointer lands on the element or inside it (shadow roots included). (x, y) are document
 * coordinates of the top frame (viewport point plus scroll offset): what DOM.getNodeForLocation takes.
 */
export async function hits(tab: number, t: Target, x: number, y: number): Promise<boolean> {
  const hit = await send(tab, "DOM.getNodeForLocation", { x: Math.round(x), y: Math.round(y), includeUserAgentShadowDOM: false }).catch((e) => {
    if (e.code === "dialog_open") throw e;
    return null;
  });
  if (!hit || hit.frameId !== t.frameId) return false;
  if (hit.backendNodeId === t.backendNodeId) return true;
  const ctx = await world(tab, t.frameId, t.loaderId);
  const h = await send(tab, "DOM.resolveNode", { backendNodeId: hit.backendNodeId, executionContextId: ctx, objectGroup: "abu" }).catch(() => null);
  return Boolean(h) && (await callOn(tab, t, "function(h) { return within(this, h); }", [h.object]));
}

/** Click point: centre of the visible part, which must be the element's. */
export async function aim(tab: number, t: Target) {
  const p = await visiblePoint(tab, t);
  if (!(await hits(tab, t, p.x + p.sx, p.y + p.sy))) fail("not_hit", "something else covers the element at its click point", "no");
  return p;
}

/** Facts page.inspect reports and the guards check. Values of password fields never leave this function's caller. */
export async function facts(tab: number, t: Target) {
  const f = await callOn<{ editable: boolean; search: boolean; value: string | null; password: boolean }>(tab, t, `function() {
    const el = box(this) || this;
    const words = [el.type, el.name, el.id, el.getAttribute('role'), el.getAttribute('aria-label'), el.getAttribute('placeholder'),
      el.form && el.form.getAttribute('role'), el.form && el.form.getAttribute('action')].filter(Boolean).join(' ').toLowerCase();
    const search = el.type === 'search' || /\\b(search|searchbox|query|find)\\b/.test(words) || el.name === 'q' || !!el.closest('[role=search]');
    const value = el.tagName === 'SELECT' ? [...el.selectedOptions].map(o => o.label).join(', ') : read(el);
    return {editable: plain(el) || el.isContentEditable || el.getAttribute('role') === 'textbox', search, value,
      password: el.tagName === 'INPUT' && el.type === 'password'};
  }`);
  if (t.role === "searchbox") f.search = true;
  return f;
}

/** An opaque id of the element's form or composer box (equal for elements that belong together), or null. */
export async function formId(tab: number, t: Target): Promise<string | null> {
  const r = await callOn(tab, t, "function() { return formOf(this); }", [], false);
  if (!r?.objectId) return null;
  const d = await send(tab, "DOM.describeNode", { objectId: r.objectId });
  return `f${d.node.backendNodeId}`;
}

export interface Expect { url?: string; name?: string; field?: string; value?: string; same_form?: boolean }

const guard = (which: string, message: string, actual?: unknown): never =>
  fail("expect_failed", message, "no", actual === undefined ? { guard: which } : { guard: which, actual, untrusted: true });

/** Checks `expect` right before input is sent (inside the tab's queue). */
export async function checkExpect(tab: number, expect: Expect | undefined, target: Target | null, fs: Map<string, Frame>) {
  if (!expect) return;
  if (typeof expect !== "object") fail("bad_request", "expect must be an object");
  if (expect.url !== undefined) {
    const url = (await chrome.tabs.get(tab)).url ?? "";
    if (url !== expect.url) guard("url", "the tab's URL isn't the expected one", url);
  }
  if (expect.name !== undefined) {
    if (!target) fail("bad_request", "expect.name needs a ref");
    if (target!.name !== expect.name) guard("name", "the element's name isn't the expected one", target!.name);
  }
  if (expect.value !== undefined && expect.field === undefined) fail("bad_request", "expect.value needs expect.field");
  if (expect.same_form && (!target || expect.field === undefined)) fail("bad_request", "expect.same_form needs a ref and expect.field");
  if (expect.field === undefined) return;
  const field = await resolve(tab, expect.field, fs);
  if (expect.value !== undefined) {
    const v = await callOn<{ value: string | null; password: boolean; rich: boolean }>(tab, field, `function() {
      const el = box(this); const value = el ? read(el) : null;
      return {value, password: !!el && el.tagName === 'INPUT' && el.type === 'password', rich: !!el && !plain(el)};
    }`);
    const same = v.value !== null && (v.rich ? canonJs(v.value) === canonJs(expect.value) : v.value === expect.value);
    if (!same) guard("value", "the field doesn't hold the expected text", v.password ? undefined : v.value);
  }
  if (expect.same_form) {
    const [a, b] = [await formId(tab, target!), await formId(tab, field)];
    if (!a || a !== b) guard("same_form", "the element and the field don't belong to the same form");
  }
}

/** The same whitespace and quote folding the page-side `canon` does. */
export const canonJs = (s: string) =>
  s.replace(/[\u200b-\u200d\u2060\ufeff]/g, "").replace(/[\u2018\u2019\u201a\u201b]/g, "'").replace(/[\u201c\u201d\u201e\u201f]/g, '"')
    .replace(/[^\S\n]+/g, " ").replace(/\s*\n\s*/g, "\n").trim();
