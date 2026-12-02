import { writeText } from "@tauri-apps/plugin-clipboard-manager";
// Small DOM helpers shared by every view.

type Attrs = Record<string, unknown> & { class?: string; style?: string };
type Child = Node | string | number | null | undefined | false;

/** Creates an element: h("div", { class: "x", onclick }, "text", child). */
export function h<K extends keyof HTMLElementTagNameMap>(tag: K, attrs: Attrs | null = null, ...children: (Child | Child[])[]): HTMLElementTagNameMap[K] {
  const el = document.createElement(tag);
  if (attrs) {
    for (const [k, v] of Object.entries(attrs)) {
      if (v === undefined || v === null || v === false) continue;
      if (k.startsWith("on") && typeof v === "function") {
        el.addEventListener(k.slice(2).toLowerCase(), v as EventListener);
      } else if (k === "class") {
        el.className = String(v);
      } else if (k === "style") {
        el.setAttribute("style", String(v));
      } else if (k === "dataset" && typeof v === "object") {
        Object.assign(el.dataset, v);
      } else if (k in el && typeof v !== "string") {
        (el as unknown as Record<string, unknown>)[k] = v;
      } else if (k === "value" || k === "checked" || k === "disabled" || k === "selected") {
        (el as unknown as Record<string, unknown>)[k] = v;
      } else {
        el.setAttribute(k, v === true ? "" : String(v));
      }
    }
  }
  for (const c of children.flat()) {
    if (c === null || c === undefined || c === false) continue;
    el.append(c instanceof Node ? c : document.createTextNode(String(c)));
  }
  return el;
}

/** append() that skips null/false (DOM append would insert the text "null"). */
export function put(el: Element, ...kids: (Node | string | null | undefined | false)[]) {
  el.replaceChildren(...(kids.filter((k) => k !== null && k !== undefined && k !== false) as (Node | string)[]));
}

export function clear(el: Element) {
  while (el.firstChild) el.removeChild(el.firstChild);
}

export const isMac = navigator.userAgent.includes("Mac");
export const modKey = isMac ? "⌘" : "Ctrl";

export function errText(e: unknown): string {
  if (typeof e === "string") return e;
  if (e instanceof Error) return e.message;
  try {
    return JSON.stringify(e);
  } catch {
    return String(e);
  }
}

let toastBox: HTMLElement | null = null;

export function toast(msg: string, kind: "info" | "ok" | "warn" | "error" = "info", ms = 3500) {
  if (!toastBox) {
    toastBox = h("div", { class: "toasts" });
    document.body.append(toastBox);
  }
  const t = h("div", { class: `toast toast-${kind}` }, msg);
  toastBox.append(t);
  setTimeout(() => t.classList.add("out"), ms);
  setTimeout(() => t.remove(), ms + 400);
}

export interface MenuItem {
  label: string;
  hint?: string;
  danger?: boolean;
  disabled?: boolean;
  action?: () => void;
  sep?: boolean;
}

let openMenu: HTMLElement | null = null;

export function closeMenu() {
  openMenu?.remove();
  openMenu = null;
}

/** Context menu at the mouse position (or under an element). */
export function showMenu(x: number, y: number, items: MenuItem[]) {
  closeMenu();
  const m = h(
    "div",
    { class: "menu" },
    items.map((it) =>
      it.sep
        ? h("div", { class: "menu-sep" })
        : h(
            "button",
            {
              class: `menu-item${it.danger ? " danger" : ""}`,
              disabled: !!it.disabled,
              onclick: () => {
                closeMenu();
                it.action?.();
              },
            },
            h("span", null, it.label),
            it.hint ? h("span", { class: "menu-hint" }, it.hint) : null,
          ),
    ),
  );
  document.body.append(m);
  const r = m.getBoundingClientRect();
  m.style.left = `${Math.min(x, window.innerWidth - r.width - 6)}px`;
  m.style.top = `${Math.min(y, window.innerHeight - r.height - 6)}px`;
  openMenu = m;
}

document.addEventListener("mousedown", (e) => {
  if (openMenu && !openMenu.contains(e.target as Node)) closeMenu();
});
document.addEventListener("keydown", (e) => {
  if (e.key === "Escape") closeMenu();
});

export function debounce<T extends unknown[]>(fn: (...a: T) => void, ms: number) {
  let t: number | undefined;
  return (...a: T) => {
    clearTimeout(t);
    t = window.setTimeout(() => fn(...a), ms);
  };
}

/** Copies through the native clipboard (Tauri plugin): unlike navigator.clipboard it works after an
 *  `await` (no user-activation requirement in WKWebView/WebView2). Falls back to execCommand. */
export async function copyText(text: string, what = "") {
  const done = what ? `${what}을(를) 복사했습니다.` : "클립보드에 복사했습니다.";
  try {
    await writeText(text);
    toast(done, "ok", 1500);
    return;
  } catch (e) {
    console.warn("native clipboard failed", e);
  }
  const ta = h("textarea", { style: "position:fixed;left:-9999px" });
  ta.value = text;
  document.body.append(ta);
  ta.select();
  const ok = document.execCommand("copy");
  ta.remove();
  if (ok) toast(done, "ok", 1500);
  else toast("복사하지 못했습니다. 텍스트를 직접 선택해 복사하세요.", "error");
}

export function fmtMs(ms: number) {
  if (ms < 1000) return `${ms}ms`;
  if (ms < 60_000) return `${(ms / 1000).toFixed(2)}s`;
  return `${Math.floor(ms / 60000)}m ${Math.round((ms % 60000) / 1000)}s`;
}

/** " (DB 실행 12ms · 행 읽기 1.20s)" from [label, ms] pairs; empty when there is nothing to show. */
export function fmtPhases(parts: [string, number][]) {
  const shown = parts.filter(([, ms]) => ms >= 0);
  return shown.length ? ` (${shown.map(([l, ms]) => `${l} ${fmtMs(Math.round(ms))}`).join(" · ")})` : "";
}

export function fmtTime(ts: number) {
  const d = new Date(ts);
  const p = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}`;
}

/** Makes a splitter drag change a size. */
export function dragSplit(handle: HTMLElement, dir: "x" | "y", onMove: (delta: number) => void, onEnd?: () => void) {
  handle.addEventListener("mousedown", (e) => {
    e.preventDefault();
    let last = dir === "x" ? e.clientX : e.clientY;
    // While dragging, iframes (report preview) must not swallow the mouse (body.resizing-* CSS).
    document.body.classList.add(dir === "x" ? "resizing-x" : "resizing-y");
    // Moves are applied once per frame: layout (e.g. a report page) is redone at most that often.
    let pending = 0;
    let frame = 0;
    const flush = () => {
      frame = 0;
      if (pending) onMove(pending);
      pending = 0;
    };
    const move = (ev: MouseEvent) => {
      const cur = dir === "x" ? ev.clientX : ev.clientY;
      pending += cur - last;
      last = cur;
      if (!frame) frame = requestAnimationFrame(flush);
    };
    const up = () => {
      if (frame) cancelAnimationFrame(frame);
      flush();
      document.removeEventListener("mousemove", move);
      document.removeEventListener("mouseup", up);
      document.body.classList.remove("resizing-x", "resizing-y");
      onEnd?.();
    };
    document.addEventListener("mousemove", move);
    document.addEventListener("mouseup", up);
  });
}

export const icons = {
  /** App logo (white "쿼" on mint), same strokes as src-tauri/icons. */
  logo: `<svg viewBox="100 100 824 824" width="16" height="16"><rect x="100" y="100" width="824" height="824" rx="185" fill="var(--logo)"/><path d="M250 240H600V455M250 355H600M235 605H605M420 605V790M780 215V810M705 555H780" fill="none" stroke="var(--logo-fg)" stroke-width="82" stroke-linecap="round" stroke-linejoin="round"/></svg>`,
  report: `<svg viewBox="0 0 16 16" width="14" height="14"><rect x="2.5" y="1.5" width="11" height="13" rx="1.5" fill="none" stroke="currentColor" stroke-width="1.3"/><path d="M5 11.5v-2M8 11.5v-4.5M11 11.5v-3" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/><path d="M5 4.5h6" stroke="currentColor" stroke-width="1.2" stroke-linecap="round"/></svg>`,
  artifact: `<svg viewBox="0 0 16 16" width="14" height="14"><rect x="1.5" y="2.5" width="13" height="11" rx="1.5" fill="none" stroke="currentColor" stroke-width="1.3"/><path d="M1.5 5.5h13" stroke="currentColor" stroke-width="1.2"/><path d="M6.5 7.8 4.6 9.6l1.9 1.8M9.5 7.8l1.9 1.8-1.9 1.8" fill="none" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round"/></svg>`,
  more: `<svg viewBox="0 0 16 16" width="14" height="14"><circle cx="3.5" cy="8" r="1.3" fill="currentColor"/><circle cx="8" cy="8" r="1.3" fill="currentColor"/><circle cx="12.5" cy="8" r="1.3" fill="currentColor"/></svg>`,
  trash: `<svg viewBox="0 0 16 16" width="14" height="14"><path d="M2.5 4h11M6 4V2.5h4V4M4 4l.7 9.5h6.6L12 4M6.6 6.5v5M9.4 6.5v5" fill="none" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round"/></svg>`,
  db: `<svg viewBox="0 0 16 16" width="14" height="14"><ellipse cx="8" cy="3.5" rx="5.5" ry="2" fill="none" stroke="currentColor" stroke-width="1.3"/><path d="M2.5 3.5v9c0 1.1 2.5 2 5.5 2s5.5-.9 5.5-2v-9M2.5 8c0 1.1 2.5 2 5.5 2s5.5-.9 5.5-2" fill="none" stroke="currentColor" stroke-width="1.3"/></svg>`,
  table: `<svg viewBox="0 0 16 16" width="14" height="14"><rect x="2" y="3" width="12" height="10" rx="1.5" fill="none" stroke="currentColor" stroke-width="1.3"/><path d="M2 6.5h12M6 6.5V13" stroke="currentColor" stroke-width="1.3"/></svg>`,
  view: `<svg viewBox="0 0 16 16" width="14" height="14"><path d="M1.5 8s2.5-4.5 6.5-4.5S14.5 8 14.5 8 12 12.5 8 12.5 1.5 8 1.5 8z" fill="none" stroke="currentColor" stroke-width="1.3"/><circle cx="8" cy="8" r="2" fill="currentColor"/></svg>`,
  folder: `<svg viewBox="0 0 16 16" width="14" height="14"><path d="M1.5 4.5a1 1 0 0 1 1-1h3.3l1.5 1.5h6.2a1 1 0 0 1 1 1v6.5a1 1 0 0 1-1 1h-11a1 1 0 0 1-1-1z" fill="none" stroke="currentColor" stroke-width="1.3"/></svg>`,
  schema: `<svg viewBox="0 0 16 16" width="14" height="14"><rect x="2" y="2" width="5" height="5" rx="1" fill="none" stroke="currentColor" stroke-width="1.3"/><rect x="9" y="9" width="5" height="5" rx="1" fill="none" stroke="currentColor" stroke-width="1.3"/><path d="M4.5 7v4.5H9" fill="none" stroke="currentColor" stroke-width="1.3"/></svg>`,
  col: `<svg viewBox="0 0 16 16" width="12" height="12"><rect x="5" y="2" width="6" height="12" rx="1" fill="none" stroke="currentColor" stroke-width="1.3"/></svg>`,
  key: `<svg viewBox="0 0 16 16" width="12" height="12"><circle cx="5" cy="8" r="3" fill="none" stroke="currentColor" stroke-width="1.5"/><path d="M8 8h6.5M12 8v2.5M14 8v2" stroke="currentColor" stroke-width="1.5"/></svg>`,
  play: `<svg viewBox="0 0 16 16" width="14" height="14"><path d="M4 2.5v11l9-5.5z" fill="currentColor"/></svg>`,
  playAll: `<svg viewBox="0 0 16 16" width="14" height="14"><path d="M2 2.5v11l6-5.5zM8.5 2.5v11l6-5.5z" fill="currentColor"/></svg>`,
  stop: `<svg viewBox="0 0 16 16" width="14" height="14"><rect x="3.5" y="3.5" width="9" height="9" rx="1" fill="currentColor"/></svg>`,
  plus: `<svg viewBox="0 0 16 16" width="14" height="14"><path d="M8 2.5v11M2.5 8h11" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/></svg>`,
  close: `<svg viewBox="0 0 16 16" width="12" height="12"><path d="M3.5 3.5l9 9M12.5 3.5l-9 9" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/></svg>`,
  gear: `<svg viewBox="0 0 16 16" width="15" height="15"><circle cx="8" cy="8" r="2.3" fill="none" stroke="currentColor" stroke-width="1.4"/><path d="M8 1.5v2M8 12.5v2M1.5 8h2M12.5 8h2M3.4 3.4l1.4 1.4M11.2 11.2l1.4 1.4M3.4 12.6l1.4-1.4M11.2 4.8l1.4-1.4" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/></svg>`,
  palette: `<svg viewBox="0 0 16 16" width="15" height="15"><path d="M8 1.8a6.2 6.2 0 1 0 0 12.4c1 0 1.4-.6 1.4-1.2 0-.9-.8-1.1-.8-1.9 0-.6.5-1.1 1.2-1.1h1.6A3 3 0 0 0 14.2 7 6 6 0 0 0 8 1.8z" fill="none" stroke="currentColor" stroke-width="1.3"/><circle cx="5" cy="6.5" r="1" fill="currentColor"/><circle cx="8" cy="4.6" r="1" fill="currentColor"/><circle cx="11" cy="6.3" r="1" fill="currentColor"/></svg>`,
  history: `<svg viewBox="0 0 16 16" width="15" height="15"><path d="M2.5 8a5.5 5.5 0 1 0 1.6-3.9M2.5 2.5v2.8h2.8" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/><path d="M8 5v3.3l2.2 1.4" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/></svg>`,
  plug: `<svg viewBox="0 0 16 16" width="15" height="15"><path d="M6 1.5v3M10 1.5v3M4 4.5h8v3a4 4 0 0 1-8 0zM8 11.5v3" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/></svg>`,
  ai: `<svg viewBox="0 0 16 16" width="15" height="15"><path d="M8 1.5l1.6 4.2 4.4 1.3-4.4 1.4L8 12.6 6.4 8.4 2 7l4.4-1.3z" fill="currentColor"/><circle cx="13" cy="13" r="1.3" fill="currentColor"/></svg>`,
  format: `<svg viewBox="0 0 16 16" width="15" height="15"><path d="M2 3.5h12M5 6.5h9M5 9.5h9M2 12.5h12" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/></svg>`,
  refresh: `<svg viewBox="0 0 16 16" width="14" height="14"><path d="M13.5 8A5.5 5.5 0 1 1 11.9 4.1M13.5 2.5v2.8h-2.8" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/></svg>`,
  chev: `<svg viewBox="0 0 16 16" width="10" height="10"><path d="M6 3.5l4.5 4.5L6 12.5" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/></svg>`,
  save: `<svg viewBox="0 0 16 16" width="15" height="15"><path d="M3 2.5h8l2.5 2.5v8.5H3z M5.5 2.5v3h5v-3M5 13.5V9.5h6v4" fill="none" stroke="currentColor" stroke-width="1.3"/></svg>`,
  open: `<svg viewBox="0 0 16 16" width="15" height="15"><path d="M1.5 4.5a1 1 0 0 1 1-1h3.3l1.5 1.5h5.2a1 1 0 0 1 1 1V7M2 13l2-5.5h10.5L12.5 13z" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round"/></svg>`,
  star: `<svg viewBox="0 0 16 16" width="13" height="13"><path d="M8 1.8l1.9 3.9 4.3.6-3.1 3 .7 4.3L8 11.6l-3.8 2 .7-4.3-3.1-3 4.3-.6z" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round"/></svg>`,
  starFill: `<svg viewBox="0 0 16 16" width="13" height="13"><path d="M8 1.8l1.9 3.9 4.3.6-3.1 3 .7 4.3L8 11.6l-3.8 2 .7-4.3-3.1-3 4.3-.6z" fill="currentColor" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round"/></svg>`,
  folderPlus: `<svg viewBox="0 0 16 16" width="14" height="14"><path d="M1.5 4.5a1 1 0 0 1 1-1h3.3l1.5 1.5h6.2a1 1 0 0 1 1 1v6.5a1 1 0 0 1-1 1h-11a1 1 0 0 1-1-1z" fill="none" stroke="currentColor" stroke-width="1.3"/><path d="M8 7.3v4M6 9.3h4" stroke="currentColor" stroke-width="1.3" stroke-linecap="round"/></svg>`,
  vtabs: `<svg viewBox="0 0 16 16" width="14" height="14"><rect x="1.8" y="2.5" width="12.4" height="11" rx="1.5" fill="none" stroke="currentColor" stroke-width="1.3"/><path d="M6 2.5v11M3.3 5h1.4M3.3 7.3h1.4M3.3 9.6h1.4" stroke="currentColor" stroke-width="1.3" stroke-linecap="round"/></svg>`,
  htabs: `<svg viewBox="0 0 16 16" width="14" height="14"><rect x="1.8" y="2.5" width="12.4" height="11" rx="1.5" fill="none" stroke="currentColor" stroke-width="1.3"/><path d="M1.8 6h12.4M5.5 2.5V6M9.2 2.5V6" stroke="currentColor" stroke-width="1.3"/></svg>`,
  group: `<svg viewBox="0 0 16 16" width="14" height="14"><path d="M2 4.5h12M2 4.5v8h12v-8M4.5 2h7" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round"/><path d="M4.5 7.5h7M4.5 10h5" stroke="currentColor" stroke-width="1.3" stroke-linecap="round"/></svg>`,
  collapse: `<svg viewBox="0 0 16 16" width="13" height="13"><path d="M8.5 3.5L4 8l4.5 4.5M13 3.5L8.5 8l4.5 4.5" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/></svg>`,
  expand: `<svg viewBox="0 0 16 16" width="13" height="13"><path d="M7.5 3.5L12 8l-4.5 4.5M3 3.5L7.5 8 3 12.5" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/></svg>`,
  pulse: `<svg viewBox="0 0 16 16" width="15" height="15"><path d="M1.5 8.5h3l1.8-4.5 3 9 2-6 1.2 1.5h2" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/></svg>`,
  plan: `<svg viewBox="0 0 16 16" width="14" height="14"><rect x="1.5" y="2" width="5" height="3" rx="0.8" fill="none" stroke="currentColor" stroke-width="1.3"/><rect x="5.5" y="7" width="5" height="3" rx="0.8" fill="none" stroke="currentColor" stroke-width="1.3"/><rect x="9.5" y="12" width="5" height="3" rx="0.8" fill="none" stroke="currentColor" stroke-width="1.3" transform="translate(0 -1)"/><path d="M4 5v3.5h1.5M8 10v3h1.5" fill="none" stroke="currentColor" stroke-width="1.3"/></svg>`,
  download: `<svg viewBox="0 0 16 16" width="14" height="14"><path d="M8 2v8.5M4.5 7.5L8 11l3.5-3.5M2.5 13.5h11" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/></svg>`,
};

export function icon(name: keyof typeof icons, cls = "ic"): HTMLElement {
  const s = h("span", { class: cls });
  s.innerHTML = icons[name];
  return s;
}
