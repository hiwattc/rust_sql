// Editor tabs, the toolbar and statement execution (with the danger confirmation).
import { listen } from "@tauri-apps/api/event";
import { open as openDialog, save as saveDialog } from "@tauri-apps/plugin-dialog";
import { format as formatSql } from "sql-formatter";
import { api, KIND_LABEL, type Kind, type Outcome, type Statement } from "./ipc";
import { createEditor, type EditorHandle } from "./editor";
import { ResultPanel } from "./results";
import { completionFor, ensureOpen } from "./conns";
import { confirmRun, confirmSimple, envBadge, promptText } from "./dialogs";
import { conn, emit, on, setOpen, state } from "./state";
import { clear, debounce, dragSplit, errText, h, icon, modKey, showMenu, toast } from "./util";

export interface Tab {
  id: string;
  title: string;
  connId: string | null;
  sql: string;
  filePath?: string;
  dirty?: boolean;
  el: HTMLElement;
  editor: EditorHandle;
  results: ResultPanel;
  running: boolean;
  split: number; // editor height ratio
}

const tabs: Tab[] = [];
let active: Tab | null = null;
let tabBar: HTMLElement;
let toolbar: HTMLElement;
let area: HTMLElement;
let seq = 1;

const persist = debounce(() => {
  const data = {
    tabs: tabs.map((t) => ({ id: t.id, title: t.title, connId: t.connId, sql: t.editor.getText(), filePath: t.filePath, split: t.split })),
    active: active?.id,
    seq,
  };
  localStorage.setItem("sqltree.tabs", JSON.stringify(data));
}, 400);

export function activeTab() {
  return active;
}

export function allTabs() {
  return tabs;
}

function sqlFormatLang(kind: Kind | undefined) {
  switch (kind) {
    case "mysql":
      return "mysql";
    case "mariadb":
      return "mariadb";
    case "postgresql":
      return "postgresql";
    case "mssql":
      return "transactsql";
    case "oracle":
    case "tibero":
      return "plsql";
    default:
      return "sql";
  }
}

export function newTab(opts: { connId?: string | null; sql?: string; title?: string; filePath?: string; id?: string; split?: number; activate?: boolean } = {}): Tab {
  const connId = opts.connId === undefined ? (active?.connId ?? state.conns[0]?.id ?? null) : opts.connId;
  const id = opts.id ?? `t${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`;
  const title = opts.title ?? `SQL ${seq++}`;
  const edHost = h("div", { class: "ed-host" });
  const grip = h("div", { class: "split-y" });
  const tab: Tab = {
    id,
    title,
    connId,
    sql: opts.sql ?? "",
    filePath: opts.filePath,
    el: h("div", { class: "tab-page" }),
    editor: null as unknown as EditorHandle,
    results: new ResultPanel(() => tab.connId),
    running: false,
    split: opts.split ?? 0.55,
  };
  tab.editor = createEditor(
    edHost,
    tab.sql,
    conn(connId)?.kind,
    {
      runStatement: () => run(tab, "statement"),
      runScript: () => run(tab, "script"),
      format: () => formatTab(tab),
      save: () => saveTab(tab),
    },
    () => {
      if (!tab.dirty) {
        tab.dirty = true;
        paintTabs();
      }
      persist();
    },
  );
  const c = completionFor(connId);
  if (Object.keys(c.spec).length) tab.editor.setSchema(c.spec, c.def);
  tab.el.append(edHost, grip, tab.results.el);
  const applySplit = () => {
    edHost.style.flex = `0 0 ${Math.round(tab.split * 1000) / 10}%`;
  };
  applySplit();
  dragSplit(
    grip,
    "y",
    (d) => {
      const H = tab.el.clientHeight || 1;
      tab.split = Math.max(0.12, Math.min(0.9, tab.split + d / H));
      applySplit();
    },
    persist,
  );
  tabs.push(tab);
  area.append(tab.el);
  if (opts.activate !== false) activate(tab);
  else tab.el.style.display = "none";
  persist();
  return tab;
}

export function activate(tab: Tab) {
  active = tab;
  for (const t of tabs) t.el.style.display = t === tab ? "" : "none";
  paintTabs();
  paintToolbar();
  setTimeout(() => tab.editor.focus(), 0);
  persist();
  emit("active-tab");
}

export async function closeTab(tab: Tab) {
  if (tab.running) {
    toast("실행 중인 탭은 닫을 수 없습니다. 먼저 중지하세요.", "warn");
    return;
  }
  const i = tabs.indexOf(tab);
  tabs.splice(i, 1);
  tab.editor.view.destroy();
  tab.el.remove();
  if (!tabs.length) newTab();
  else if (active === tab) activate(tabs[Math.min(i, tabs.length - 1)]);
  paintTabs();
  persist();
}

function setConn(tab: Tab, connId: string | null) {
  tab.connId = connId;
  tab.editor.setKind(conn(connId)?.kind);
  const c = completionFor(connId);
  tab.editor.setSchema(c.spec, c.def);
  paintTabs();
  paintToolbar();
  persist();
}

function paintTabs() {
  clear(tabBar);
  for (const t of tabs) {
    const c = conn(t.connId);
    const el = h(
      "div",
      {
        class: `etab${t === active ? " on" : ""}${t.running ? " running" : ""}`,
        title: c ? `${c.name} (${KIND_LABEL[c.kind]})` : "연결 없음",
        onmousedown: (e: MouseEvent) => {
          if (e.button === 1) {
            e.preventDefault();
            closeTab(t);
          } else if (e.button === 0) activate(t);
        },
        oncontextmenu: (e: MouseEvent) => {
          e.preventDefault();
          showMenu(e.clientX, e.clientY, [
            { label: "이름 바꾸기", action: () => renameTab(t) },
            { label: "복제", action: () => newTab({ connId: t.connId, sql: t.editor.getText(), title: t.title + " 복사" }) },
            { sep: true, label: "" },
            { label: "닫기", hint: `${modKey}+W`, action: () => closeTab(t) },
            { label: "다른 탭 모두 닫기", action: () => tabs.filter((x) => x !== t).forEach((x) => closeTab(x)) },
          ]);
        },
        ondblclick: () => renameTab(t),
      },
      h("span", { class: `etab-env env-dot-${c?.env ?? "none"}` }),
      h("span", { class: "etab-title" }, t.title + (t.dirty && t.filePath ? " •" : "")),
      c ? h("span", { class: "etab-conn" }, c.name) : null,
      h(
        "button",
        {
          class: "etab-x",
          onmousedown: (e: MouseEvent) => e.stopPropagation(),
          onclick: (e: MouseEvent) => {
            e.stopPropagation();
            closeTab(t);
          },
        },
        icon("close"),
      ),
    );
    tabBar.append(el);
  }
  tabBar.append(h("button", { class: "etab-new", title: `새 SQL 편집기 (${modKey}+T)`, onclick: () => newTab() }, icon("plus")));
}

async function renameTab(t: Tab) {
  const v = await promptText("탭 이름", "이름", t.title);
  if (v && v.trim()) {
    t.title = v.trim();
    paintTabs();
    persist();
  }
}

export function paintToolbar() {
  clear(toolbar);
  const t = active;
  if (!t) return;
  const c = conn(t.connId);
  const o = t.connId ? state.open.get(t.connId) : undefined;
  const sel = h(
    "select",
    {
      class: "input input-sm conn-select",
      onchange: (e: Event) => setConn(t, (e.target as HTMLSelectElement).value || null),
    },
    h("option", { value: "" }, "— 연결 선택 —"),
    state.conns.map((x) => h("option", { value: x.id, selected: x.id === t.connId }, `${x.name}  ·  ${KIND_LABEL[x.kind]}`)),
  );
  const tb = (label: string | HTMLElement, title: string, fn: () => void, cls = "", disabled = false) =>
    h("button", { class: `tb-btn ${cls}`, title, onclick: fn, disabled }, label);
  const runBtn = tb(h("span", null, icon("play"), "실행"), `현재 문장 실행 (${modKey}+Enter)`, () => run(t, "statement"), "primary", t.running);
  const scriptBtn = tb(h("span", null, icon("playAll"), "스크립트"), `전체 실행 (${modKey}+Shift+Enter / F5)`, () => run(t, "script"), "", t.running);
  const stopBtn = tb(h("span", null, icon("stop"), "중지"), "실행 중지", () => cancel(t), "danger-text", !t.running);
  const items: (HTMLElement | null)[] = [
    sel,
    o ? h("span", { class: "conn-state on", title: `${o.info.product ?? ""} ${o.info.version ?? ""}` }, "●") : h("span", { class: "conn-state", title: "연결 안 됨" }, "○"),
    h("div", { class: "tb-sep" }),
    runBtn,
    scriptBtn,
    stopBtn,
    h("div", { class: "tb-sep" }),
    tb(icon("format"), `SQL 정리 (${modKey}+Shift+F)`, () => formatTab(t)),
    tb(icon("open"), "SQL 파일 열기", () => openFile()),
    tb(icon("save"), `SQL 파일로 저장 (${modKey}+S)`, () => saveTab(t)),
  ];
  if (o && c && !c.readOnly) {
    const ac = h("input", { type: "checkbox", checked: o.autoCommit });
    ac.addEventListener("change", async () => {
      try {
        if (!ac.checked || !o.txPending || (await confirmSimple("자동 커밋", "자동 커밋을 켜면 진행 중인 트랜잭션이 커밋됩니다.")))
          setOpen({ ...o, autoCommit: await api.txSetAutoCommit(t.connId!, ac.checked), txPending: false });
        paintToolbar();
      } catch (e) {
        toast(errText(e), "error");
        paintToolbar();
      }
    });
    items.push(
      h("div", { class: "tb-sep" }),
      h("label", { class: "tb-check", title: "자동 커밋" }, ac, "Auto-commit"),
      o.autoCommit
        ? null
        : h(
            "span",
            { class: "tx-group" },
            o.txPending ? h("span", { class: "tx-pending", title: "커밋하지 않은 변경이 있습니다" }, "미확정") : null,
            tb("커밋", "COMMIT", () => endTx(t, true), o.txPending ? "commit" : ""),
            tb("롤백", "ROLLBACK", () => endTx(t, false)),
          ),
    );
  }
  items.push(h("div", { class: "grow" }));
  if (c) {
    items.push(envBadge(c.env));
    if (c.readOnly) items.push(h("span", { class: "ro-badge" }, "읽기 전용"));
    items.push(h("span", { class: "tb-info" }, o ? `${o.info.product ?? KIND_LABEL[c.kind]} ${String(o.info.version ?? "").split(/[ -]/)[0]}` : KIND_LABEL[c.kind]));
  }
  toolbar.append(...items.filter(Boolean as unknown as (x: HTMLElement | null) => x is HTMLElement));
}

async function endTx(t: Tab, commit: boolean) {
  if (!t.connId) return;
  try {
    await api.txEnd(t.connId, commit);
    const o = state.open.get(t.connId);
    if (o) setOpen({ ...o, txPending: false });
    t.results.log("info", commit ? "COMMIT 완료" : "ROLLBACK 완료");
    toast(commit ? "커밋했습니다." : "롤백했습니다.", "ok", 1500);
  } catch (e) {
    toast(errText(e), "error");
  }
}

async function cancel(t: Tab) {
  if (!t.connId) return;
  await api.sqlCancel(t.connId).catch(() => {});
  t.results.log("warn", "중지를 요청했습니다.");
}

/** Picks the statement under the cursor (or the nearest one before it). */
function pickStatement(list: Statement[], cursor: number): Statement | undefined {
  const inside = list.find((s) => cursor >= s.from && cursor <= s.to);
  if (inside) return inside;
  const before = [...list].reverse().find((s) => s.to < cursor);
  return before ?? list.find((s) => s.from > cursor);
}

export async function run(t: Tab, mode: "statement" | "script") {
  if (t.running) return;
  if (!t.connId) {
    toast("먼저 툴바에서 연결을 선택하세요.", "warn");
    return;
  }
  const c = conn(t.connId);
  if (!c) return;
  const sel = t.editor.selection();
  let text: string;
  let base = 0;
  if (sel.text.trim()) {
    text = sel.text;
    base = sel.from;
  } else if (mode === "script") {
    text = t.editor.getText();
  } else {
    const all = t.editor.getText();
    const list = await api.sqlAnalyze(c.kind, all);
    const s = pickStatement(list, t.editor.cursor());
    if (!s) {
      toast("실행할 SQL이 없습니다.", "warn");
      return;
    }
    // Run the statement exactly as the user sees it (the guard re-checks it in Rust).
    text = all.slice(s.from, s.to);
    base = s.from;
  }
  if (!text.trim()) {
    toast("실행할 SQL이 없습니다.", "warn");
    return;
  }
  const o = await ensureOpen(t.connId);
  if (!o) return;
  t.running = true;
  paintTabs();
  paintToolbar();
  t.results.busy(true);
  try {
    let out: Outcome = await api.sqlExecute(t.connId, text, false, null);
    if (out.status === "needsConfirm") {
      t.results.busy(false);
      const ok = await confirmRun({
        connName: out.connName,
        env: out.env,
        statements: out.checked.map((x) => x.statement),
        strong: out.strong,
        total: out.checked.length,
      });
      if (!ok) {
        t.results.log("info", "실행을 취소했습니다.");
        return;
      }
      t.results.busy(true);
      out = await api.sqlExecute(t.connId, text, true, null);
    }
    if (out.status === "blocked") {
      t.results.log("err", out.reason, out.statement.sql);
      toast(out.reason, "error");
      t.results.show([]);
      return;
    }
    if (out.status === "done") {
      for (const it of out.items) if (it.ok) t.editor.flash(base + it.from, base + it.to);
      t.results.show(out.items);
      if (out.cancelled) t.results.log("warn", "사용자가 중지했습니다.");
      const cur = state.open.get(t.connId);
      if (cur) setOpen({ ...cur, autoCommit: out.autoCommit, txPending: out.txPending });
      const failed = out.items.find((i) => !i.ok);
      if (failed) toast(failed.error ?? "오류", "error", 6000);
    }
  } catch (e) {
    t.results.log("err", errText(e));
    t.results.show([]);
    toast(errText(e), "error", 6000);
  } finally {
    t.running = false;
    t.results.busy(false);
    paintTabs();
    paintToolbar();
  }
}

function formatTab(t: Tab) {
  const sel = t.editor.selection();
  const src = sel.text.trim() ? sel.text : t.editor.getText();
  try {
    const out = formatSql(src, { language: sqlFormatLang(conn(t.connId)?.kind) as never, keywordCase: "upper", tabWidth: 2, linesBetweenQueries: 1 });
    if (sel.text.trim()) t.editor.replaceRange(sel.from, sel.to, out);
    else t.editor.setText(out);
  } catch (e) {
    toast(`정리하지 못했습니다: ${errText(e)}`, "warn");
  }
}

async function saveTab(t: Tab) {
  let path = t.filePath;
  if (!path) {
    const p = await saveDialog({ defaultPath: `${t.title}.sql`, filters: [{ name: "SQL", extensions: ["sql"] }] });
    if (!p) return;
    path = p;
  }
  try {
    await api.fileWrite(path, t.editor.getText());
    t.filePath = path;
    t.title = path.split(/[\\/]/).pop()!.replace(/\.sql$/i, "");
    t.dirty = false;
    paintTabs();
    persist();
    toast("저장했습니다.", "ok", 1500);
  } catch (e) {
    toast(errText(e), "error");
  }
}

export async function openFile() {
  const p = await openDialog({ multiple: false, filters: [{ name: "SQL", extensions: ["sql", "txt"] }] });
  if (typeof p !== "string") return;
  try {
    const text = await api.fileRead(p);
    newTab({ sql: text, filePath: p, title: p.split(/[\\/]/).pop()!.replace(/\.sql$/i, "") });
  } catch (e) {
    toast(errText(e), "error");
  }
}

/** Inserts SQL into the active tab (or a new one for another connection). */
export function insertSql(sqlText: string, connId?: string | null, run_ = false) {
  let t = active;
  if (!t || (connId && t.connId !== connId)) {
    t = tabs.find((x) => x.connId === connId && !x.running) ?? newTab({ connId: connId ?? null });
    activate(t);
  }
  const cur = t.editor.getText();
  if (cur.trim()) {
    const end = cur.length;
    t.editor.replaceRange(end, end, (cur.endsWith("\n") ? "\n" : "\n\n") + sqlText);
  } else t.editor.setText(sqlText);
  const len = t.editor.getText().length;
  t.editor.view.dispatch({ selection: { anchor: len } });
  t.editor.focus();
  if (run_) run(t, "statement");
}

export function initWorkspace(root: HTMLElement) {
  tabBar = h("div", { class: "etabs" });
  toolbar = h("div", { class: "toolbar" });
  area = h("div", { class: "tab-area" });
  root.append(tabBar, toolbar, area);
  try {
    const saved = JSON.parse(localStorage.getItem("sqltree.tabs") || "null");
    if (saved?.tabs?.length) {
      seq = saved.seq ?? saved.tabs.length + 1;
      for (const s of saved.tabs) newTab({ ...s, connId: conn(s.connId) ? s.connId : null, activate: false });
      activate(tabs.find((t) => t.id === saved.active) ?? tabs[0]);
    }
  } catch {
    /* fresh start */
  }
  if (!tabs.length) newTab({ sql: "" });
  on("open", () => {
    paintToolbar();
    paintTabs();
  });
  on("conns", () => {
    for (const t of tabs) if (t.connId && !conn(t.connId)) t.connId = null;
    paintTabs();
    paintToolbar();
  });
  on("completion", (id) => {
    const c = completionFor(id as string);
    for (const t of tabs) if (t.connId === id) t.editor.setSchema(c.spec, c.def);
  });
  on("settings", () => paintToolbar());
  listen<{ connId: string; index: number; total: number }>("exec-progress", (e) => {
    const t = tabs.find((x) => x.connId === e.payload.connId && x.running);
    t?.results.progress(e.payload.index, e.payload.total);
  });
}
