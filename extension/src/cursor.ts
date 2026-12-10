/**
 * The agent's cursor (docs/architecture.md, Cursor): what a person watching the browser sees while an agent
 * acts. An arrow glides to each point abu sends input to, a ring marks a press (a diamond for the right button,
 * two rings for a double click), a drag grabs and lets go, a scroll pulses its way, and a tag shows the session.
 *
 * Drawing is fire-and-forget and never on the input's path: its commands go straight to chrome.debugger with a
 * short timeout of their own (cdp() would reset the attachment on a timeout) and every failure is dropped. It
 * lives in its own isolated world in the top frame, in a popover (the top layer: above modal dialogs and
 * fullscreen) that is aria-hidden and pointer-events: none, so snapshots and hit tests pass through it; the
 * settle observer skips it (observe.ts), and page.screenshot hides it while it captures.
 */
import { generation, onCdpEvent, openDialog } from "./debugger";
import { getPolicy } from "./policy";

export type Act =
  | { kind: "click"; x: number; y: number; button?: string; count?: number }
  | { kind: "hover" | "type"; x: number; y: number }
  | { kind: "drag"; x: number; y: number; to_x: number; to_y: number }
  | { kind: "scroll"; x: number; y: number; dir: "up" | "down" | "left" | "right" };

type Paint = Act | { kind: "hide" } | { kind: "show" };

/** The cursor's world per tab: made for the top document of one attachment, dropped when either changes. */
const worlds = new Map<number, { gen: number; ctx: Promise<number> }>();
/** Where the cursor was last sent in each tab: a new document's cursor glides on from there. */
const last = new Map<number, { x: number; y: number }>();
// A context id of another document can name a context of the next one (a new renderer counts from 1 again):
// the world is marked with this, and code that doesn't find the mark asks for a fresh world.
const MARK = crypto.randomUUID();

chrome.tabs.onRemoved.addListener((tab) => {
  worlds.delete(tab);
  last.delete(tab);
});
onCdpEvent((tab, method, p) => {
  if (method === "Page.frameNavigated" && !p.frame?.parentId) worlds.delete(tab);
});

// Off by config, and never while a JS dialog freezes the page: its renderer would only queue the drawing.
const on = (tab: number) => getPolicy()?.cursor === true && !openDialog(tab);

/** One DevTools command that gives up after `ms` and leaves the attachment alone whatever happens. */
function quick<T = any>(tab: number, method: string, params: object, ms = 1000): Promise<T> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  return Promise.race([
    chrome.debugger.sendCommand({ tabId: tab }, method, params) as Promise<T>,
    new Promise<never>((_, reject) => (timer = setTimeout(() => reject(new Error("slow")), ms))),
  ]).finally(() => clearTimeout(timer));
}

function world(tab: number, fresh: boolean): Promise<number> {
  const w = worlds.get(tab);
  if (w && !fresh && w.gen === generation(tab)) return w.ctx;
  const ctx = (async () => {
    const top = (await quick(tab, "Page.getFrameTree", {})).frameTree.frame.id;
    const id = (await quick(tab, "Page.createIsolatedWorld", { frameId: top, worldName: "abu-cursor" })).executionContextId;
    await quick(tab, "Runtime.evaluate", { expression: `globalThis.__abuCursorMark = ${JSON.stringify(MARK)}`, contextId: id });
    return id as number;
  })();
  worlds.set(tab, { gen: generation(tab), ctx });
  ctx.catch(() => worlds.get(tab)?.ctx === ctx && worlds.delete(tab));
  return ctx;
}

/** Runs the painter in the cursor's world (a fresh one when the document changed); undefined if it couldn't. */
async function paint(tab: number, what: Paint, from: { x: number; y: number } | null, label: string, ms = 1000): Promise<unknown> {
  const expression = `globalThis.__abuCursorMark === ${JSON.stringify(MARK)} ? (${painter})(${JSON.stringify(what)}, ${JSON.stringify(from)}, ${JSON.stringify(label)}) : "elsewhere"`;
  for (const fresh of [false, true]) {
    try {
      const contextId = await world(tab, fresh);
      const r = await quick(tab, "Runtime.evaluate", { expression, contextId, returnByValue: true, awaitPromise: true }, ms);
      if (r.exceptionDetails) return undefined;
      if (r.result?.value !== "elsewhere") return r.result?.value;
    } catch (e) {
      if (e instanceof Error && e.message === "slow") return undefined;
    }
  }
  return undefined;
}

const tag = (session: string) => (session.length > 24 ? session.slice(0, 23) + "…" : session);

/** Shows `act` in the tab, if the cursor is on. Never waits, never throws. */
export function show(tab: number, session: string, act: Act) {
  if (!on(tab)) return;
  const from = last.get(tab) ?? null;
  last.set(tab, act.kind === "drag" ? { x: act.to_x, y: act.to_y } : { x: act.x, y: act.y });
  void paint(tab, act, from, tag(session)).catch(() => {});
}

/** Runs `capture` with the cursor out of the picture (at most 300 ms is spent hiding it; it shows again after). */
export async function hiddenDuring<T>(tab: number, capture: () => Promise<T>): Promise<T> {
  const hid = on(tab) && (await paint(tab, { kind: "hide" }, null, "", 300).catch(() => undefined)) === true;
  try {
    return await capture();
  } finally {
    if (hid) void paint(tab, { kind: "show" }, null, "").catch(() => {});
  }
}

/**
 * Runs in the page (the cursor's isolated world), stringified: it may use nothing from outside itself. Builds
 * the cursor once per document with DOM calls only (no markup, no <style>: CSP and Trusted Types allow it),
 * then animates transforms and opacity with the Web Animations API, which changes no attributes.
 */
function painter(a: Paint, from: { x: number; y: number } | null, label: string): unknown {
  const INK = "#d6125a"; // abu's mark colour (the screenshot labels use it too)
  const HALO = "rgba(255,255,255,.92)";
  const SVG = "http://www.w3.org/2000/svg";
  const g = globalThis as any;
  const css = (e: HTMLElement | SVGElement, props: Record<string, string>, important = false) => {
    for (const [k, v] of Object.entries(props)) e.style.setProperty(k, v, important ? "important" : "");
    return e;
  };
  const div = (parent: Node, props: Record<string, string>) => {
    const d = document.createElement("div");
    parent.appendChild(css(d, { position: "absolute", left: "0", top: "0", ...props }));
    return d;
  };
  const svg = (parent: Node, w: number, h: number, props: Record<string, string>) => {
    const s = document.createElementNS(SVG, "svg");
    s.setAttribute("width", String(w));
    s.setAttribute("height", String(h));
    s.setAttribute("viewBox", `0 0 ${w} ${h}`);
    parent.appendChild(css(s, { position: "absolute", overflow: "visible", ...props }));
    return s;
  };
  const shape = (parent: Element, tagName: string, attrs: Record<string, string>) => {
    const e = document.createElementNS(SVG, tagName);
    for (const [k, v] of Object.entries(attrs)) e.setAttribute(k, v);
    parent.appendChild(e);
    return e;
  };

  let s = g.__abuCursor;
  if (a.kind === "hide" || a.kind === "show") {
    if (!s || !s.host.isConnected) {
      // drawn by a world abu lost (its worker restarted): nothing can move it any more
      for (const old of document.querySelectorAll("[abu-cursor]")) old.remove();
      return false;
    }
    s.stage.style.display = a.kind === "hide" ? "none" : "";
    if (a.kind === "show") return true;
    // one frame for the change to be drawn, but never long
    return new Promise((done) => {
      requestAnimationFrame(() => done(true));
      setTimeout(() => done(true), 100);
    });
  }

  if (!s || !s.host.isConnected) {
    for (const old of document.querySelectorAll("[abu-cursor]")) old.remove();
    const host = document.createElement("div");
    host.setAttribute("abu-cursor", "");
    host.setAttribute("aria-hidden", "true");
    host.setAttribute("popover", "manual");
    host.inert = true;
    css(host, {
      all: "initial", display: "block", position: "fixed", inset: "0", width: "auto", height: "auto", margin: "0",
      padding: "0", border: "0", background: "transparent", overflow: "visible", "pointer-events": "none",
      "z-index": "2147483647", contain: "strict", "max-width": "none", "max-height": "none",
    }, true);
    const root = host.attachShadow({ mode: "closed" });
    const stage = div(root, { inset: "0", overflow: "hidden", "pointer-events": "none" });
    const fx = div(stage, { inset: "0" });
    const cur = div(stage, { "will-change": "transform", transform: "translate(-200px, -200px)" });
    // the grab: a soft disc under the tip while a drag holds the button
    const grab = div(cur, { width: "26px", height: "26px", margin: "-13px 0 0 -13px", "border-radius": "50%",
      background: INK, opacity: "0", "box-shadow": `0 0 0 1.5px ${HALO}` });
    const tip = div(cur, { "transform-origin": "0 0" });
    const arrow = svg(tip, 24, 26, { left: "-3px", top: "-2px", filter: "drop-shadow(0 1.5px 2px rgba(0,0,0,.35))" });
    const ARROW = "M3 2 L3 20.6 L7.9 16 L11.3 23.6 L14.8 22.1 L11.5 14.7 L18.2 14.7 Z";
    shape(arrow, "path", { d: ARROW, fill: "none", stroke: "rgba(0,0,0,.38)", "stroke-width": "3.6", "stroke-linejoin": "round" });
    shape(arrow, "path", { d: ARROW, fill: INK, stroke: "#fff", "stroke-width": "1.6", "stroke-linejoin": "round" });
    const name = div(cur, {
      left: "15px", top: "21px", display: "flex", "align-items": "center", gap: "5px", "white-space": "nowrap",
      padding: "3px 7px 3px 6px", "border-radius": "3px 9px 9px 9px", background: INK, color: "#fff",
      font: "600 11px/14px ui-monospace, 'SF Mono', 'JetBrains Mono', Menlo, Consolas, monospace",
      "letter-spacing": ".01em", "box-shadow": `0 0 0 1px ${HALO}, 0 3px 10px rgba(0,0,0,.28)`, "-webkit-font-smoothing": "antialiased",
    });
    const dot = document.createElement("span");
    css(dot, { width: "5px", height: "5px", "border-radius": "50%", background: "#fff", display: "block", flex: "none" });
    const text = document.createElement("span");
    name.append(dot, text);
    const reshow = () => {
      // last in the top layer: above a modal dialog or a fullscreen element that came after it
      try {
        if (host.matches(":popover-open")) host.hidePopover();
        host.showPopover();
      } catch {}
    };
    document.addEventListener("fullscreenchange", reshow);
    s = g.__abuCursor = { host, stage, fx, cur, grab, tip, name, dot, text, reshow, idle: 0, fade: null, x: NaN, y: NaN };
    document.documentElement.appendChild(host); // the one change the page's own observers can see
  }

  // --- where it is and where it goes ---
  const T = (x: number, y: number) => `translate(${x}px, ${y}px)`;
  s.reshow();
  clearTimeout(s.idle);
  s.fade?.cancel();
  s.fade = null;
  if (s.text.textContent !== label) s.text.textContent = label;
  let x0 = s.x, y0 = s.y;
  if (Number.isNaN(x0)) {
    // new here: in from where the last page left it, or from up and to the left
    x0 = from?.x ?? a.x - 70;
    y0 = from?.y ?? a.y - 56;
    s.stage.animate([{ opacity: 0 }, { opacity: 1 }], { duration: 180, easing: "ease-out" });
  } else {
    const m = new DOMMatrixReadOnly(getComputedStyle(s.cur).transform); // mid-glide: from where it is now
    if (m.e || m.f) [x0, y0] = [m.e, m.f];
  }
  const end = a.kind === "drag" ? [a.to_x, a.to_y] : [a.x, a.y];
  const travel = (ax: number, ay: number, bx: number, by: number) => Math.min(460, Math.max(170, 130 + Math.hypot(bx - ax, by - ay) * 0.32));
  const EASE = "cubic-bezier(.22,.8,.26,1)";
  const keys: Keyframe[] = [{ transform: T(x0, y0), offset: 0, easing: EASE }];
  let t = travel(x0, y0, a.x, a.y); // when the cursor is at the action's point
  let total = t;
  let release = 0;
  if (a.kind === "drag") {
    release = t + 90 + travel(a.x, a.y, a.to_x, a.to_y) * 1.25;
    total = release;
    keys.push({ transform: T(a.x, a.y), offset: t / total }, { transform: T(a.x, a.y), offset: (t + 90) / total, easing: "cubic-bezier(.45,0,.3,1)" });
  }
  keys.push({ transform: T(end[0], end[1]), offset: 1 });
  s.cur.style.transform = T(end[0], end[1]);
  s.cur.getAnimations().forEach((x: Animation) => x.cancel());
  s.cur.animate(keys, { duration: total });
  [s.x, s.y] = end;

  // the tag stays on screen: to the left near the right edge, above near the bottom
  const w = s.name.offsetWidth || 120;
  css(s.name, { left: end[0] + 15 + w > innerWidth - 4 ? `${-w - 8}px` : "15px", top: end[1] + 44 > innerHeight ? "-30px" : "21px" });

  // --- the action itself ---
  const once = (e: HTMLElement | SVGElement, k: Keyframe[], o: KeyframeAnimationOptions) => {
    const an = e.animate(k, { fill: "both", ...o });
    an.onfinish = an.oncancel = () => e.remove();
  };
  const press = (at: number, hold = 0) => {
    const d = 230 + hold;
    s.tip.animate([{ transform: "scale(1)" }, { transform: "scale(.8)", offset: 90 / d }, { transform: "scale(.8)", offset: (90 + hold) / d }, { transform: "scale(1)" }],
      { duration: d, delay: at, easing: "ease-out" });
  };
  const ring = (x: number, y: number, at: number, diamond = false, size = 38) => {
    const r = div(s.fx, { left: `${x}px`, top: `${y}px`, width: `${size}px`, height: `${size}px`, margin: `${-size / 2}px 0 0 ${-size / 2}px`,
      "box-sizing": "border-box", border: `2.5px solid ${INK}`, "border-radius": diamond ? "7px" : "50%",
      "box-shadow": `0 0 0 1px ${HALO}, inset 0 0 0 1px ${HALO}`, opacity: "0" });
    const turn = diamond ? " rotate(45deg)" : "";
    once(r, [{ opacity: 0, transform: `scale(.2)${turn}` }, { opacity: 1, transform: `scale(.34)${turn}`, offset: 0.06 },
      { opacity: 0, transform: `scale(1.3)${turn}` }], { duration: 560, delay: at, easing: "cubic-bezier(.2,.7,.3,1)" });
  };
  s.dot.animate([{ transform: "scale(1)", opacity: 1 }, { transform: "scale(1.7)", opacity: 0.55 }, { transform: "scale(1)", opacity: 1 }],
    { duration: 420, delay: t, easing: "ease-in-out" });

  if (a.kind === "click") {
    const n = Math.max(1, Math.min(3, a.count ?? 1));
    for (let i = 0; i < n; i++) {
      press(t + i * 120);
      ring(a.x, a.y, t + i * 120, a.button === "right", i ? 30 : 38);
    }
    if (a.button === "middle") ring(a.x, a.y, t + 60, false, 22);
  } else if (a.kind === "hover") {
    const h = div(s.fx, { left: `${a.x}px`, top: `${a.y}px`, width: "44px", height: "44px", margin: "-22px 0 0 -22px", "border-radius": "50%",
      background: INK, opacity: "0" });
    once(h, [{ opacity: 0, transform: "scale(.3)" }, { opacity: 0.22, transform: "scale(.7)", offset: 0.3 }, { opacity: 0, transform: "scale(1.15)" }],
      { duration: 650, delay: t - 60, easing: "ease-out" });
  } else if (a.kind === "type") {
    press(t);
    ring(a.x, a.y, t);
    // a caret beside the tip, blinking: keys are going in
    const c = div(s.fx, { left: `${a.x - 9}px`, top: `${a.y - 9}px`, width: "2.5px", height: "18px", "border-radius": "1px", background: INK,
      "box-shadow": `0 0 0 1px ${HALO}`, opacity: "0" });
    once(c, [0, 1, 1, 0, 1, 1, 0, 1, 1, 0].map((o) => ({ opacity: o })), { duration: 1300, delay: t + 120, easing: "steps(1, end)" });
  } else if (a.kind === "drag") {
    press(t, release - t - 140);
    s.grab.animate([{ opacity: 0, transform: "scale(.3)" }, { opacity: 0.3, transform: "scale(1)", offset: 0.25 }, { opacity: 0.3, transform: "scale(1)", offset: 0.85 },
      { opacity: 0, transform: "scale(.3)" }], { duration: release - t + 60, delay: t, easing: "ease-out" });
    ring(a.to_x, a.to_y, release, false, 34);
  } else if (a.kind === "scroll") {
    // two chevrons running the way the page goes
    const fwd = a.dir === "down" || a.dir === "right", side = a.dir === "left" || a.dir === "right";
    for (let i = 0; i < 2; i++) {
      const [w, h] = side ? [12, 22] : [22, 12];
      const at = side ? { left: `${a.x + (fwd ? 26 : -38)}px`, top: `${a.y - 11}px` } : { left: `${a.x - 11}px`, top: `${a.y + (fwd ? 26 : -38)}px` };
      const v = svg(s.fx, w, h, { ...at, opacity: "0" });
      const pts = side ? (fwd ? "3,3 9,11 3,19" : "9,3 3,11 9,19") : fwd ? "3,3 11,9 19,3" : "3,9 11,3 19,9";
      shape(v, "polyline", { points: pts, fill: "none", stroke: "#fff", "stroke-width": "5", "stroke-linecap": "round", "stroke-linejoin": "round" });
      shape(v, "polyline", { points: pts, fill: "none", stroke: INK, "stroke-width": "2.6", "stroke-linecap": "round", "stroke-linejoin": "round" });
      const d = fwd ? 16 : -16, move = (k: number) => (side ? `translateX(${d * k}px)` : `translateY(${d * k}px)`);
      once(v, [{ opacity: 0, transform: move(0) }, { opacity: 1, transform: move(0.35), offset: 0.3 },
        { opacity: 0, transform: move(1) }], { duration: 520, delay: t + i * 130, easing: "ease-out" });
    }
  }

  // idle for a while: fade out (the next action brings it back)
  s.idle = setTimeout(() => {
    s.fade = s.stage.animate([{ opacity: 1 }, { opacity: 0 }], { duration: 700, fill: "forwards", easing: "ease-in" });
  }, total + 15000);
  return true;
}
