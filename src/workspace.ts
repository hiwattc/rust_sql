// Editor tabs, the toolbar and statement execution (with the danger confirmation).
import { listen } from "@tauri-apps/api/event";
import { open as openDialog, save as saveDialog } from "@tauri-apps/plugin-dialog";
import { format as formatSql } from "sql-formatter";
import { api, KIND_LABEL, type ExecItem, type Kind, type Outcome, type Statement } from "./ipc";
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
  /** Set on tabs that mirror AI (MCP) runs. */
  ai?: { client: string; runId: number; running: boolean; sql: string };
  /** A result arrived while the tab was in the background. */
  fresh?: boolean;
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
      explain: (actual) => explain(tab, actual),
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
  tab.fresh = false;
  for (const t of tabs) t.el.style.display = t === tab ? "" : "none";
  paintTabs();
  paintToolbar();
  setTimeout(() => tab.editor.focus(), 0);
  persist();
  emit("active-tab");
}

export async function closeTab(tab: Tab) {
  if (tab.ai?.running) {
    toast("AI가 이 탭에서 쿼리를 실행 중입니다. 끝난 뒤에 닫으세요.", "warn");
    return;
  }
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

// ---- tab strip: horizontal (top) or vertical (left of the editor) ----

interface TabLayout {
  mode: "h" | "v";
  collapsed: boolean;
  width: number;
  /** Vertical mode: tabs grouped under their connection. */
  group: boolean;
  /** Group keys (connection id, "" = none) folded shut. */
  closedGroups: string[];
}
const layout: TabLayout = (() => {
  const d: TabLayout = { mode: "h", collapsed: false, width: 220, group: false, closedGroups: [] };
  try {
    return { ...d, ...JSON.parse(localStorage.getItem("sqltree.tabLayout") || "{}") };
  } catch {
    return d;
  }
})();
let vtabs: HTMLElement;
let vsplit: HTMLElement;

function saveLayout() {
  localStorage.setItem("sqltree.tabLayout", JSON.stringify(layout));
}

function setLayout(patch: Partial<TabLayout>) {
  Object.assign(layout, patch);
  saveLayout();
  applyLayout();
  paintTabs();
}

function applyLayout() {
  const v = layout.mode === "v";
  tabBar.style.display = v ? "none" : "";
  vtabs.style.display = v ? "" : "none";
  vsplit.style.display = v && !layout.collapsed ? "" : "none";
  vtabs.classList.toggle("collapsed", layout.collapsed);
  vtabs.style.width = layout.collapsed ? "" : `${layout.width}px`;
}

function tabMenu(e: MouseEvent, t: Tab) {
  e.preventDefault();
  showMenu(e.clientX, e.clientY, [
    { label: "이름 바꾸기", action: () => renameTab(t) },
    { label: "복제", action: () => newTab({ connId: t.connId, sql: t.editor.getText(), title: t.title + " 복사" }) },
    { sep: true, label: "" },
    { label: "닫기", hint: `${modKey}+W`, action: () => closeTab(t) },
    { label: "다른 탭 모두 닫기", action: () => tabs.filter((x) => x !== t).forEach((x) => closeTab(x)) },
    ...(t.connId ? [{ label: "같은 연결의 탭 모두 닫기", action: () => tabs.filter((x) => x.connId === t.connId).forEach((x) => closeTab(x)) }] : []),
  ]);
}

/** One tab (either strip). `opts.showConn`: show the connection name. */
function tabEl(t: Tab, cls: string, opts: { showConn: boolean; compact?: boolean; index?: number }) {
  const c = conn(t.connId);
  const tip = `${t.title}\n${c ? `${c.name} (${KIND_LABEL[c.kind]})` : "연결 없음"}${t.ai ? ` · AI(${t.ai.client}) 실행 결과 탭` : ""}`;
  return h(
    "div",
    {
      class: `${cls}${t === active ? " on" : ""}${t.running || t.ai?.running ? " running" : ""}${t.fresh ? " fresh" : ""}`,
      title: tip,
      onmousedown: (e: MouseEvent) => {
        if (e.button === 1) {
          e.preventDefault();
          closeTab(t);
        } else if (e.button === 0) activate(t);
      },
      oncontextmenu: (e: MouseEvent) => tabMenu(e, t),
      ondblclick: () => renameTab(t),
    },
    h("span", { class: `etab-env env-dot-${c?.env ?? "none"}` }),
    opts.compact ? h("span", { class: "vtab-num" }, String(opts.index ?? "")) : h("span", { class: "etab-title" }, t.title + (t.dirty && t.filePath ? " •" : "")),
    !opts.compact && t.ai?.running ? h("span", { class: "etab-ai" }, "AI 실행 중") : null,
    !opts.compact && opts.showConn && c ? h("span", { class: "etab-conn" }, c.name) : null,
    opts.compact
      ? null
      : h(
          "button",
          {
            class: "etab-x",
            title: "닫기",
            onmousedown: (e: MouseEvent) => e.stopPropagation(),
            onclick: (e: MouseEvent) => {
              e.stopPropagation();
              closeTab(t);
            },
          },
          icon("close"),
        ),
  );
}

function paintTabs() {
  clear(tabBar);
  for (const t of tabs) tabBar.append(tabEl(t, "etab", { showConn: true }));
  tabBar.append(
    h("button", { class: "etab-new", title: `새 SQL 편집기 (${modKey}+T)`, onclick: () => newTab() }, icon("plus")),
    h("div", { class: "grow" }),
    h("button", { class: "etab-new", title: "세로 탭으로 보기", onclick: () => setLayout({ mode: "v" }) }, icon("vtabs")),
  );
  paintVTabs();
}

function paintVTabs() {
  if (!vtabs) return;
  clear(vtabs);
  const ib = (title: string, ic: Parameters<typeof icon>[0], fn: () => void, on = false) =>
    h("button", { class: `icon-btn${on ? " on" : ""}`, title, onclick: fn }, icon(ic));
  if (layout.collapsed) {
    vtabs.append(
      h(
        "div",
        { class: "vtabs-head col" },
        ib("탭 목록 펼치기", "expand", () => setLayout({ collapsed: false })),
        ib(`새 SQL 편집기 (${modKey}+T)`, "plus", () => newTab()),
      ),
      h("div", { class: "vtabs-list" }, ...tabs.map((t, i) => tabEl(t, "vtab compact", { showConn: false, compact: true, index: i + 1 }))),
    );
    return;
  }
  vtabs.append(
    h(
      "div",
      { class: "vtabs-head" },
      h("span", { class: "vtabs-title" }, "탭 ", h("small", { class: "muted" }, String(tabs.length))),
      h("div", { class: "grow" }),
      ib(layout.group ? "연결별 묶음 끄기" : "연결별로 묶어 보기", "group", () => setLayout({ group: !layout.group }), layout.group),
      ib(`새 SQL 편집기 (${modKey}+T)`, "plus", () => newTab()),
      ib("가로 탭으로 보기", "htabs", () => setLayout({ mode: "h" })),
      ib("탭 목록 접기", "collapse", () => setLayout({ collapsed: true })),
    ),
  );
  const list = h("div", { class: "vtabs-list" });
  vtabs.append(list);
  if (!layout.group) {
    for (const t of tabs) list.append(tabEl(t, "vtab", { showConn: true }));
    return;
  }
  // Groups by connection, in the order their first tab appears.
  const groups = new Map<string, Tab[]>();
  for (const t of tabs) {
    const k = t.connId ?? "";
    if (!groups.has(k)) groups.set(k, []);
    groups.get(k)!.push(t);
  }
  for (const [k, list_] of groups) {
    const c = conn(k);
    const closed = layout.closedGroups.includes(k);
    const hasActive = list_.includes(active!);
    list.append(
      h(
        "div",
        {
          class: `vgroup${hasActive ? " has-active" : ""}`,
          title: c ? `${c.name} (${KIND_LABEL[c.kind]}) · ${c.user ? c.user + "@" : ""}${c.url || `${c.host}:${c.port}/${c.database}`}` : "연결 없음",
          onclick: () => setLayout({ closedGroups: closed ? layout.closedGroups.filter((x) => x !== k) : [...layout.closedGroups, k] }),
          oncontextmenu: (e: MouseEvent) => {
            e.preventDefault();
            showMenu(e.clientX, e.clientY, [
              { label: "이 연결로 새 SQL 편집기", action: () => newTab({ connId: k || null }) },
              { label: "이 묶음의 탭 모두 닫기", action: () => list_.forEach((x) => closeTab(x)) },
            ]);
          },
        },
        h("span", { class: `chev${closed ? "" : " open"}` }, icon("chev", "ic-chev")),
        h("span", { class: `env-dot env-dot-${c?.env ?? "none"}` }),
        h("span", { class: "vgroup-name" }, c?.name ?? "연결 없음"),
        c ? h("small", { class: "kind-tag" }, KIND_LABEL[c.kind]) : null,
        h("small", { class: "muted" }, String(list_.length)),
        h("button", {
          class: "icon-btn vgroup-add",
          title: "이 연결로 새 SQL 편집기",
          onclick: (e: MouseEvent) => {
            e.stopPropagation();
            newTab({ connId: k || null });
          },
        }, icon("plus")),
      ),
    );
    if (closed) continue;
    for (const t of list_) list.append(tabEl(t, "vtab in-group", { showConn: false }));
  }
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
  const runBtn = tb(h("span", null, icon("play"), "실행"), `현재 문장 실행 (${modKey}+Enter)`, () => run(t, "statement"), "run", t.running);
  const scriptBtn = tb(h("span", null, icon("playAll"), "스크립트"), `전체 실행 (${modKey}+Shift+Enter / F5)`, () => run(t, "script"), "", t.running);
  const aiRunning = !!t.ai?.running;
  const stopBtn = tb(h("span", null, icon("stop"), "중지"), aiRunning ? "AI 실행 중지" : "실행 중지", () => cancel(t), "danger-text", !t.running && !aiRunning);
  const estimateOnly = c && ["oracle", "tibero"].includes(c.kind);
  const planBtn = tb(h("span", null, icon("plan"), "실행 계획"), `예상 실행 계획과 튜닝 진단 (${modKey}+E) — 쿼리를 실행하지 않습니다`, () => explain(t, false), "", t.running);
  const actualBtn = tb(
    "실측",
    estimateOnly ? "Oracle/Tibero는 예상 실행 계획만 볼 수 있습니다" : `쿼리를 실제로 실행해 단계별 행 수·시간을 잽니다 (${modKey}+Shift+E, SELECT만)`,
    () => explain(t, true),
    "",
    t.running || !!estimateOnly,
  );
  const items: (HTMLElement | null)[] = [
    sel,
    o ? h("span", { class: "conn-state on", title: `${o.info.product ?? ""} ${o.info.version ?? ""}` }, "●") : h("span", { class: "conn-state", title: "연결 안 됨" }, "○"),
    h("div", { class: "tb-sep" }),
    runBtn,
    scriptBtn,
    stopBtn,
    h("div", { class: "tb-sep" }),
    planBtn,
    actualBtn,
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
  if (t.ai?.running) {
    // The AI runs on its own connection: stop that one, not the user's.
    await api.mcpCancel(t.connId).catch(() => {});
    t.results.log("warn", "AI 실행 중지를 요청했습니다.");
    return;
  }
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

/** The text to explain: the selection, or the statement under the cursor. */
async function statementText(t: Tab, kind: string): Promise<{ text: string; base: number } | null> {
  const sel = t.editor.selection();
  if (sel.text.trim()) return { text: sel.text, base: sel.from };
  const all = t.editor.getText();
  const s = pickStatement(await api.sqlAnalyze(kind, all), t.editor.cursor());
  return s ? { text: all.slice(s.from, s.to), base: s.from } : null;
}

/** Execution plan of the current statement with tuning advice (`actual`: run and measure). */
export async function explain(t: Tab, actual: boolean) {
  if (t.running) return;
  if (t.ai?.running) {
    toast("AI가 이 탭에서 쿼리를 실행 중입니다. 끝난 뒤에 보세요.", "warn");
    return;
  }
  if (!t.connId) {
    toast("먼저 툴바에서 연결을 선택하세요.", "warn");
    return;
  }
  const c = conn(t.connId);
  if (!c) return;
  if (actual && ["oracle", "tibero"].includes(c.kind)) {
    toast("Oracle/Tibero는 예상 실행 계획만 볼 수 있습니다.", "warn");
    return;
  }
  const picked = await statementText(t, c.kind);
  if (!picked || !picked.text.trim()) {
    toast("실행 계획을 볼 SQL이 없습니다.", "warn");
    return;
  }
  if (actual && c.env === "prd" && !(await confirmSimple("운영 DB에서 실제 실행", `'${c.name}'(운영)에서 이 쿼리를 실제로 실행해 측정합니다. 무거운 쿼리면 DB에 부하를 줄 수 있습니다. 계속할까요?`, "실행"))) return;
  const o = await ensureOpen(t.connId);
  if (!o) return;
  t.running = true;
  paintTabs();
  paintToolbar();
  t.results.busy(true, actual ? "실제 실행해 측정 중" : "실행 계획 조회 중");
  try {
    const plan = await api.sqlExplain(t.connId, picked.text, actual);
    t.editor.flash(picked.base, picked.base + picked.text.length);
    t.results.showPlan(plan, {
      connId: t.connId,
      insert: (sql) => insertSql(sql, t.connId),
      rerun: (a) => explain(t, a),
    });
  } catch (e) {
    t.results.log("err", errText(e), picked.text);
    t.results.show([]);
    toast(errText(e), "error", 6000);
  } finally {
    t.running = false;
    t.results.busy(false);
    paintTabs();
    paintToolbar();
  }
}

export async function run(t: Tab, mode: "statement" | "script") {
  if (t.running) return;
  if (t.ai?.running) {
    toast("AI가 이 탭에서 쿼리를 실행 중입니다. 끝난 뒤에 실행하세요.", "warn");
    return;
  }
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
    let sent = performance.now();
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
      sent = performance.now();
      out = await api.sqlExecute(t.connId, text, true, null);
    }
    if (out.status === "blocked") {
      t.results.log("err", out.reason, out.statement.sql);
      toast(out.reason, "error");
      t.results.show([]);
      return;
    }
    const wallMs = performance.now() - sent;
    if (out.status === "done") {
      for (const it of out.items) if (it.ok) t.editor.flash(base + it.from, base + it.to);
      t.results.show(out.items, { wallMs });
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
    t = tabs.find((x) => x.connId === connId && !x.running && !x.ai?.running) ?? newTab({ connId: connId ?? null });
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

export interface AiRunEvent {
  phase: "start" | "done";
  runId: number;
  connId: string;
  client?: string;
  connName?: string;
  sql?: string;
  reason?: string;
  items?: ExecItem[];
  error?: string;
  cancelled?: boolean;
}

/**
 * Mirrors an AI (MCP) run_query in the connection's AI tab. Never writes into the user's own
 * tabs and never switches the active tab: the AI tab is reused only while it still holds the
 * AI's last SQL (the user has not edited it) and nothing runs in it; otherwise a new one opens
 * in the background. While the run lasts the tab is read-only and marked "AI 실행 중".
 */
export function aiRun(e: AiRunEvent) {
  if (e.phase === "start") {
    const sql = e.sql ?? "";
    let t = tabs.find((x) => x.ai && x.connId === e.connId && !x.ai.running && !x.running && x.editor.getText() === x.ai.sql);
    if (!t) t = newTab({ connId: e.connId, sql, title: `AI · ${e.connName ?? ""}`, activate: false });
    else if (t.editor.getText() !== sql) t.editor.setText(sql);
    t.dirty = false;
    t.ai = { client: e.client ?? "AI", runId: e.runId, running: true, sql };
    t.editor.setReadOnly(true);
    t.results.busy(true, `AI(${t.ai.client}) 실행 중`);
    paintTabs();
    if (t === active) paintToolbar();
    return;
  }
  const t = tabs.find((x) => x.ai?.runId === e.runId);
  if (!t?.ai) return;
  t.ai.running = false;
  t.editor.setReadOnly(false);
  t.results.busy(false);
  if (e.error) {
    t.results.show([]);
    t.results.log("err", `AI(${t.ai.client}) 실행 실패: ${e.error}`, t.ai.sql);
  } else {
    t.results.show(e.items ?? [], { fetchable: false });
    if (e.cancelled) t.results.log("warn", "AI 실행을 중지했습니다.");
    t.results.log("info", `AI(${t.ai.client})가 실행한 결과입니다. AI에게 보낸 행까지만 있으니, 전체를 보려면 이 탭에서 다시 실행하세요.`);
  }
  if (t !== active) {
    t.fresh = true;
    toast(`AI 쿼리 결과가 '${t.title}' 탭에 있습니다.`, e.error ? "warn" : "info", 4000);
  }
  paintTabs();
  if (t === active) paintToolbar();
}

export function initWorkspace(root: HTMLElement) {
  tabBar = h("div", { class: "etabs" });
  toolbar = h("div", { class: "toolbar" });
  area = h("div", { class: "tab-area" });
  vtabs = h("div", { class: "vtabs" });
  vsplit = h("div", { class: "split-x" });
  root.append(tabBar, h("div", { class: "ws-row" }, vtabs, vsplit, h("div", { class: "ws-main" }, toolbar, area)));
  dragSplit(
    vsplit,
    "x",
    (d) => {
      layout.width = Math.max(140, Math.min(480, layout.width + d));
      vtabs.style.width = `${layout.width}px`;
    },
    saveLayout,
  );
  applyLayout();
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
