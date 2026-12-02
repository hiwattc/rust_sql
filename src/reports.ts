// Reports screen: the report list (folders) on the left, one report on the right — 보기 (parameters →
// rendered page) or 편집 (template / datasets / parameters / CSS beside a live preview).
// The page runs in a sandboxed iframe (scripts only with the runtime's nonce, no network).
import { listen } from "@tauri-apps/api/event";
import { open as openDialog, save as saveDialog } from "@tauri-apps/plugin-dialog";
import {
  api,
  KIND_LABEL,
  type DatasetResult,
  type ParamKind,
  type ParamOption,
  type Report,
  type ReportDataset,
  type ReportParam,
  type ReportRun,
  type ReportSummary,
  type TreeMeta,
} from "./ipc";
import { newFolder, renderDocTree } from "./doctree";
import { codeEditor, type CodeHandle } from "./editor";
import { Grid } from "./grid";
import { btn, confirmSimple, modal, promptText } from "./dialogs";
import { activeTab } from "./workspace";
import { conn, on, state } from "./state";
import { currentMode, registerMode, setMode as setScreen } from "./modes";
import { clear, debounce, dragSplit, errText, fmtMs, fmtTime, h, icon, modKey, showMenu, toast, type MenuItem } from "./util";
import RUNTIME from "./report/runtime.js?raw";
import BASE_CSS from "./report/base.css?raw";
import { reportPage } from "./report/doc";

type EditTab = "template" | "datasets" | "params" | "css" | "info";

const KIND_NAMES: Record<ParamKind, string> = {
  text: "텍스트",
  number: "숫자",
  date: "날짜",
  datetime: "날짜·시간",
  select: "선택(하나)",
  multi: "선택(여러 개)",
  bool: "예/아니오",
};
const DATE_DEFAULTS = ["today", "today-7", "today-30", "month_start", "month_end", "prev_month_start", "prev_month_end", "year_start"];

let root: HTMLElement;
let side: HTMLElement;
let main: HTMLElement;
let list: ReportSummary[] = [];
let search = "";

let cur: Report | null = null;
let saved = "";
let mode: "view" | "edit" = "view";
let editTab: EditTab = "template";
let dsSel = 0;
let values: Record<string, unknown> = {};
let options: Record<string, ParamOption[]> = {};
let optionErrors: Record<string, string> = {};
let lastRun: ReportRun | null = null;
let running = false;
let external: string | null = null;
let frame: HTMLIFrameElement | null = null;
let statusEl: HTMLElement | null = null;
let paramsHost: HTMLElement | null = null;
let editors: CodeHandle[] = [];
let editW = Number(localStorage.getItem("sqltree.rpt.editW")) || 0.5;
/** Query every dataset again instead of reusing results fetched earlier with the same conditions. */
let fresh = localStorage.getItem("sqltree.rpt.fresh") === "1";

// ---- helpers ----

const clone = <T>(x: T): T => JSON.parse(JSON.stringify(x));
const dirty = () => !!cur && JSON.stringify(cur) !== saved;

function blankParam(): ReportParam {
  return { name: "", label: "", kind: "text", default: "", required: false, options: [], optionsSql: "", placeholder: "" };
}

function ymd(d: Date) {
  const p = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())}`;
}

/** Same rules as report::default_value (Rust), for the form before the first run. */
function defaultValue(p: ReportParam): unknown {
  const d = p.default.trim();
  if (p.kind === "date" || p.kind === "datetime") {
    const now = new Date();
    const y = now.getFullYear(), m = now.getMonth();
    let v: Date | null = null;
    if (d === "today") v = now;
    else if (d === "month_start") v = new Date(y, m, 1);
    else if (d === "month_end") v = new Date(y, m + 1, 0);
    else if (d === "prev_month_start") v = new Date(y, m - 1, 1);
    else if (d === "prev_month_end") v = new Date(y, m, 0);
    else if (d === "year_start") v = new Date(y, 0, 1);
    else {
      const r = /^today\s*([+-])\s*(\d+)$/.exec(d);
      if (r) v = new Date(y, m, now.getDate() + (r[1] === "-" ? -1 : 1) * Number(r[2]));
    }
    const s = v ? ymd(v) : d;
    return p.kind === "datetime" && v ? `${s} 00:00` : s;
  }
  if (p.kind === "multi") return d.split(",").map((x) => x.trim()).filter(Boolean);
  if (p.kind === "bool") return ["true", "1", "y", "yes"].includes(d.toLowerCase());
  return d;
}

function storedValues(id: string): Record<string, unknown> {
  try {
    return JSON.parse(localStorage.getItem(`sqltree.rpt.values.${id}`) || "{}");
  } catch {
    return {};
  }
}

function initValues() {
  if (!cur) return;
  const keep = storedValues(cur.id);
  values = {};
  for (const p of cur.params) values[p.name] = p.name in keep ? keep[p.name] : defaultValue(p);
}

function ago(ts: number) {
  const s = Math.max(0, Math.round((Date.now() - ts) / 1000));
  if (s < 60) return `${s}초 전`;
  if (s < 3600) return `${Math.floor(s / 60)}분 전`;
  return `${Math.floor(s / 3600)}시간 ${Math.floor((s % 3600) / 60)}분 전`;
}

function connName(id: string) {
  const c = conn(id);
  return c ? `${c.name} (${KIND_LABEL[c.kind]})` : id ? "(없는 연결)" : "(연결 없음)";
}

// ---- the page ----

/** The whole report page (see report/doc.ts). */
export function buildDoc(r: Report, run: ReportRun): string {
  return reportPage(r, run, RUNTIME, BASE_CSS);
}

function showDoc(doc: string, onShown?: (ms: number) => void) {
  if (!frame) return;
  const t0 = performance.now();
  frame.onload = () => onShown?.(performance.now() - t0);
  frame.srcdoc = doc;
}

function newFrame() {
  frame = h("iframe", { class: "rpt-iframe", sandbox: "allow-scripts", referrerpolicy: "no-referrer", title: "리포트" }) as HTMLIFrameElement;
  if (cur && lastRun) showDoc(buildDoc(cur, lastRun));
  return frame;
}

function setStatus(kind: "ok" | "warn" | "err" | "info", text: string, details: string[] = []) {
  if (!statusEl) return;
  clear(statusEl);
  statusEl.className = `rpt-status st-${kind}`;
  statusEl.append(h("span", null, text));
  if (details.length) {
    const more = h("details", { class: "rpt-status-more" }, h("summary", null, `경고 ${details.length}건`), h("ul", null, details.map((d) => h("li", null, d))));
    statusEl.append(more);
  }
}

/** Runs the datasets and shows the page. */
async function runReport() {
  if (!cur || running) return;
  running = true;
  paintHeadState();
  setStatus("info", "조회 중…");
  const t0 = performance.now();
  try {
    const out = await api.reportRun(cur, values, null, null, fresh);
    const wall = performance.now() - t0;
    lastRun = out;
    if (cur.id) localStorage.setItem(`sqltree.rpt.values.${cur.id}`, JSON.stringify(values));
    const doc = buildDoc(cur, out);
    showDoc(doc, (disp) => {
      const parts = out.datasets.map((d) => `${d.name} ${d.cachedAt ? "캐시" : fmtMs(d.elapsedMs)}`);
      const pass = Math.max(0, wall - out.elapsedMs);
      const rows = out.datasets.reduce((a, d) => a + d.rows.length, 0);
      const failed = out.datasets.filter((d) => d.error).length;
      const hits = out.datasets.filter((d) => d.cachedAt);
      const oldest = hits.length ? Math.min(...hits.map((d) => d.cachedAt!)) : 0;
      const cacheNote = hits.length
        ? ` · 캐시 재사용 ${hits.length}/${out.datasets.length} (${ago(oldest)} 조회한 결과, 새로 받으려면 '새로 조회')`
        : fresh ? " · 모두 새로 조회" : "";
      const text = `${out.error ? "템플릿 오류" : failed ? `데이터셋 오류 ${failed}건` : "조회 완료"} · ${rows.toLocaleString()}행 · ${fmtMs(Math.round(wall + disp))} (${[...parts, `렌더 ${fmtMs(out.renderMs)}`, `앱 전달 ${fmtMs(Math.round(pass))}`, `표시 ${fmtMs(Math.round(disp))}`].join(" · ")})${cacheNote}`;
      setStatus(out.error || failed ? "err" : out.warnings.length ? "warn" : "ok", text, out.warnings);
    });
  } catch (e) {
    setStatus("err", errText(e));
  } finally {
    running = false;
    paintHeadState();
  }
}

/** Template / CSS changed: render again with the data already here. */
const rerender = debounce(async () => {
  if (!cur || mode !== "edit") return;
  if (!lastRun) return;
  try {
    const out = await api.reportRender(cur, lastRun.datasets, values);
    lastRun = out;
    showDoc(buildDoc(cur, out));
    setStatus(out.error ? "err" : out.warnings.length ? "warn" : "ok", out.error ? `템플릿 오류${out.error.line ? ` (${out.error.line}행)` : ""}: ${out.error.message}` : `미리보기 갱신 · 렌더 ${fmtMs(out.renderMs)} (데이터는 마지막 조회 결과)`, out.warnings);
  } catch (e) {
    setStatus("err", errText(e));
  }
}, 500);

async function loadOptions() {
  options = {};
  optionErrors = {};
  if (!cur) return;
  for (const p of cur.params) if (p.options.length) options[p.name] = p.options;
  if (!cur.params.some((p) => (p.kind === "select" || p.kind === "multi") && p.optionsSql.trim()) || !cur.connId) return;
  try {
    const r = await api.reportOptions(cur);
    for (const [k, v] of Object.entries(r)) {
      if (v.Ok) options[k] = v.Ok;
      else if (v.Err) optionErrors[k] = v.Err;
    }
  } catch (e) {
    for (const p of cur.params) if (p.optionsSql.trim()) optionErrors[p.name] = errText(e);
  }
  paintParams();
}

// ---- parameter form ----

function multiPicker(p: ReportParam) {
  const sel = () => (Array.isArray(values[p.name]) ? (values[p.name] as string[]) : []);
  const label = () => {
    const v = sel();
    const opts = options[p.name] ?? [];
    if (!v.length) return "(전체)";
    const names = v.map((x) => opts.find((o) => o.value === x)?.label ?? x);
    return names.length > 2 ? `${names.slice(0, 2).join(", ")} 외 ${names.length - 2}` : names.join(", ");
  };
  const b = h("button", { class: "input rpt-multi", type: "button" }, label());
  b.addEventListener("click", () => {
    const opts = options[p.name] ?? [];
    const pop = h("div", { class: "rpt-pop" });
    const close = (e: MouseEvent) => {
      if (!pop.contains(e.target as Node) && e.target !== b) {
        pop.remove();
        document.removeEventListener("mousedown", close);
      }
    };
    const redraw = () => {
      clear(pop);
      pop.append(
        h(
          "div",
          { class: "rpt-pop-head" },
          h("button", { class: "tb-btn sm", onclick: () => ((values[p.name] = opts.map((o) => o.value)), (b.textContent = label()), redraw()) }, "모두"),
          h("button", { class: "tb-btn sm", onclick: () => ((values[p.name] = []), (b.textContent = label()), redraw()) }, "지우기"),
        ),
        opts.length
          ? h(
              "div",
              { class: "rpt-pop-list" },
              opts.map((o) => {
                const cb = h("input", { type: "checkbox", checked: sel().includes(o.value) });
                cb.addEventListener("change", () => {
                  const v = sel().filter((x) => x !== o.value);
                  values[p.name] = cb.checked ? [...v, o.value] : v;
                  b.textContent = label();
                });
                return h("label", { class: "rpt-pop-item" }, cb, o.label);
              }),
            )
          : h("div", { class: "muted rpt-pop-empty" }, optionErrors[p.name] ? `목록 오류: ${optionErrors[p.name]}` : "선택 목록이 없습니다 (조회 변수의 선택 목록·목록 SQL)."),
      );
    };
    redraw();
    document.body.append(pop);
    const r = b.getBoundingClientRect();
    pop.style.left = `${Math.min(r.left, window.innerWidth - 280)}px`;
    pop.style.top = `${r.bottom + 4}px`;
    setTimeout(() => document.addEventListener("mousedown", close), 0);
  });
  return b;
}

function paramControl(p: ReportParam): HTMLElement {
  const v = values[p.name];
  const set = (x: unknown) => (values[p.name] = x);
  const submit = (e: KeyboardEvent) => e.key === "Enter" && runReport();
  switch (p.kind) {
    case "number": {
      const i = h("input", { class: "input", type: "number", value: v == null ? "" : String(v), placeholder: p.placeholder });
      i.addEventListener("input", () => set(i.value));
      i.addEventListener("keydown", submit);
      return i;
    }
    case "date": {
      const i = h("input", { class: "input", type: "date", value: String(v ?? "") });
      i.addEventListener("change", () => set(i.value));
      return i;
    }
    case "datetime": {
      const i = h("input", { class: "input", type: "datetime-local", value: String(v ?? "").replace(" ", "T") });
      i.addEventListener("change", () => set(i.value.replace("T", " ")));
      return i;
    }
    case "bool": {
      const i = h("input", { type: "checkbox", checked: v === true || v === "true" });
      i.addEventListener("change", () => set(i.checked));
      return h("span", { class: "rpt-check" }, i);
    }
    case "select": {
      const opts = options[p.name] ?? [];
      const s = h(
        "select",
        { class: "input" },
        h("option", { value: "" }, p.required ? "— 선택 —" : "(전체)"),
        opts.map((o) => h("option", { value: o.value, selected: o.value === String(v ?? "") }, o.label)),
        v && !opts.some((o) => o.value === String(v)) ? h("option", { value: String(v), selected: true }, String(v)) : null,
      );
      s.addEventListener("change", () => set(s.value));
      if (optionErrors[p.name]) s.title = `목록 오류: ${optionErrors[p.name]}`;
      return s;
    }
    case "multi":
      return multiPicker(p);
    default: {
      const i = h("input", { class: "input", value: v == null ? "" : String(v), placeholder: p.placeholder });
      i.addEventListener("input", () => set(i.value));
      i.addEventListener("keydown", submit);
      return i;
    }
  }
}

function paintParams() {
  if (!paramsHost || !cur) return;
  clear(paramsHost);
  for (const p of cur.params) {
    if (!p.name) continue;
    paramsHost.append(h("label", { class: `rpt-param k-${p.kind}`, title: p.name }, h("span", null, (p.label || p.name) + (p.required ? " *" : "")), paramControl(p)));
  }
  const fb = h("input", { type: "checkbox", checked: fresh });
  fb.addEventListener("change", () => {
    fresh = fb.checked;
    localStorage.setItem("sqltree.rpt.fresh", fresh ? "1" : "0");
  });
  paramsHost.append(
    h(
      "label",
      { class: "rpt-fresh", title: "끄면: 같은 조건(연결·SQL·변수 값)으로 이미 조회한 데이터셋은 앱이 기억한 결과를 다시 씁니다 (앱을 끄면 사라짐).\n켜면: 모든 데이터셋을 DB에서 새로 조회합니다." },
      fb,
      "새로 조회",
    ),
    runButton(),
  );
}

// ---- exports ----

async function exportMenu(e: MouseEvent) {
  if (!cur) return;
  const r = (e.currentTarget as HTMLElement).getBoundingClientRect();
  const ready = !!lastRun && !lastRun.error;
  const ds = lastRun?.datasets.filter((d) => !d.error) ?? [];
  showMenu(r.left, r.bottom + 2, [
    { label: "브라우저에서 열기 (인쇄·PDF)", disabled: !ready, action: () => openInBrowser() },
    { label: "HTML 파일로 저장…", disabled: !ready, action: () => saveHtml() },
    { label: "엑셀로 저장 (데이터셋별 시트)…", disabled: !ds.length, action: () => saveXlsx() },
    { sep: true, label: "" },
    ...ds.map((d) => ({ label: `CSV: ${d.name} (${d.rows.length.toLocaleString()}행)…`, action: () => saveCsv(d) })),
    ...(ready ? [] : [{ label: "먼저 [조회]를 누르세요", disabled: true }]),
  ]);
}

async function openInBrowser() {
  if (!cur || !lastRun) return;
  try {
    await api.reportOpenBrowser(buildDoc(cur, lastRun), cur.name);
    toast("브라우저에서 열었습니다. 인쇄(Ctrl/⌘+P)에서 'PDF로 저장'을 고르면 PDF가 됩니다.", "ok", 5000);
  } catch (e) {
    toast(errText(e), "error");
  }
}

async function saveHtml() {
  if (!cur || !lastRun) return;
  const path = await saveDialog({ defaultPath: `${cur.name}.html`, filters: [{ name: "HTML", extensions: ["html"] }] });
  if (!path) return;
  try {
    await api.fileWrite(path, buildDoc(cur, lastRun));
    toast("HTML 파일로 저장했습니다. 브라우저로 열면 차트·표까지 그대로 보입니다.", "ok");
  } catch (e) {
    toast(errText(e), "error");
  }
}

async function saveXlsx() {
  if (!cur || !lastRun) return;
  const path = await saveDialog({ defaultPath: `${cur.name}.xlsx`, filters: [{ name: "Excel", extensions: ["xlsx"] }] });
  if (!path) return;
  try {
    await api.reportXlsx(path, lastRun.datasets.filter((d) => !d.error).map((d) => ({ name: d.name, columns: d.columns, rows: d.rows })));
    toast("엑셀 파일로 저장했습니다.", "ok");
  } catch (e) {
    toast(errText(e), "error");
  }
}

async function saveCsv(d: DatasetResult) {
  const path = await saveDialog({ defaultPath: `${cur?.name ?? "report"}-${d.name}.csv`, filters: [{ name: "CSV", extensions: ["csv"] }] });
  if (!path) return;
  const q = (v: unknown) => {
    const s = v == null ? "" : String(v);
    return /[",\n\r]/.test(s) ? `"${s.replace(/"/g, '""')}"` : s;
  };
  const text = [d.columns.map(q).join(","), ...d.rows.map((r) => r.map(q).join(","))].join("\r\n");
  try {
    await api.fileWrite(path, text, true);
    toast("CSV로 저장했습니다.", "ok");
  } catch (e) {
    toast(errText(e), "error");
  }
}

// ---- list ----

let treeMeta: TreeMeta = { folders: [], order: [] };

let reloadSeq = 0;

/** Reloads the list and tree; only the latest of overlapping reloads is shown (moves trigger two). */
async function reloadList() {
  const n = ++reloadSeq;
  try {
    const [l, m] = await Promise.all([api.reportList(), api.treeGet("report")]);
    if (n !== reloadSeq) return;
    [list, treeMeta] = [l, m];
  } catch (e) {
    if (n === reloadSeq) toast(errText(e), "error");
  }
  if (n === reloadSeq) paintSide();
}

function paintSide() {
  clear(side);
  const searchBox = h("input", { class: "input rpt-search", placeholder: "리포트 검색", value: search });
  searchBox.addEventListener("input", () => {
    search = searchBox.value;
    paintSide();
    const s = side.querySelector<HTMLInputElement>(".rpt-search");
    s?.focus();
    s?.setSelectionRange(search.length, search.length);
  });
  side.append(
    h(
      "div",
      { class: "rpt-side-head" },
      h("b", null, "리포트 ", h("small", { class: "muted" }, String(list.length))),
      h("div", { class: "grow" }),
      h("button", { class: "icon-btn", title: "새 폴더", onclick: () => newFolder("report", "", reloadList) }, icon("folderPlus")),
      h("button", { class: "icon-btn", title: "새 리포트", onclick: () => newReport() }, icon("plus")),
      h(
        "button",
        {
          class: "icon-btn",
          title: "더 보기",
          onclick: (e: MouseEvent) => {
            const r = (e.currentTarget as HTMLElement).getBoundingClientRect();
            showMenu(r.left, r.bottom + 2, [
              { label: "새 폴더…", action: () => newFolder("report", "", reloadList) },
              { label: "리포트 파일 가져오기 (.sqltree-report.json)…", action: () => importReport() },
              { label: "삭제한 리포트 되살리기…", action: () => deletedDialog() },
              { label: "샘플 다시 설치", action: () => reinstallSamples(reloadList) },
            ]);
          },
        },
        icon("more"),
      ),
    ),
    searchBox,
  );
  const box = h("div", { class: "rpt-list" });
  side.append(box);
  if (!list.length && !treeMeta.folders.length) {
    box.append(
      h(
        "div",
        { class: "rpt-empty-side" },
        h("p", null, "리포트가 없습니다."),
        h("button", { class: "tb-btn", onclick: () => newReport() }, "새 리포트"),
        h("button", { class: "tb-btn", onclick: () => reinstallSamples(reloadList) }, "샘플 리포트 넣기"),
        h("p", { class: "muted" }, "Claude Code에서 \"주문 테이블로 월별 매출 리포트 만들어줘\"처럼 부탁해도 됩니다 (MCP)."),
      ),
    );
    return;
  }
  renderDocTree(box, {
    kind: "report",
    label: "리포트",
    items: list.map((r) => ({
      id: r.id,
      name: r.name,
      folder: r.folder,
      icon: "report",
      tip: `${r.name}${r.description ? `\n${r.description}` : ""}\n${connName(r.connId)} · 데이터셋 ${r.datasets}개\n수정 ${fmtTime(r.updatedAt)}${r.updatedBy.startsWith("mcp") ? ` (AI: ${r.updatedBy.slice(4)})` : ""}\n끌어서 다른 폴더로 옮기거나 순서를 바꿀 수 있습니다`,
      badge: r.updatedBy.startsWith("mcp") ? "AI" : undefined,
      badgeTip: r.updatedBy.startsWith("mcp") ? `AI가 마지막으로 수정 (${r.updatedBy.slice(4)})` : undefined,
    })),
    meta: treeMeta,
    activeId: cur?.id ?? null,
    search,
    closedKey: "sqltree.rpt.tree.closed",
    onOpen: (id) => void openReport(id),
    itemMenu,
    onNew: (folder) => void newReport(folder),
    reload: reloadList,
  });
}

/** Puts back the samples that come with the app (missing ones only). */
export async function reinstallSamples(reload: () => Promise<void>) {
  try {
    const r = await api.samplesInstall();
    toast(r.reports + r.artifacts ? `샘플을 넣었습니다: 리포트 ${r.reports}개, 아티팩트 ${r.artifacts}개` : "빠진 샘플이 없습니다 (같은 이름이 이미 있음).", "info", 4000);
    await reload();
  } catch (e) {
    toast(errText(e), "error");
  }
}

function itemMenu(id: string): MenuItem[] {
  return [
    { label: "보기", action: () => openReport(id, { mode: "view" }) },
    { label: "편집", action: () => openReport(id, { mode: "edit" }) },
    { sep: true, label: "" },
    { label: "복제", action: () => duplicate(id) },
    { label: "파일로 내보내기…", action: () => exportReport(id) },
    { label: "이력 (이전 버전)…", action: () => openReport(id).then(() => historyDialog()) },
    { label: "최상위로 옮기기", action: () => api.treeMoveItems("report", [id], "", null).then(reloadList).catch((e) => toast(errText(e), "error")) },
    { sep: true, label: "" },
    { label: "삭제…", danger: true, action: () => removeReport(id) },
  ];
}

// ---- open / save ----

async function confirmLeave() {
  if (!dirty()) return true;
  return confirmSimple("저장하지 않은 변경", `'${cur?.name}'의 변경 내용을 저장하지 않았습니다. 버리고 계속할까요?`, "버리기", true);
}

function destroyEditors() {
  for (const e of editors) e.view.destroy();
  editors = [];
}

export async function openReport(id: string, opts: { mode?: "view" | "edit"; params?: Record<string, unknown>; run?: boolean; force?: boolean } = {}) {
  if (!opts.force && cur?.id !== id && !(await confirmLeave())) return false;
  if (!reportsVisible()) showReports(true);
  try {
    const r = await api.reportGet(id);
    destroyEditors();
    cur = r;
    saved = JSON.stringify(r);
    external = null;
    lastRun = null;
    dsSel = 0;
    mode = opts.mode ?? (r.template.trim() ? "view" : "edit");
    initValues();
    if (opts.params) for (const [k, v] of Object.entries(opts.params)) values[k] = v;
    paintSide();
    paintMain();
    await loadOptions();
    if (opts.run !== false && (mode === "view" || r.datasets.length)) await runReport();
    return true;
  } catch (e) {
    toast(errText(e), "error");
    return false;
  }
}

async function save() {
  if (!cur) return;
  try {
    const r = await api.reportSave(cur);
    cur = r.report;
    saved = JSON.stringify(cur);
    external = null;
    await reloadList();
    paintHeadState();
    if (r.warnings.length) toast(`저장했습니다. 확인할 점: ${r.warnings.join(" / ")}`, "warn", 7000);
    else toast("저장했습니다.", "ok", 1500);
  } catch (e) {
    toast(errText(e), "error");
  }
}

function starter(name: string): Report {
  const c = activeTab()?.connId ?? state.conns[0]?.id ?? "";
  return {
    id: "",
    name,
    folder: "",
    description: "",
    connId: c,
    params: [
      { ...blankParam(), name: "시작일", label: "시작일", kind: "date", default: "month_start", required: true },
      { ...blankParam(), name: "끝일", label: "끝일", kind: "date", default: "today", required: true },
    ],
    datasets: [{ name: "목록", connId: "", sql: "SELECT 1 AS 번호, '예시' AS 이름", maxRows: 0, noCache: false }],
    template:
      '<h1>{{ report.name }}</h1>\n<p class="muted">{{ params.시작일 }} ~ {{ params.끝일 }} · 생성 {{ now() }}</p>\n\n<div class="kpis">\n  <div class="kpi"><span>행 수</span><b>{{ 목록.count | number }}</b></div>\n</div>\n\n<h2>목록</h2>\n<div data-table data-ds="목록" data-sort></div>\n',
    css: "",
    updatedAt: 0,
    updatedBy: "",
  };
}

async function newReport(folder = "") {
  if (!(await confirmLeave())) return;
  const name = await promptText(folder ? `새 리포트 (${folder} 안)` : "새 리포트", "리포트 이름", "새 리포트");
  if (!name?.trim()) return;
  try {
    const r = await api.reportSave({ ...starter(name.trim()), folder });
    await reloadList();
    await openReport(r.report.id, { mode: "edit", force: true });
  } catch (e) {
    toast(errText(e), "error");
  }
}

async function duplicate(id: string) {
  try {
    const r = await api.reportGet(id);
    const copy = { ...clone(r), id: "", name: `${r.name} 복사본` };
    const s = await api.reportSave(copy);
    await reloadList();
    await openReport(s.report.id, { force: !dirty() });
  } catch (e) {
    toast(errText(e), "error");
  }
}

async function removeReport(id: string) {
  const r = list.find((x) => x.id === id);
  if (!(await confirmSimple("리포트 삭제", `'${r?.name ?? id}' 리포트를 삭제할까요? (삭제한 리포트는 목록 메뉴 > '삭제한 리포트 되살리기'에서 되살릴 수 있습니다)`, "삭제", true))) return;
  try {
    await api.reportDelete(id);
    if (cur?.id === id) {
      destroyEditors();
      cur = null;
      lastRun = null;
      paintMain();
    }
    await reloadList();
  } catch (e) {
    toast(errText(e), "error");
  }
}

async function exportReport(id: string) {
  try {
    const r = await api.reportGet(id);
    const path = await saveDialog({ defaultPath: `${r.name}.sqltree-report.json`, filters: [{ name: "sqltree 리포트", extensions: ["json"] }] });
    if (!path) return;
    const c = conn(r.connId);
    // The connection travels by name (ids differ between installations); no passwords anywhere.
    const out = { format: "sqltree-report", version: 1, connection: c ? { name: c.name, kind: c.kind } : null, report: { ...r, id: "", connId: "" } };
    await api.fileWrite(path, JSON.stringify(out, null, 2));
    toast("리포트를 파일로 내보냈습니다 (연결 비밀번호는 들어가지 않습니다).", "ok");
  } catch (e) {
    toast(errText(e), "error");
  }
}

async function importReport() {
  const path = await openDialog({ multiple: false, filters: [{ name: "sqltree 리포트", extensions: ["json"] }] });
  if (!path || Array.isArray(path)) return;
  try {
    const data = JSON.parse(await api.fileRead(path as string));
    if (data?.format !== "sqltree-report" || !data.report) throw new Error("sqltree 리포트 파일이 아닙니다.");
    const r: Report = { ...data.report, id: "", connId: "" };
    // Same connection name (and kind) as on the exporting side, else the current tab's.
    const want = data.connection as { name: string; kind: string } | null;
    const match = want ? state.conns.find((c) => c.name === want.name && c.kind === want.kind) ?? state.conns.find((c) => c.name === want.name) : undefined;
    r.connId = match?.id ?? activeTab()?.connId ?? "";
    r.datasets = (r.datasets ?? []).map((d: ReportDataset) => ({ ...d, connId: "" }));
    const s = await api.reportSave(r);
    await reloadList();
    await openReport(s.report.id, { mode: "edit", force: !dirty() });
    if (want && !match) toast(`원래 연결 '${want.name}'이(가) 없어 다른 연결로 정했습니다. 편집 > 정보에서 연결을 확인하세요.`, "warn", 7000);
  } catch (e) {
    toast(errText(e), "error");
  }
}

function historyDialog() {
  if (!cur) return;
  const id = cur.id;
  const body = h("div", { class: "rpt-hist" }, h("div", { class: "muted" }, "불러오는 중…"));
  const m = modal(`이력 — ${cur.name}`, body, [btn("닫기", "btn-ghost", () => m.close())], { width: 560 });
  api
    .reportVersions(id)
    .then((vs) => {
      clear(body);
      if (!vs.length) {
        body.append(h("p", { class: "muted" }, "이전 버전이 없습니다. 저장할 때마다 이전 버전이 남습니다 (최근 20개)."));
        return;
      }
      body.append(
        h("p", { class: "muted" }, "버전을 불러오면 편집 중인 내용이 그 버전으로 바뀝니다. 저장해야 확정됩니다."),
        h(
          "table",
          { class: "rpt-hist-table" },
          h("tbody", null, vs.map((v) =>
            h(
              "tr",
              null,
              h("td", null, fmtTime(v.ts)),
              h("td", null, v.name),
              h("td", { class: "muted" }, v.updatedBy.startsWith("mcp") ? `AI (${v.updatedBy.slice(4)})` : v.updatedBy === "ui" ? "앱" : v.updatedBy || "-"),
              h(
                "td",
                null,
                h("button", {
                  class: "tb-btn sm",
                  onclick: async () => {
                    try {
                      const r = await api.reportVersion(id, v.ts);
                      if (!cur || cur.id !== id) return;
                      destroyEditors();
                      cur = { ...r, id, updatedAt: cur.updatedAt, updatedBy: cur.updatedBy };
                      m.close();
                      paintMain();
                      await loadOptions();
                      await runReport();
                      toast("이전 버전을 불러왔습니다. 저장하면 확정됩니다.", "info", 4000);
                    } catch (e) {
                      toast(errText(e), "error");
                    }
                  },
                }, "불러오기"),
              ),
            ),
          )),
        ),
      );
    })
    .catch((e) => {
      clear(body);
      body.append(h("p", { class: "err" }, errText(e)));
    });
}

function deletedDialog() {
  const body = h("div", { class: "rpt-hist" }, h("div", { class: "muted" }, "불러오는 중…"));
  const m = modal("삭제한 리포트", body, [btn("닫기", "btn-ghost", () => m.close())], { width: 520 });
  api.reportDeleted().then((vs) => {
    clear(body);
    if (!vs.length) {
      body.append(h("p", { class: "muted" }, "삭제한 리포트가 없습니다."));
      return;
    }
    body.append(
      h(
        "table",
        { class: "rpt-hist-table" },
        h("tbody", null, vs.map((v) => {
          const [id, name] = v.name.split("|");
          return h(
            "tr",
            null,
            h("td", null, name),
            h("td", { class: "muted" }, fmtTime(v.ts)),
            h(
              "td",
              null,
              h("button", {
                class: "tb-btn sm",
                onclick: async () => {
                  try {
                    const r = await api.reportVersion(id, v.ts);
                    await api.reportSave({ ...r, id });
                    m.close();
                    await reloadList();
                    await openReport(id, { force: !dirty() });
                    toast(`'${name}'을(를) 되살렸습니다.`, "ok");
                  } catch (e) {
                    toast(errText(e), "error");
                  }
                },
              }, "되살리기"),
            ),
          );
        })),
      ),
    );
  });
}

// ---- main area ----

let headState: HTMLElement | null = null;

function paintHeadState() {
  if (!headState || !cur) return;
  clear(headState);
  if (external) {
    headState.append(
      h(
        "span",
        { class: "rpt-ext" },
        external,
        h("button", { class: "tb-btn sm", onclick: () => openReport(cur!.id, { mode, force: true }) }, "다시 불러오기"),
      ),
    );
  }
  headState.append(
    h(
      "button",
      { class: `tb-btn${dirty() ? " primary" : ""}`, disabled: !dirty(), title: `저장 (${modKey}+S)`, onclick: () => save() },
      dirty() ? "저장 •" : "저장됨",
    ),
  );
  paramsHost?.querySelector(".rpt-run")?.replaceWith(runButton());
}

function runButton() {
  return h(
    "button",
    { class: "tb-btn run rpt-run", disabled: running, title: `조회 (${modKey}+Enter)`, onclick: () => runReport() },
    h("span", null, icon("play"), running ? "조회 중" : "조회"),
  );
}

function markDirty() {
  paintHeadState();
}

function paintMain() {
  clear(main);
  frame = null;
  statusEl = null;
  paramsHost = null;
  headState = null;
  if (!cur) {
    main.append(
      h(
        "div",
        { class: "rpt-welcome" },
        icon("report", "ic-big"),
        h("h2", null, "리포트"),
        h("p", null, "조회 변수로 데이터셋(SQL)을 실행하고, 그 결과를 HTML 템플릿에 채워 화면·인쇄용 보고서를 만듭니다."),
        h("p", { class: "muted" }, "왼쪽 목록에서 고르거나 새로 만드세요. Claude Code(MCP)에게 \"…리포트 만들어줘\"라고 부탁하면 SQL 작성부터 화면 디자인까지 해 줍니다."),
        h("button", { class: "tb-btn primary", onclick: () => newReport() }, "새 리포트"),
      ),
    );
    return;
  }
  const r = cur;
  const seg = h(
    "div",
    { class: "seg" },
    h("button", { class: `seg-btn${mode === "view" ? " on" : ""}`, onclick: () => setMode("view") }, "보기"),
    h("button", { class: `seg-btn${mode === "edit" ? " on" : ""}`, onclick: () => setMode("edit") }, "편집"),
  );
  headState = h("div", { class: "rpt-head-state" });
  main.append(
    h(
      "div",
      { class: "rpt-head" },
      h(
        "div",
        { class: "rpt-title" },
        h("b", null, r.name),
        h("small", { class: "muted" }, [r.folder, connName(r.connId)].filter(Boolean).join(" · ")),
      ),
      seg,
      h("div", { class: "grow" }),
      headState,
      h("button", { class: "tb-btn", title: "내보내기: 브라우저(인쇄·PDF), HTML, 엑셀, CSV", onclick: (e: MouseEvent) => exportMenu(e) }, "내보내기 ▾"),
      h(
        "button",
        {
          class: "icon-btn",
          title: "더 보기",
          onclick: (e: MouseEvent) => {
            const b = (e.currentTarget as HTMLElement).getBoundingClientRect();
            showMenu(b.left - 160, b.bottom + 2, [
              { label: "이력 (이전 버전)…", action: () => historyDialog() },
              {
                label: "캐시 비우기 (모든 리포트)",
                action: async () => {
                  const n = await api.reportCacheClear();
                  toast(n ? `기억해 둔 데이터셋 결과 ${n}개를 지웠습니다. 다음 조회는 DB에서 새로 가져옵니다.` : "기억해 둔 결과가 없습니다.", "info");
                },
              },
              { label: "복제", action: () => duplicate(r.id) },
              { label: "파일로 내보내기…", action: () => exportReport(r.id) },
              { sep: true, label: "" },
              { label: "삭제…", danger: true, action: () => removeReport(r.id) },
            ]);
          },
        },
        icon("more"),
      ),
    ),
  );
  paintHeadState();
  if (mode === "view") {
    paramsHost = h("div", { class: "rpt-params" });
    statusEl = h("div", { class: "rpt-status" });
    main.append(h("div", { class: "rpt-bar" }, paramsHost), statusEl, h("div", { class: "rpt-frame-wrap" }, newFrame()));
    paintParams();
    if (!lastRun) setStatus("info", "[조회]를 누르면 데이터셋을 실행해 리포트를 만듭니다.");
  } else {
    paintEdit();
  }
}

function setMode(m: "view" | "edit") {
  if (m === mode) return;
  destroyEditors();
  mode = m;
  paintMain();
  if (m === "view" && !lastRun) void runReport();
}

// ---- editor ----

function paintEdit() {
  if (!cur) return;
  const left = h("div", { class: "rpt-edit" });
  const right = h("div", { class: "rpt-preview" });
  const grip = h("div", { class: "split-x" });
  const row = h("div", { class: "rpt-edit-row" }, left, grip, right);
  const apply = () => (left.style.flex = `0 0 ${Math.round(editW * 1000) / 10}%`);
  apply();
  dragSplit(
    grip,
    "x",
    (d) => {
      editW = Math.max(0.25, Math.min(0.75, editW + d / (row.clientWidth || 1)));
      apply();
    },
    () => localStorage.setItem("sqltree.rpt.editW", String(editW)),
  );
  main.append(row);
  const tabs: [EditTab, string][] = [
    ["template", "템플릿"],
    ["datasets", `데이터셋 ${cur.datasets.length}`],
    ["params", `조회 변수 ${cur.params.length}`],
    ["css", "CSS"],
    ["info", "정보"],
  ];
  const panel = h("div", { class: "rpt-panel" });
  left.append(
    h(
      "div",
      { class: "rpt-tabs" },
      tabs.map(([k, label]) =>
        h(
          "button",
          {
            class: `rpt-tab${editTab === k ? " on" : ""}`,
            onclick: () => {
              editTab = k;
              destroyEditors();
              paintMain();
            },
          },
          label,
        ),
      ),
      h("div", { class: "grow" }),
      h("a", { class: "rpt-help", href: "#", onclick: (e: MouseEvent) => (e.preventDefault(), helpDialog()) }, "작성법"),
    ),
    panel,
  );
  paramsHost = h("div", { class: "rpt-params compact" });
  statusEl = h("div", { class: "rpt-status" });
  right.append(h("div", { class: "rpt-bar" }, paramsHost), statusEl, h("div", { class: "rpt-frame-wrap" }, newFrame()));
  paintParams();
  if (!lastRun) setStatus("info", `[조회] 또는 ${modKey}+Enter로 데이터셋을 실행해 미리 봅니다. 템플릿·CSS를 고치면 마지막 데이터로 바로 다시 그립니다.`);
  switch (editTab) {
    case "template":
    case "css": {
      const key = editTab;
      const host = h("div", { class: "rpt-code" });
      panel.append(host);
      const ed = codeEditor(host, cur[key], key === "template" ? "html" : "css", {
        onChange: (t) => {
          if (!cur) return;
          cur[key] = t;
          markDirty();
          rerender();
        },
        run: () => runReport(),
        save: () => save(),
      });
      editors.push(ed);
      setTimeout(() => ed.focus(), 0);
      break;
    }
    case "datasets":
      paintDatasets(panel);
      break;
    case "params":
      paintParamDefs(panel);
      break;
    case "info":
      paintInfo(panel);
      break;
  }
}

function connSelect(value: string, withDefault: boolean, onChange: (id: string) => void) {
  const s = h(
    "select",
    { class: "input" },
    withDefault ? h("option", { value: "" }, `기본 연결 — ${connName(cur?.connId ?? "")}`) : h("option", { value: "" }, "— 연결 선택 —"),
    state.conns.map((c) => h("option", { value: c.id, selected: c.id === value }, `${c.name} · ${KIND_LABEL[c.kind]}${c.env === "prd" ? " · 운영" : ""}`)),
  );
  s.addEventListener("change", () => onChange(s.value));
  return s;
}

function paintDatasets(panel: HTMLElement) {
  if (!cur) return;
  const r = cur;
  if (dsSel >= r.datasets.length) dsSel = Math.max(0, r.datasets.length - 1);
  const listEl = h("div", { class: "rpt-ds-list" });
  const detail = h("div", { class: "rpt-ds-detail" });
  panel.append(h("div", { class: "rpt-ds" }, listEl, detail));
  const repaint = () => {
    destroyEditors();
    paintMain();
  };
  listEl.append(
    ...r.datasets.map((d, i) =>
      h("div", { class: `rpt-ds-item${i === dsSel ? " on" : ""}`, onclick: () => ((dsSel = i), repaint()) }, h("span", null, d.name || "(이름 없음)")),
    ),
    h(
      "button",
      {
        class: "tb-btn sm",
        onclick: () => {
          let n = r.datasets.length + 1;
          while (r.datasets.some((d) => d.name === `데이터${n}`)) n++;
          r.datasets.push({ name: `데이터${n}`, connId: "", sql: "SELECT ", maxRows: 0, noCache: false });
          dsSel = r.datasets.length - 1;
          markDirty();
          repaint();
        },
      },
      "+ 데이터셋",
    ),
  );
  const d = r.datasets[dsSel];
  if (!d) {
    detail.append(h("p", { class: "muted" }, "데이터셋이 없습니다. [+ 데이터셋]으로 추가하세요."));
    return;
  }
  const name = h("input", { class: "input", value: d.name });
  name.addEventListener("change", () => {
    d.name = name.value.trim();
    markDirty();
    repaint();
  });
  const maxRows = h("input", { class: "input", type: "number", min: "1", value: d.maxRows ? String(d.maxRows) : "", placeholder: "5000" });
  maxRows.addEventListener("change", () => {
    d.maxRows = Math.max(0, Number(maxRows.value) || 0);
    markDirty();
  });
  const nc = h("input", { type: "checkbox", checked: !!d.noCache });
  nc.addEventListener("change", () => {
    d.noCache = nc.checked;
    markDirty();
  });
  const noCache = h("label", { class: "field-inline", title: "켜면 이 데이터셋은 기억해 둔 결과를 쓰지 않고 [조회]할 때마다 DB에서 새로 가져옵니다 (실시간 현황처럼 자주 바뀌는 데이터)" }, nc, "캐시 안 함");
  const sqlHost = h("div", { class: "rpt-code rpt-sql" });
  const result = h("div", { class: "rpt-ds-result" });
  const testRun = async () => {
    if (!cur) return;
    clear(result);
    result.append(h("div", { class: "muted" }, "실행 중…"));
    try {
      const out = await api.reportRun(cur, values, [d.name], 500, true);
      const res = out.datasets[0];
      clear(result);
      if (!res) return;
      if (res.error) {
        result.append(h("div", { class: "rpt-ds-err" }, res.error));
        return;
      }
      // Keep the preview's data in step with this dataset.
      if (lastRun) {
        const i = lastRun.datasets.findIndex((x) => x.name === res.name);
        if (i >= 0) lastRun.datasets[i] = res;
        else lastRun.datasets.push(res);
        rerender();
      }
      result.append(
        h(
          "div",
          { class: "rpt-ds-info" },
          `${res.rows.length.toLocaleString()}행${res.truncated ? "+ (미리보기 500행까지)" : ""} · ${fmtMs(res.elapsedMs)} · 컬럼: `,
          ...res.columns.map((c, k) =>
            h("code", { class: "rpt-col", title: "클릭하면 템플릿에 쓸 수 있는 표현을 복사합니다", onclick: () => navigator.clipboard?.writeText(`{{ r.${c} }}`).then(() => toast(`{{ r.${c} }} 복사 (for r in ${d.name}.rows 안에서)`, "info", 2500)) }, c + (res.numeric[k] ? " #" : "")),
          ),
        ),
      );
      const g = new Grid(
        res.columns.map((c, k) => ({ name: c, typeName: res.numeric[k] ? "NUMBER" : "TEXT", numeric: res.numeric[k] })),
        res.rows.map((row) => row.map((v) => (v == null ? null : String(v)))),
        {},
      );
      result.append(h("div", { class: "rpt-ds-grid" }, g.el));
    } catch (e) {
      clear(result);
      result.append(h("div", { class: "rpt-ds-err" }, errText(e)));
    }
  };
  detail.append(
    h(
      "div",
      { class: "rpt-ds-fields" },
      h("label", { class: "field-inline" }, h("span", null, "이름"), name),
      h(
        "label",
        { class: "field-inline" },
        h("span", null, "연결"),
        connSelect(d.connId, true, (id) => {
          d.connId = id;
          markDirty();
          repaint();
        }),
      ),
      h("label", { class: "field-inline sm" }, h("span", null, "최대 행"), maxRows),
      noCache,
      h("div", { class: "grow" }),
      h("button", { class: "tb-btn run", title: `이 데이터셋만 실행 (${modKey}+Enter)`, onclick: () => testRun() }, h("span", null, icon("play"), "실행")),
      h(
        "button",
        {
          class: "icon-btn",
          title: "데이터셋 삭제",
          onclick: async () => {
            if (!(await confirmSimple("데이터셋 삭제", `데이터셋 '${d.name}'을(를) 뺄까요? (저장해야 확정)`, "빼기", true))) return;
            r.datasets.splice(dsSel, 1);
            dsSel = Math.max(0, dsSel - 1);
            markDirty();
            repaint();
          },
        },
        icon("trash"),
      ),
    ),
    h("div", { class: "rpt-hint muted" }, "조회 변수는 :이름 (예: WHERE d >= :시작일), 다중 선택은 IN (:부서), 값이 없을 때 빠질 조건은 [[ AND x = :이름 ]]. 조회 문장만 실행됩니다."),
    sqlHost,
    result,
  );
  const ed = codeEditor(sqlHost, d.sql, "sql", {
    kind: conn(d.connId || r.connId)?.kind,
    onChange: (t) => {
      d.sql = t;
      markDirty();
    },
    run: () => testRun(),
    save: () => save(),
  });
  editors.push(ed);
}

function paintParamDefs(panel: HTMLElement) {
  if (!cur) return;
  const r = cur;
  const repaint = () => {
    destroyEditors();
    paintMain();
    void loadOptions();
  };
  const changed = () => {
    markDirty();
    paintParams();
  };
  const rows = r.params.map((p, i) => {
    const name = h("input", { class: "input", value: p.name, placeholder: "이름 (SQL :이름)" });
    name.addEventListener("change", () => {
      const old = p.name;
      p.name = name.value.trim();
      if (old in values) {
        values[p.name] = values[old];
        delete values[old];
      }
      changed();
    });
    const label = h("input", { class: "input", value: p.label, placeholder: "화면 표시 이름" });
    label.addEventListener("change", () => ((p.label = label.value), changed()));
    const kind = h("select", { class: "input" }, (Object.keys(KIND_NAMES) as ParamKind[]).map((k) => h("option", { value: k, selected: k === p.kind }, KIND_NAMES[k])));
    kind.addEventListener("change", () => {
      p.kind = kind.value as ParamKind;
      values[p.name] = defaultValue(p);
      markDirty();
      repaint();
    });
    const listId = `rpt-dd-${i}`;
    const def = h("input", { class: "input", value: p.default, placeholder: p.kind === "date" || p.kind === "datetime" ? "today, month_start …" : "기본값", list: listId });
    def.addEventListener("change", () => {
      p.default = def.value;
      values[p.name] = defaultValue(p);
      changed();
    });
    const req = h("input", { type: "checkbox", checked: p.required });
    req.addEventListener("change", () => ((p.required = req.checked), changed()));
    const del = h("button", { class: "icon-btn", title: "조회 변수 빼기", onclick: () => (r.params.splice(i, 1), markDirty(), repaint()) }, icon("trash"));
    const line = h(
      "div",
      { class: "rpt-pdef" },
      name,
      label,
      kind,
      def,
      h("datalist", { id: listId }, (p.kind === "date" || p.kind === "datetime" ? DATE_DEFAULTS : []).map((x) => h("option", { value: x }))),
      h("label", { class: "rpt-req", title: "필수 (비어 있으면 조회하지 않음)" }, req, "필수"),
      del,
    );
    if (p.kind !== "select" && p.kind !== "multi") return line;
    const opts = h("textarea", { class: "input rpt-opts", rows: 3, placeholder: "직접 목록: 한 줄에 하나, 값=표시 이름 (예: A=A팀)" });
    opts.value = p.options.map((o) => (o.label && o.label !== o.value ? `${o.value}=${o.label}` : o.value)).join("\n");
    opts.addEventListener("change", () => {
      p.options = opts.value
        .split("\n")
        .map((l) => l.trim())
        .filter(Boolean)
        .map((l) => {
          const [v, ...rest] = l.split("=");
          return { value: v.trim(), label: (rest.join("=") || v).trim() };
        });
      markDirty();
      void loadOptions();
    });
    const sqlIn = h("textarea", { class: "input rpt-opts mono", rows: 3, placeholder: "또는 목록 SQL: SELECT 값, 표시이름 FROM … (기본 연결에서 실행)" });
    sqlIn.value = p.optionsSql;
    sqlIn.addEventListener("change", () => {
      p.optionsSql = sqlIn.value;
      markDirty();
      void loadOptions();
    });
    return h("div", { class: "rpt-pdef-wrap" }, line, h("div", { class: "rpt-pdef-opts" }, opts, sqlIn, optionErrors[p.name] ? h("div", { class: "rpt-ds-err" }, `목록 SQL 오류: ${optionErrors[p.name]}`) : null));
  });
  panel.append(
    h(
      "div",
      { class: "rpt-pdefs" },
      h("div", { class: "rpt-hint muted" }, "조회 변수는 데이터셋 SQL에서 :이름, 템플릿에서 {{ params.이름 }}로 씁니다. 날짜 기본값: today, today-7, month_start, month_end, prev_month_start, prev_month_end, year_start."),
      rows.length ? rows : h("p", { class: "muted" }, "조회 변수가 없습니다."),
      h(
        "button",
        {
          class: "tb-btn sm",
          onclick: () => {
            let n = r.params.length + 1;
            while (r.params.some((p) => p.name === `변수${n}`)) n++;
            r.params.push({ ...blankParam(), name: `변수${n}` });
            markDirty();
            repaint();
          },
        },
        "+ 조회 변수",
      ),
    ),
  );
}

function paintInfo(panel: HTMLElement) {
  if (!cur) return;
  const r = cur;
  const name = h("input", { class: "input", value: r.name });
  name.addEventListener("change", () => ((r.name = name.value), markDirty()));
  const folder = h("input", { class: "input", value: r.folder, list: "rpt-folders", placeholder: "예: 영업/월간 (비우면 맨 위)" });
  folder.addEventListener("change", () => ((r.folder = folder.value), markDirty()));
  const desc = h("textarea", { class: "input", rows: 4 });
  desc.value = r.description;
  desc.addEventListener("change", () => ((r.description = desc.value), markDirty()));
  const folders = [...new Set(list.map((x) => x.folder).filter(Boolean))];
  panel.append(
    h(
      "div",
      { class: "rpt-info" },
      h("label", { class: "field" }, h("span", null, "이름"), name),
      h("label", { class: "field" }, h("span", null, "폴더"), folder, h("datalist", { id: "rpt-folders" }, folders.map((f) => h("option", { value: f })))),
      h(
        "label",
        { class: "field" },
        h("span", null, "기본 연결 (데이터셋이 따로 정하지 않으면 이 연결)"),
        connSelect(r.connId, false, (id) => {
          r.connId = id;
          markDirty();
          void loadOptions();
        }),
      ),
      h("label", { class: "field" }, h("span", null, "설명"), desc),
      h("p", { class: "muted" }, `id ${r.id || "(저장 전)"} · 마지막 수정 ${r.updatedAt ? fmtTime(r.updatedAt) : "-"}${r.updatedBy ? ` (${r.updatedBy.startsWith("mcp") ? `AI: ${r.updatedBy.slice(4)}` : "앱"})` : ""}`),
    ),
  );
}

function helpDialog() {
  const pre = h(
    "div",
    { class: "rpt-help-body" },
    h("h3", null, "템플릿 (Jinja2)"),
    h("pre", null, `{{ report.name }}  {{ params.시작일 }}  {{ now() }}
{% for r in 월별.rows %}{{ r.월 }} {{ r.매출 | number }}{% endfor %}
{{ 월별.rows | sum(attribute='매출') | number }}   {{ 요약.first.주문수 | number }}
{{ 값 | pct }}  {{ 일자 | date('YYYY.MM.DD') }}  {{ 값 | default('-') }}
{% if 상세.count == 0 %}<p class="empty">자료 없음</p>{% endif %}`),
    h("h3", null, "차트·표"),
    h("pre", null, `<div data-chart="bar" data-ds="월별" data-x="월" data-y="매출,비용" data-title="월별 매출"></div>
  종류: bar, hbar, stacked, line, area, pie, donut (pie: data-label, data-value)
<div data-table data-ds="상세" data-cols="고객:고객명,금액" data-total="금액" data-group="지역" data-sort data-page="50"></div>`),
    h("h3", null, "상호작용 (화면 안에서 필터·집계)"),
    h("pre", null, `<div data-chips="분류" data-ds="상세"></div>   <select data-filter="월" data-ds="상세"></select>
<input data-search data-ds="상세">   <div data-active-filters></div>
<b data-value="sum" data-ds="상세" data-col="금액"></b>  (count, avg, min, max, distinct · data-nofilter = 전체)
<div data-chart="bar" data-ds="상세" data-agg="sum" data-x="월" data-y="금액" data-drill></div>   ← 막대 클릭 = 필터
<div data-table data-ds="상세" data-agg="sum" data-by="분류" data-cols="분류,금액" data-order="금액 desc" data-drill></div>
<div data-tabs><section data-tab="추이">…</section><section data-tab="상세">…</section></div>`),
    h("h3", null, "레이아웃 클래스"),
    h("pre", null, `.kpis > .kpi (span 이름, b 값)   .grid-2  .grid-3  .card   table.rp   .num   .muted
.page-break (인쇄 시 다음 쪽)   .no-print   색: --rp-accent, --rp-fg, --rp-border …`),
    h("p", { class: "muted" }, "보안상 템플릿 안의 <script>·onclick·외부 이미지/폰트는 실행·로드되지 않습니다. 전체 가이드는 MCP 도구 report_guide와 같습니다."),
  );
  const m = modal("리포트 작성법", pre, [btn("닫기", "btn-ghost", () => m.close())], { width: 720 });
}

// ---- mode / init ----

export function reportsVisible() {
  return currentMode() === "report";
}

/** Shows the reports screen (`on` false: back to SQL; no argument: toggle). */
export function showReports(on?: boolean) {
  if (on === undefined) setScreen("report", true);
  else setScreen(on ? "report" : "sql");
}

export function initReports(container: HTMLElement) {
  side = h("aside", { class: "rpt-side" });
  main = h("section", { class: "rpt-main" });
  const grip = h("div", { class: "split-x" });
  const sw = Number(localStorage.getItem("sqltree.rpt.side")) || 240;
  side.style.width = `${sw}px`;
  dragSplit(
    grip,
    "x",
    (d) => (side.style.width = `${Math.max(160, Math.min(480, side.offsetWidth + d))}px`),
    () => localStorage.setItem("sqltree.rpt.side", String(side.offsetWidth)),
  );
  root = h("div", { class: "rpt body" }, side, grip, main);
  container.append(root);
  registerMode("report", root, () => {
    void reloadList();
    if (!cur) paintMain();
  });
  paintMain();
  document.addEventListener("keydown", (e) => {
    if (!reportsVisible() || !cur) return;
    const mod = e.metaKey || e.ctrlKey;
    if (mod && e.key.toLowerCase() === "s") {
      e.preventDefault();
      void save();
    } else if (mod && e.key === "Enter" && !(e.target as HTMLElement).closest?.(".cm-editor")) {
      e.preventDefault();
      void runReport();
    }
  });
  on("conns", () => reportsVisible() && cur && paintSide());
  listen<{ id: string; by: string; name?: string; deleted?: boolean }>("report-changed", async (e) => {
    await reloadList();
    const p = e.payload;
    if (!cur || p.id !== cur.id || p.by === "ui") return;
    const who = p.by.startsWith("mcp:") ? `AI(${p.by.slice(4)})` : p.by;
    if (dirty()) {
      external = `${who}가 이 리포트를 바꿨습니다.`;
      paintHeadState();
      toast(`${who}가 편집 중인 리포트를 바꿨습니다. 저장하면 AI의 변경을 덮어씁니다.`, "warn", 6000);
      return;
    }
    toast(`${who}가 '${cur.name}' 리포트를 수정했습니다.`, "info", 4000);
    const keep = { ...values };
    await openReport(cur.id, { mode, force: true, run: false });
    values = { ...values, ...keep };
    paintParams();
    await runReport();
  });
}
