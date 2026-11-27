// Left panel: saved connections in a folder tree (nested folders, drag & drop, favorites) and,
// for open ones, the object tree (schemas / databases → tables & views → columns).
import { api, KIND_LABEL, schemaMode, type ConnConfig, type MetaColumn, type MetaTable } from "./ipc";
import { addColumns, closeConn, defaultScope, ensureOpen, ident, qualified, selectTop } from "./conns";
import { btn, confirmSimple, connectionDialog, modal, promptText, textViewer } from "./dialogs";
import { conn, on, reloadConns, state } from "./state";
import { activate, allTabs, insertSql, newTab } from "./workspace";
import { historyDialog } from "./panels";
import { monitorDialog } from "./monitor";
import { clear, copyText, errText, h, icon, showMenu, toast } from "./util";

const expanded = new Set<string>();
const schemas = new Map<string, string[]>(); // conn id → scopes
const tables = new Map<string, MetaTable[]>(); // conn:scope → tables
const columns = new Map<string, MetaColumn[]>(); // conn:scope:table → columns
const loading = new Set<string>();
const failed = new Map<string, string>();
const connecting = new Set<string>();
let treeEl: HTMLElement;
let filter = "";
/** ☆ filter: only favorite connections, inside their folders. */
let favOnly = localStorage.getItem("sqltree.favOnly") === "1";
let favBtn: HTMLButtonElement;
let dragging: { type: "conn"; id: string } | { type: "folder"; path: string } | null = null; // set once the pointer has moved

const baseName = (p: string) => p.slice(p.lastIndexOf("/") + 1);
const parentOf = (p: string) => (p.includes("/") ? p.slice(0, p.lastIndexOf("/")) : "");
const normFolder = (p: string) =>
  p
    .split("/")
    .map((s) => s.trim())
    .filter(Boolean)
    .join("/");
const join = (parent: string, name: string) => normFolder(parent ? `${parent}/${name}` : name);

export function initSidebar(root: HTMLElement) {
  const search = h("input", { class: "input input-sm side-search", placeholder: "연결·테이블 검색", spellcheck: false });
  search.addEventListener("input", () => {
    filter = search.value.trim().toLowerCase();
    paint();
  });
  treeEl = h("div", { class: "tree", tabindex: "0" });
  root.append(
    h(
      "div",
      { class: "side-head" },
      h("span", { class: "side-title" }, "연결"),
      h("div", { class: "grow" }),
      (favBtn = h("button", { class: "icon-btn fav-toggle", onclick: () => setFavOnly(!favOnly) })),
      h("button", { class: "icon-btn", title: "새 폴더", onclick: () => newFolder("") }, icon("folderPlus")),
      h("button", { class: "icon-btn", title: "새로고침", onclick: () => refreshAll() }, icon("refresh")),
      h("button", { class: "icon-btn", title: "새 연결", onclick: () => addConn() }, icon("plus")),
    ),
    h("div", { class: "side-search-wrap" }, search),
    treeEl,
  );
  paintFavBtn();
  initDrop();
  // Empty area of the tree: new folder / connection at the top level.
  treeEl.addEventListener("contextmenu", (e) => {
    if ((e.target as HTMLElement).closest(".node")) return;
    e.preventDefault();
    showMenu(e.clientX, e.clientY, [
      { label: "새 폴더…", action: () => newFolder("") },
      { label: "새 연결…", action: () => addConn() },
    ]);
  });
  on("conns", paint);
  on("open", () => {
    // Forget the tree of connections that closed.
    for (const id of [...schemas.keys()]) if (!state.open.has(id)) dropCache(id);
    paint();
  });
  on("connecting", (id) => (connecting.add(id as string), paint()));
  on("connecting-done", (id) => (connecting.delete(id as string), paint()));
  paint();
}

function paintFavBtn() {
  favBtn.classList.toggle("on", favOnly);
  favBtn.title = favOnly ? "즐겨찾기만 보는 중 — 눌러서 전체 보기" : "즐겨찾기만 보기";
  favBtn.replaceChildren(icon(favOnly ? "starFill" : "star"));
}

function setFavOnly(on: boolean) {
  favOnly = on;
  localStorage.setItem("sqltree.favOnly", on ? "1" : "0");
  paintFavBtn();
  paint();
}

async function toggleFavorite(c: ConnConfig) {
  const next = !c.favorite;
  c.favorite = next;
  paint();
  try {
    await api.connFavorite(c.id, next);
  } catch (e) {
    c.favorite = !next;
    paint();
    toast(errText(e), "error");
  }
}

async function newFolder(parent: string) {
  const name = await promptText("새 폴더", parent ? `'${parent}' 안에 만들 폴더 이름 (/ 로 여러 단계)` : "폴더 이름 (/ 로 여러 단계, 예: 운영/주문)");
  if (!name?.trim()) return;
  try {
    const p = await api.folderCreate(join(parent, name));
    // Show it: open the folder and its parents.
    for (let q = p; q; q = parentOf(q)) expanded.delete(`f:${q}:closed`);
    await reloadConns();
  } catch (e) {
    toast(errText(e), "error");
  }
}

async function renameFolder(path: string) {
  const name = await promptText("폴더 이름 바꾸기", "새 이름", baseName(path));
  if (!name?.trim() || normFolder(name) === baseName(path)) return;
  await moveFolder(path, join(parentOf(path), name));
}

async function moveFolder(path: string, to: string) {
  try {
    const wasClosed = expanded.has(`f:${path}:closed`);
    const p = await api.folderRename(path, to);
    if (wasClosed) expanded.add(`f:${p}:closed`);
    await reloadConns();
  } catch (e) {
    toast(errText(e), "error");
  }
}

async function moveConn(c: ConnConfig, folder: string) {
  try {
    await api.connMove([c.id], folder);
    for (let q = folder; q; q = parentOf(q)) expanded.delete(`f:${q}:closed`);
    await reloadConns();
  } catch (e) {
    toast(errText(e), "error");
  }
}

async function deleteFolder(path: string) {
  const n = state.conns.filter((c) => normFolder(c.folder) === path || normFolder(c.folder).startsWith(path + "/")).length;
  const subs = state.folders.filter((f) => f.startsWith(path + "/")).length;
  const where = parentOf(path) ? `'${parentOf(path)}'` : "최상위";
  const msg = n || subs ? `'${path}' 폴더를 삭제합니다.\n안에 있는 연결 ${n}개${subs ? `와 하위 폴더 ${subs}개` : ""}는 ${where}로 옮겨집니다 (연결은 지워지지 않습니다).` : `빈 폴더 '${path}'를 삭제합니다.`;
  if (!(await confirmSimple("폴더 삭제", msg, "삭제", true))) return;
  try {
    await api.folderDelete(path);
    await reloadConns();
  } catch (e) {
    toast(errText(e), "error");
  }
}

/** Folder picker for "이동…" (keyboard alternative to drag & drop). `exclude`: a folder being moved. */
function pickFolder(title: string, current: string, exclude?: string): Promise<string | null> {
  return new Promise((resolve) => {
    const sel = h("select", { class: "input", size: 12 });
    const opts = ["", ...state.folders].filter((f) => !exclude || (f !== exclude && !f.startsWith(exclude + "/")));
    for (const f of opts) {
      const depth = f ? f.split("/").length : 0;
      sel.append(h("option", { value: f, selected: f === current }, f ? `${"\u00a0\u00a0\u00a0".repeat(depth - 1)}📁 ${baseName(f)}` : "(최상위)"));
    }
    const m = modal(title, h("div", { class: "form" }, sel), [btn("취소", "btn-ghost", () => done(null)), btn("이동", "btn-primary", () => done(sel.value))], { width: 380, onCancel: () => done(null) });
    sel.addEventListener("dblclick", () => done(sel.value));
    let settled = false;
    function done(v: string | null) {
      if (settled) return;
      settled = true;
      m.close();
      resolve(v);
    }
    setTimeout(() => sel.focus(), 30);
  });
}

function folderMenu(e: MouseEvent, path: string) {
  e.preventDefault();
  e.stopPropagation();
  showMenu(e.clientX, e.clientY, [
    { label: "이 폴더에 새 연결…", action: () => connectionDialog(undefined, false, { folder: path }) },
    { label: "하위 폴더 만들기…", action: () => newFolder(path) },
    { sep: true, label: "" },
    { label: "이름 바꾸기…", action: () => renameFolder(path) },
    {
      label: "다른 폴더로 이동…",
      action: async () => {
        const to = await pickFolder(`'${baseName(path)}' 폴더 이동`, parentOf(path), path);
        if (to !== null && to !== parentOf(path)) moveFolder(path, join(to, baseName(path)));
      },
    },
    { sep: true, label: "" },
    { label: "삭제…", danger: true, action: () => deleteFolder(path) },
  ]);
}

/**
 * Drag & drop with plain mouse events (works the same in every webview): press on a
 * connection or folder row, move a few pixels, drop on
 * - a folder row → into that folder,
 * - a connection row → into that connection's folder,
 * - the empty area of the tree → top level.
 * Esc cancels. The tree scrolls when dragging near its top/bottom edge.
 */
type DragItem = { type: "conn"; id: string } | { type: "folder"; path: string };
let press: { x: number; y: number; what: DragItem; label: string } | null = null;
let ghost: HTMLElement | null = null;
let dropTarget: string | null = null; // folder path ("" = top level), null = not droppable here
let scrollTimer = 0;
let suppressClick = false;

function dropAllowed(what: DragItem, folder: string) {
  if (what.type === "conn") {
    const c = conn(what.id);
    return !!c && normFolder(c.folder) !== folder;
  }
  const p = what.path;
  return folder !== p && !folder.startsWith(p + "/") && parentOf(p) !== folder;
}

function clearMarks() {
  treeEl.querySelectorAll(".drop-on").forEach((n) => n.classList.remove("drop-on"));
  treeEl.classList.remove("drop-root");
}

function endDrag() {
  press = null;
  dragging = null;
  dropTarget = null;
  ghost?.remove();
  ghost = null;
  clearInterval(scrollTimer);
  scrollTimer = 0;
  clearMarks();
  document.body.classList.remove("tree-dragging");
}

function trackTarget(x: number, y: number) {
  clearMarks();
  dropTarget = null;
  if (!dragging) return;
  const under = document.elementFromPoint(x, y) as HTMLElement | null;
  if (!under || !treeEl.contains(under)) return;
  const n = under.closest<HTMLElement>("[data-drop]");
  const folder = n?.dataset.drop ?? "";
  if (!dropAllowed(dragging, folder)) return;
  dropTarget = folder;
  const folderRow = folder ? treeEl.querySelector<HTMLElement>(`.node.folder[data-drop="${CSS.escape(folder)}"]`) : null;
  if (folderRow) folderRow.classList.add("drop-on");
  else treeEl.classList.add("drop-root");
}

function initDrop() {
  let last = { x: 0, y: 0 };
  document.addEventListener("mousemove", (e) => {
    if (!press) return;
    last = { x: e.clientX, y: e.clientY };
    if (!dragging) {
      if (Math.hypot(e.clientX - press.x, e.clientY - press.y) < 5) return;
      dragging = press.what;
      ghost = h("div", { class: "tree-ghost" }, icon(press.what.type === "folder" ? "folder" : "db"), press.label);
      document.body.append(ghost);
      document.body.classList.add("tree-dragging");
      // Auto-scroll near the edges while the pointer rests there.
      scrollTimer = window.setInterval(() => {
        const r = treeEl.getBoundingClientRect();
        const edge = 28;
        if (last.y < r.top + edge && last.y > r.top - 40) treeEl.scrollTop -= 12;
        else if (last.y > r.bottom - edge && last.y < r.bottom + 40) treeEl.scrollTop += 12;
        else return;
        trackTarget(last.x, last.y);
      }, 30);
    }
    e.preventDefault();
    ghost!.style.transform = `translate(${e.clientX + 12}px, ${e.clientY + 8}px)`;
    trackTarget(e.clientX, e.clientY);
  });
  document.addEventListener("mouseup", () => {
    if (!press) return;
    const what = dragging;
    const target = dropTarget;
    if (what) suppressClick = true; // the click that follows a drag must not toggle the row
    endDrag();
    if (!what || target === null) return;
    if (what.type === "conn") {
      const c = conn(what.id);
      if (c) moveConn(c, target);
    } else moveFolder(what.path, join(target, baseName(what.path)));
  });
  document.addEventListener(
    "keydown",
    (e) => {
      if (e.key === "Escape" && press) {
        if (dragging) e.stopPropagation();
        endDrag();
      }
    },
    true,
  );
  treeEl.addEventListener(
    "click",
    (e) => {
      if (!suppressClick) return;
      suppressClick = false;
      e.stopPropagation();
      e.preventDefault();
    },
    true,
  );
  // A drag that ended outside the window: no mouseup reaches us.
  window.addEventListener("blur", endDrag);
}

function makeDraggable(el: HTMLElement, what: DragItem) {
  el.addEventListener("mousedown", (e) => {
    if (e.button !== 0 || (e.target as HTMLElement).closest(".star-btn")) return;
    suppressClick = false;
    const label = what.type === "conn" ? (conn(what.id)?.name ?? "") : baseName(what.path);
    press = { x: e.clientX, y: e.clientY, what, label };
  });
}

async function addConn() {
  const c = await connectionDialog();
  if (c) {
    expanded.add(`c:${c.id}`);
    paint();
  }
}

function dropCache(id: string) {
  schemas.delete(id);
  for (const m of [tables, columns]) for (const k of [...m.keys()]) if (k.startsWith(id + "\u0000")) m.delete(k);
}

function refreshAll() {
  for (const id of [...schemas.keys()]) dropCache(id);
  reloadConns();
  for (const id of state.open.keys()) if (expanded.has(`c:${id}`)) loadSchemas(conn(id)!);
}

const K = (...p: string[]) => p.join("\u0000");

async function loadSchemas(c: ConnConfig) {
  const key = `c:${c.id}`;
  if (loading.has(key)) return;
  loading.add(key);
  failed.delete(key);
  repaint();
  try {
    const list = await api.meta<string[]>(c.id, schemaMode(c.kind) === "catalog" ? "meta_catalogs" : "meta_schemas");
    const def = schemaMode(c.kind) === "catalog" ? defaultScope(c, state.open.get(c.id)).catalog : defaultScope(c, state.open.get(c.id)).schema;
    const sorted = [...new Set(list.filter(Boolean))].sort((a, b) => (a === def ? -1 : b === def ? 1 : a.localeCompare(b)));
    if (def && !sorted.includes(def)) sorted.unshift(def);
    schemas.set(c.id, sorted.length ? sorted : [""]);
    if (def || !sorted.length) expanded.add(`s:${K(c.id, def ?? "")}`);
    if (def || !sorted.length) loadTables(c, def ?? "");
  } catch (e) {
    failed.set(key, errText(e));
  } finally {
    loading.delete(key);
    repaint();
  }
}

function scopeArgs(c: ConnConfig, scope: string) {
  return schemaMode(c.kind) === "catalog" ? { catalog: scope, schema: "" } : { catalog: "", schema: scope };
}

async function loadTables(c: ConnConfig, scope: string) {
  const key = `s:${K(c.id, scope)}`;
  if (loading.has(key)) return;
  loading.add(key);
  failed.delete(key);
  repaint();
  try {
    const list = await api.meta<MetaTable[]>(c.id, "meta_tables", { ...scopeArgs(c, scope), types: ["TABLE", "VIEW", "BASE TABLE", "SYSTEM VIEW", "MATERIALIZED VIEW"] });
    list.sort((a, b) => a.name.localeCompare(b.name));
    tables.set(K(c.id, scope), list);
  } catch (e) {
    failed.set(key, errText(e));
  } finally {
    loading.delete(key);
    repaint();
  }
}

async function loadColumns(c: ConnConfig, scope: string, table: string) {
  const key = `t:${K(c.id, scope, table)}`;
  if (loading.has(key)) return;
  loading.add(key);
  failed.delete(key);
  repaint();
  try {
    const list = await api.meta<MetaColumn[]>(c.id, "meta_columns", { ...scopeArgs(c, scope), table });
    columns.set(K(c.id, scope, table), list);
    addColumns(c.id, table, list.map((x) => x.name));
  } catch (e) {
    failed.set(key, errText(e));
  } finally {
    loading.delete(key);
    repaint();
  }
}

function isView(t: MetaTable) {
  return /VIEW/i.test(t.type);
}

function toggle(key: string, onOpen?: () => void) {
  if (expanded.has(key)) expanded.delete(key);
  else {
    expanded.add(key);
    onOpen?.();
  }
  paint();
}

export async function openConnTab(c: ConnConfig) {
  const o = await ensureOpen(c.id);
  if (!o) return;
  expanded.add(`c:${c.id}`);
  if (!schemas.has(c.id)) loadSchemas(c);
  const t = allTabs().find((x) => x.connId === c.id);
  if (t) activate(t);
  else newTab({ connId: c.id });
}

function connMenu(e: MouseEvent, c: ConnConfig) {
  e.preventDefault();
  const isOpen = state.open.has(c.id);
  showMenu(e.clientX, e.clientY, [
    isOpen ? { label: "연결 해제", action: () => closeConn(c.id) } : { label: "연결", action: () => openConnTab(c) },
    { label: c.favorite ? "즐겨찾기 해제" : "즐겨찾기 추가", action: () => toggleFavorite(c) },
    {
      label: "폴더로 이동…",
      action: async () => {
        const to = await pickFolder(`'${c.name}' 이동`, normFolder(c.folder));
        if (to !== null && to !== normFolder(c.folder)) moveConn(c, to);
      },
    },
    { label: "새 SQL 편집기", action: async () => (await ensureOpen(c.id)) && newTab({ connId: c.id }) },
    { label: "새로고침", disabled: !isOpen, action: () => (dropCache(c.id), loadSchemas(c)) },
    { label: "쿼리 기록…", action: () => historyDialog((sql, id) => insertSql(sql, id || c.id), { connId: c.id }) },
    { label: "모니터 (세션·트랜잭션·락)…", action: () => monitorDialog(c.id) },
    { sep: true, label: "" },
    { label: "편집…", action: () => connectionDialog(c) },
    { label: "복제…", action: () => connectionDialog(c, true) },
    {
      label: "삭제",
      danger: true,
      action: async () => {
        if (!(await confirmSimple("연결 삭제", `'${c.name}' 연결을 삭제합니다. 저장된 비밀번호도 지워집니다.`, "삭제", true))) return;
        await api.connDelete(c.id);
        await reloadConns();
      },
    },
  ]);
}

function tableMenu(e: MouseEvent, c: ConnConfig, scope: string, t: MetaTable) {
  e.preventDefault();
  const cols = columns.get(K(c.id, scope, t.name));
  const q = qualified(c, scope, t.name);
  showMenu(e.clientX, e.clientY, [
    { label: "상위 100행 조회", action: () => insertSql(selectTop(c, scope, t.name), c.id, true) },
    {
      label: "SELECT 문 넣기",
      action: async () => {
        let cl = cols;
        if (!cl) {
          await loadColumns(c, scope, t.name);
          cl = columns.get(K(c.id, scope, t.name));
        }
        const list = cl?.length ? cl.map((x) => ident(c.kind, x.name)).join(",\n       ") : "*";
        insertSql(`SELECT ${list}\n  FROM ${q}\n WHERE 1=1`, c.id);
      },
    },
    { label: "행 수 세기", action: () => insertSql(`SELECT COUNT(*) FROM ${q}`, c.id, true) },
    {
      label: "DDL 보기",
      action: async () => {
        try {
          const a = scopeArgs(c, scope);
          const ddl = await api.metaDdl(c.id, a.catalog, a.schema, t.name, isView(t));
          textViewer(`${t.name} DDL`, ddl, { onInsert: (s) => insertSql(s, c.id) });
        } catch (err) {
          toast(errText(err), "error");
        }
      },
    },
    { sep: true, label: "" },
    { label: "이름 복사", action: () => copyText(t.name) },
    { label: "전체 이름 복사", action: () => copyText(scope ? `${ident(c.kind, scope)}.${ident(c.kind, t.name)}` : ident(c.kind, t.name)) },
  ]);
}

function row(depth: number, opts: { key?: string; label: (Node | string | null)[]; ic?: HTMLElement; hasKids?: boolean; open?: boolean; cls?: string; title?: string; onToggle?: () => void; onDbl?: () => void; onMenu?: (e: MouseEvent) => void }) {
  const chev = h("span", { class: `chev${opts.open ? " open" : ""}${opts.hasKids ? "" : " none"}` }, opts.hasKids ? icon("chev", "ic-chev") : "");
  const el = h(
    "div",
    {
      class: `node ${opts.cls ?? ""}`,
      style: `padding-left:${6 + depth * 14}px`,
      title: opts.title,
      onclick: (e: MouseEvent) => {
        if (opts.onToggle && (e.target as HTMLElement).closest(".chev")) opts.onToggle();
        else if (opts.onToggle && !opts.onDbl) opts.onToggle();
        treeEl.querySelectorAll(".node.sel").forEach((n) => n.classList.remove("sel"));
        el.classList.add("sel");
      },
      ondblclick: () => (opts.onDbl ? opts.onDbl() : null),
      oncontextmenu: opts.onMenu,
    },
    chev,
    opts.ic ?? null,
    h("span", { class: "node-label" }, ...opts.label),
  );
  return el;
}

function status(depth: number, key: string): HTMLElement | null {
  if (loading.has(key)) return h("div", { class: "node muted", style: `padding-left:${20 + depth * 14}px` }, "불러오는 중…");
  const f = failed.get(key);
  if (f) return h("div", { class: "node err-text", style: `padding-left:${20 + depth * 14}px`, title: f }, "⚠ ", f.slice(0, 120));
  return null;
}

let paintQueued = false;
/** Paints on the next frame (safe to call while painting). */
function repaint() {
  if (paintQueued) return;
  paintQueued = true;
  requestAnimationFrame(() => {
    paintQueued = false;
    paint();
  });
}

function paint() {
  if (!treeEl) return;
  const scroll = treeEl.scrollTop;
  clear(treeEl);
  if (!state.conns.length && !state.folders.length) {
    treeEl.append(h("div", { class: "side-empty" }, h("div", null, "저장된 연결이 없습니다."), h("button", { class: "btn btn-primary btn-sm", onclick: () => addConn() }, "+ 새 연결")));
    return;
  }
  // Folder tree: folder path → subfolders / connections.
  const subs = new Map<string, string[]>();
  for (const f of state.folders) {
    const p = parentOf(f);
    if (!subs.has(p)) subs.set(p, []);
    subs.get(p)!.push(f);
  }
  for (const l of subs.values()) l.sort((a, b) => baseName(a).localeCompare(baseName(b)));
  const byFolder = new Map<string, ConnConfig[]>();
  for (const c of state.conns) {
    const f = normFolder(c.folder);
    if (!byFolder.has(f)) byFolder.set(f, []);
    byFolder.get(f)!.push(c);
  }
  const filtering = !!filter || favOnly;
  const counts = new Map<string, number>();
  const count = (f: string): number => {
    let n = counts.get(f);
    if (n !== undefined) return n;
    n = (byFolder.get(f) ?? []).filter(connShown).length;
    for (const s of subs.get(f) ?? []) n += count(s);
    counts.set(f, n);
    return n;
  };
  let painted = 0;
  const paintFolder = (path: string, depth: number) => {
    for (const f of subs.get(path) ?? []) {
      const n = count(f);
      if (filtering && n === 0) continue;
      const key = `f:${f}:closed`;
      const open = filtering || !expanded.has(key);
      const el = row(depth, {
        label: [baseName(f), h("small", { class: "muted" }, ` ${n}`)],
        ic: icon("folder"),
        hasKids: true,
        open,
        cls: "folder",
        title: f,
        onToggle: () => toggle(key),
        onMenu: (e) => folderMenu(e, f),
      });
      el.dataset.drop = f;
      makeDraggable(el, { type: "folder", path: f });
      treeEl.append(el);
      painted++;
      if (open) paintFolder(f, depth + 1);
    }
    for (const c of byFolder.get(path) ?? []) {
      if (!connShown(c)) continue;
      paintConn(c, depth);
      painted++;
    }
  };
  paintFolder("", 0);
  if (!painted) {
    treeEl.append(
      h(
        "div",
        { class: "side-empty" },
        favOnly
          ? h("div", null, "즐겨찾기한 연결이 없습니다.", h("br"), "연결 옆 ☆을 눌러 추가하세요.")
          : h("div", null, filter ? "검색 결과가 없습니다." : "저장된 연결이 없습니다."),
        favOnly ? h("button", { class: "btn btn-ghost btn-sm", onclick: () => setFavOnly(false) }, "전체 보기") : null,
      ),
    );
  }
  treeEl.scrollTop = scroll;
}

/** Whether a connection passes the ☆ filter and the search box (name, host, DB or a loaded table). */
function connShown(c: ConnConfig) {
  if (favOnly && !c.favorite) return false;
  if (!filter) return true;
  if (matches(c.name) || matches(c.host) || matches(c.database)) return true;
  return [...tables.entries()].some(([k, l]) => k.startsWith(c.id + "\u0000") && l.some((t) => matches(t.name)));
}

function matches(s: string) {
  return !filter || s.toLowerCase().includes(filter);
}

function paintConn(c: ConnConfig, depth: number) {
  const key = `c:${c.id}`;
  const isOpen = state.open.has(c.id);
  const tbls = [...tables.entries()].filter(([k]) => k.startsWith(c.id + "\u0000"));
  const tableHit = filter && tbls.some(([, l]) => l.some((t) => matches(t.name)));
  const open = isOpen && (expanded.has(key) || !!tableHit);
  const star = h(
    "button",
    {
      class: `star-btn${c.favorite ? " on" : ""}`,
      title: c.favorite ? "즐겨찾기 해제" : "즐겨찾기",
      onmousedown: (e: MouseEvent) => e.stopPropagation(),
      onclick: (e: MouseEvent) => {
        e.stopPropagation();
        toggleFavorite(c);
      },
      ondblclick: (e: MouseEvent) => e.stopPropagation(),
    },
    icon(c.favorite ? "starFill" : "star"),
  );
  const connRow = row(depth, {
    key,
    label: [
      h("span", { class: `env-dot env-dot-${c.env}`, title: c.env.toUpperCase() }),
      h("span", { class: "conn-name" }, c.name),
      h("small", { class: "kind-tag" }, KIND_LABEL[c.kind]),
      connecting.has(c.id) ? h("small", { class: "muted" }, " 연결 중…") : null,
      c.readOnly ? h("small", { class: "ro-tag" }, "RO") : null,
    ],
    ic: h("span", { class: `db-ic${isOpen ? " on" : ""}` }, icon("db")),
    hasKids: true,
    open,
    cls: "conn",
    title: `${c.user}@${c.host}:${c.port}/${c.database}`,
    onToggle: async () => {
      if (!isOpen) {
        await openConnTab(c);
        return;
      }
      toggle(key, () => !schemas.has(c.id) && loadSchemas(c));
    },
    onDbl: () => openConnTab(c),
    onMenu: (e) => connMenu(e, c),
  });
  connRow.append(star);
  connRow.dataset.drop = normFolder(c.folder);
  makeDraggable(connRow, { type: "conn", id: c.id });
  treeEl.append(connRow);
  if (!open) return;
  const st = status(depth + 1, key);
  if (st) treeEl.append(st);
  const list = schemas.get(c.id);
  if (!list) {
    if (!loading.has(key) && !failed.has(key)) loadSchemas(c);
    return;
  }
  const mode = schemaMode(c.kind);
  const single = list.length === 1 && list[0] === "";
  for (const scope of list) {
    const sKey = `s:${K(c.id, scope)}`;
    const tl = tables.get(K(c.id, scope));
    const hit = filter && tl?.some((t) => matches(t.name));
    if (filter && !hit && !matches(scope)) continue;
    const sOpen = single || expanded.has(sKey) || !!hit;
    let d = depth + 1;
    if (!single) {
      treeEl.append(
        row(d, {
          label: [scope, tl ? h("small", { class: "muted" }, ` ${tl.length}`) : null],
          ic: icon(mode === "catalog" ? "db" : "schema"),
          hasKids: true,
          open: sOpen,
          cls: "schema",
          onToggle: () => toggle(sKey, () => !tables.has(K(c.id, scope)) && loadTables(c, scope)),
          onMenu: (e) => {
            e.preventDefault();
            showMenu(e.clientX, e.clientY, [
              { label: "새로고침", action: () => (tables.delete(K(c.id, scope)), loadTables(c, scope)) },
              { label: "이름 복사", action: () => copyText(scope) },
              {
                label: mode === "catalog" ? "USE 문 넣기" : "기본 스키마로 쓰기 문 넣기",
                action: () =>
                  insertSql(
                    c.kind === "postgresql"
                      ? `SET search_path TO ${ident(c.kind, scope)}`
                      : c.kind === "oracle" || c.kind === "tibero"
                        ? `ALTER SESSION SET CURRENT_SCHEMA = ${ident(c.kind, scope)}`
                        : `USE ${ident(c.kind, scope)}`,
                    c.id,
                  ),
              },
            ]);
          },
        }),
      );
      d++;
    }
    if (!sOpen) continue;
    const s2 = status(d, sKey);
    if (s2) treeEl.append(s2);
    if (!tl) {
      if (!loading.has(sKey) && !failed.has(sKey)) loadTables(c, scope);
      continue;
    }
    for (const [label, part] of [
      ["테이블", tl.filter((t) => !isView(t))],
      ["뷰", tl.filter(isView)],
    ] as [string, MetaTable[]][]) {
      if (!part.length) continue;
      const gKey = `g:${K(c.id, scope, label)}`;
      const shown = part.filter((t) => matches(t.name));
      if (filter && !shown.length) continue;
      const gOpen = label === "테이블" ? !expanded.has(gKey + ":closed") : expanded.has(gKey) || !!filter;
      treeEl.append(
        row(d, {
          label: [label, h("small", { class: "muted" }, ` ${part.length}`)],
          ic: icon("folder"),
          hasKids: true,
          open: gOpen,
          cls: "group",
          onToggle: () => (label === "테이블" ? toggle(gKey + ":closed") : toggle(gKey)),
        }),
      );
      if (!gOpen) continue;
      const max = 3000;
      for (const t of shown.slice(0, max)) {
        const tKey = `t:${K(c.id, scope, t.name)}`;
        const tOpen = expanded.has(tKey);
        treeEl.append(
          row(d + 1, {
            label: [t.name, t.remarks ? h("small", { class: "muted remark" }, ` ${t.remarks}`) : null],
            ic: icon(isView(t) ? "view" : "table"),
            hasKids: true,
            open: tOpen,
            cls: "table",
            title: t.remarks ?? t.name,
            onToggle: () => toggle(tKey, () => !columns.has(K(c.id, scope, t.name)) && loadColumns(c, scope, t.name)),
            onDbl: () => insertSql(selectTop(c, scope, t.name), c.id, true),
            onMenu: (e) => tableMenu(e, c, scope, t),
          }),
        );
        if (!tOpen) continue;
        const s3 = status(d + 2, tKey);
        if (s3) treeEl.append(s3);
        for (const col of columns.get(K(c.id, scope, t.name)) ?? []) {
          const type = `${col.typeName.toLowerCase()}${col.size && /char|binary|raw/i.test(col.typeName) ? `(${col.size})` : ""}`;
          treeEl.append(
            row(d + 2, {
              label: [h("span", null, col.name), h("small", { class: "col-type" }, ` ${type}${col.nullable ? "" : " not null"}`), col.remarks ? h("small", { class: "muted remark" }, ` ${col.remarks}`) : null],
              ic: col.pk ? h("span", { class: "pk-ic", title: "기본 키" }, icon("key")) : icon("col"),
              cls: "column",
              title: `${col.name} ${type}${col.default ? ` DEFAULT ${col.default}` : ""}${col.remarks ? `\n${col.remarks}` : ""}`,
              onDbl: () => {
                const t2 = allTabs().find((x) => x.connId === c.id);
                if (t2) t2.editor.insert(ident(c.kind, col.name));
              },
              onMenu: (e) => {
                e.preventDefault();
                showMenu(e.clientX, e.clientY, [{ label: "이름 복사", action: () => copyText(col.name) }]);
              },
            }),
          );
        }
      }
      if (shown.length > max) treeEl.append(h("div", { class: "node muted", style: `padding-left:${20 + (d + 1) * 14}px` }, `… ${shown.length - max}개 더 (검색으로 좁히세요)`));
    }
  }
}
