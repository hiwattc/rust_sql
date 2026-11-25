// Left panel: saved connections (grouped by folder) and, for open ones, the object tree
// (schemas / databases → tables & views → columns).
import { api, KIND_LABEL, schemaMode, type ConnConfig, type MetaColumn, type MetaTable } from "./ipc";
import { addColumns, closeConn, defaultScope, ensureOpen, ident, qualified, selectTop } from "./conns";
import { confirmSimple, connectionDialog, textViewer } from "./dialogs";
import { conn, on, reloadConns, state } from "./state";
import { activate, allTabs, insertSql, newTab } from "./workspace";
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
      h("button", { class: "icon-btn", title: "새로고침", onclick: () => refreshAll() }, icon("refresh")),
      h("button", { class: "icon-btn", title: "새 연결", onclick: () => addConn() }, icon("plus")),
    ),
    h("div", { class: "side-search-wrap" }, search),
    treeEl,
  );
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
    { label: "새 SQL 편집기", action: async () => (await ensureOpen(c.id)) && newTab({ connId: c.id }) },
    { label: "새로고침", disabled: !isOpen, action: () => (dropCache(c.id), loadSchemas(c)) },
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
  if (!state.conns.length) {
    treeEl.append(h("div", { class: "side-empty" }, h("div", null, "저장된 연결이 없습니다."), h("button", { class: "btn btn-primary btn-sm", onclick: () => addConn() }, "+ 새 연결")));
    return;
  }
  const groups = new Map<string, ConnConfig[]>();
  for (const c of state.conns) {
    const f = c.folder || "";
    if (!groups.has(f)) groups.set(f, []);
    groups.get(f)!.push(c);
  }
  const folders = [...groups.keys()].sort((a, b) => (a === "" ? 1 : b === "" ? -1 : a.localeCompare(b)));
  for (const f of folders) {
    let depth = 0;
    const list = groups.get(f)!;
    if (f) {
      const key = `f:${f}`;
      const open = !expanded.has(`${key}:closed`);
      treeEl.append(row(0, { label: [f, h("small", { class: "muted" }, ` ${list.length}`)], ic: icon("folder"), hasKids: true, open, cls: "folder", onToggle: () => toggle(`${key}:closed`) }));
      if (!open) continue;
      depth = 1;
    }
    for (const c of list) paintConn(c, depth);
  }
  treeEl.scrollTop = scroll;
}

function matches(s: string) {
  return !filter || s.toLowerCase().includes(filter);
}

function paintConn(c: ConnConfig, depth: number) {
  const key = `c:${c.id}`;
  const isOpen = state.open.has(c.id);
  const tbls = [...tables.entries()].filter(([k]) => k.startsWith(c.id + "\u0000"));
  const tableHit = filter && tbls.some(([, l]) => l.some((t) => matches(t.name)));
  if (filter && !matches(c.name) && !matches(c.host) && !matches(c.database) && !tableHit) return;
  const open = isOpen && (expanded.has(key) || !!tableHit);
  treeEl.append(
    row(depth, {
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
    }),
  );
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
