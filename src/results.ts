// Result panel of an editor tab: one sub-tab per result set plus the message log.
import { save as saveDialog } from "@tauri-apps/plugin-dialog";
import { api, type ExecItem, type Plan, type RowsResult } from "./ipc";
import { planView, type PlanCtx } from "./plan";
import { Grid } from "./grid";
import { valueViewer } from "./dialogs";
import { state } from "./state";
import { clear, errText, fmtMs, fmtPhases, h, icon, put, toast } from "./util";

interface Pane {
  label: string;
  grid?: Grid;
  sql?: string;
  elapsed?: number;
  fetchable?: boolean;
  /** An execution plan instead of rows. */
  plan?: Plan;
  view?: HTMLElement;
}

export class ResultPanel {
  el: HTMLElement;
  private tabsEl: HTMLElement;
  private bodyEl: HTMLElement;
  private toolEl: HTMLElement;
  private msgEl: HTMLElement;
  private panes: Pane[] = [];
  private active = -1; // -1 = messages
  private fetching = false;
  /** Set by the 중지 button to end a fetch-all after the current chunk. */
  private stopAll = false;
  private busyEl: HTMLElement;
  private timer: number | undefined;

  constructor(private connId: () => string | null) {
    this.tabsEl = h("div", { class: "res-tabs" });
    this.toolEl = h("div", { class: "res-tools" });
    this.msgEl = h("div", { class: "res-msgs" });
    this.bodyEl = h("div", { class: "res-body" });
    this.busyEl = h("div", { class: "res-busy" });
    this.el = h("div", { class: "results" }, h("div", { class: "res-head" }, this.tabsEl, this.busyEl, this.toolEl), this.bodyEl);
    this.paint();
  }

  busy(on: boolean, label: string | (() => string) = "실행 중") {
    clearInterval(this.timer);
    if (!on) {
      this.busyEl.textContent = "";
      this.busyEl.classList.remove("on");
      return;
    }
    const t0 = Date.now();
    this.busyEl.classList.add("on");
    const tick = () => (this.busyEl.textContent = `${typeof label === "function" ? label() : label}… ${fmtMs(Date.now() - t0)}`);
    tick();
    this.timer = window.setInterval(tick, 100);
  }

  progress(index: number, total: number) {
    this.busyEl.textContent = `실행 중… ${index + 1}/${total}`;
  }

  log(kind: "ok" | "err" | "info" | "warn", text: string, sql?: string) {
    this.msgEl.querySelector(".empty")?.remove();
    const d = new Date();
    const p = (n: number) => String(n).padStart(2, "0");
    this.msgEl.append(
      h(
        "div",
        { class: `msg msg-${kind}` },
        h("span", { class: "msg-time" }, `${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}`),
        h("div", { class: "msg-main" }, h("div", { class: "msg-text" }, text), sql ? h("pre", { class: "msg-sql" }, sql.length > 400 ? sql.slice(0, 400) + "…" : sql) : null),
      ),
    );
    this.msgEl.scrollTop = this.msgEl.scrollHeight;
  }

  /** Shows the results of a run (replacing the previous result sets). `fetchable: false` for rows
   *  that came from another connection (the AI agent's): no open cursor to page from here. */
  show(items: ExecItem[], opts: { fetchable?: boolean; wallMs?: number } = {}) {
    const t0 = performance.now();
    this.panes = [];
    // Logged after painting, so the time to show the results is known.
    const logs: { kind: "ok" | "err" | "warn"; text: (dispMs: number) => string; sql?: string }[] = [];
    const single = items.length === 1;
    // Passing the response from the Rust side to this page (whole run).
    const ipc = opts.wallMs != null ? Math.max(0, opts.wallMs - items.reduce((a, it) => a + (it.bridgeMs ?? it.elapsedMs), 0)) : null;
    const timed = (it: ExecItem, rows: boolean) => (disp: number) => {
      if (it.readMs == null || it.bridgeMs == null) return fmtMs(it.elapsedMs);
      const pass = Math.max(0, it.bridgeMs - it.elapsedMs) + (single && ipc != null ? ipc : 0);
      const parts: [string, number][] = [["DB 실행", it.elapsedMs - it.readMs]];
      if (rows) parts.push(["행 읽기", it.readMs]);
      parts.push(["앱 전달", pass]);
      if (single) parts.push(["표시", disp]);
      const total = it.elapsedMs + pass + (single ? disp : 0);
      return fmtMs(Math.round(total)) + fmtPhases(parts);
    };
    let lastRows: Pane | null = null;
    let anyError = false;
    items.forEach((it, idx) => {
      if (!it.ok) {
        anyError = true;
        logs.push({ kind: "err", text: () => it.error ?? "오류", sql: it.sql });
        return;
      }
      for (const w of it.warnings ?? []) logs.push({ kind: "warn", text: () => w });
      for (const r of it.results) {
        if (r.type === "rows") {
          const pane: Pane = { label: "", sql: it.sql, elapsed: it.elapsedMs };
          pane.grid = this.makeGrid(r, pane, it.sql);
          this.panes.push(pane);
          pane.label = `결과 ${this.panes.length}`;
          lastRows = pane;
          const t = timed(it, true);
          logs.push({ kind: "ok", text: (d) => `${r.rows.length.toLocaleString()}행${r.hasMore ? "+" : ""} 조회 · ${t(d)}`, sql: it.sql });
        } else {
          const t = timed(it, false);
          logs.push({ kind: "ok", text: (d) => `${it.verb || "문장"} 완료 · ${r.count.toLocaleString()}행 영향 · ${t(d)}`, sql: it.sql });
        }
      }
      if (!it.results.length) {
        const t = timed(it, false);
        logs.push({ kind: "ok", text: (d) => `${it.verb || "문장"} 완료 · ${t(d)}`, sql: it.sql });
      }
      void idx;
    });
    // Only the very last result set keeps an open cursor in the bridge.
    const lastItem = items[items.length - 1];
    if (lastRows && lastItem?.ok && opts.fetchable !== false) {
      const lr = lastItem.results[lastItem.results.length - 1];
      if (lr?.type === "rows" && lr.hasMore && (lastRows as Pane).grid) (lastRows as Pane).fetchable = true;
    }
    // First result set; the messages when nothing returned rows or the run failed.
    this.active = this.panes.length && !anyError ? 0 : -1;
    this.paint();
    const disp = performance.now() - t0;
    for (const l of logs) this.log(l.kind, l.text(disp), l.sql);
    if (!single && items.length && ipc != null) this.log("info", `${items.length}문장 · 앱 전달 ${fmtMs(Math.round(ipc))} · 표시 ${fmtMs(Math.round(disp))}`);
  }

  /** Shows an execution plan (replacing the previous result sets). */
  showPlan(plan: Plan, ctx: PlanCtx) {
    const issues = plan.advice.filter((a) => a.level === "high" || a.level === "mid").length;
    this.panes = [{ label: plan.actual ? "실행 계획 (실제)" : "실행 계획", plan, view: planView(plan, ctx), sql: plan.sql, elapsed: plan.elapsedMs }];
    this.log(issues ? "warn" : "ok", `실행 계획${plan.actual ? "(실제 실행)" : ""} · ${plan.nodes.length}단계 · 진단 ${issues ? `${issues}건` : "문제 없음"} · ${fmtMs(plan.elapsedMs)}`, plan.sql);
    this.active = 0;
    this.paint();
  }

  private makeGrid(r: RowsResult, pane: Pane, sql: string) {
    const table = /\bfrom\s+([A-Za-z0-9_."`$#\[\]]+)/i.exec(sql)?.[1];
    const g = new Grid(r.columns, r.rows, {
      onFetchMore: () => this.fetchMore(pane),
      onExport: () => this.exportCsv(pane),
      onView: (c, v) => valueViewer(c.name, c.typeName, v),
      tableName: table,
    });
    g.hasMore = r.hasMore;
    return g;
  }

  /** Next page (maxRows), or with `all` every remaining row in large chunks until done or stopped. */
  async fetchMore(pane: Pane, all = false) {
    const id = this.connId();
    if (!pane.fetchable || this.fetching || !id || !pane.grid) return;
    this.fetching = true;
    this.stopAll = false;
    const chunk = all ? Math.max(state.settings.maxRows, 50_000) : state.settings.maxRows;
    const t0 = Date.now();
    const before = pane.grid.rows.length;
    let read = 0, pass = 0, disp = 0;
    const grid = pane.grid;
    this.busy(true, all ? () => `전체 조회 중 ${grid.rows.length.toLocaleString()}행` : "가져오는 중");
    if (all) this.paintTools();
    try {
      do {
        const c0 = performance.now();
        const r = await api.sqlFetch(id, chunk);
        const c1 = performance.now();
        pane.grid.append(r.rows, r.hasMore);
        read += r.elapsedMs;
        pass += Math.max(0, c1 - c0 - r.elapsedMs);
        disp += performance.now() - c1;
        if (!r.hasMore) pane.fetchable = false;
      } while (all && pane.fetchable && !this.stopAll);
      const n = pane.grid.rows.length;
      const phases = fmtPhases([["행 읽기", read], ["앱 전달", pass], ["표시", disp]]);
      if (all) this.log("ok", `${n.toLocaleString()}행${pane.fetchable ? "+ (중지됨)" : " 전체"} 조회 · ${fmtMs(Date.now() - t0)}${phases}`, pane.sql);
      else this.log("ok", `${(n - before).toLocaleString()}행 더 가져옴 (총 ${n.toLocaleString()}행${pane.fetchable ? "+" : ""}) · ${fmtMs(Date.now() - t0)}${phases}`, pane.sql);
    } catch (e) {
      pane.fetchable = false;
      pane.grid.hasMore = false;
      toast(errText(e), "error");
    } finally {
      this.fetching = false;
      this.busy(false);
      this.paintTools();
    }
  }

  async exportCsv(pane: Pane) {
    if (!pane.grid) return;
    if (pane.fetchable && !(await this.confirmAll(pane))) return;
    const path = await saveDialog({ defaultPath: "result.csv", filters: [{ name: "CSV", extensions: ["csv"] }] });
    if (!path) return;
    try {
      await api.fileWrite(path, pane.grid.csv(), true);
      toast(`${pane.grid.visibleCount().toLocaleString()}행을 저장했습니다.`, "ok");
    } catch (e) {
      toast(errText(e), "error");
    }
  }

  private async confirmAll(pane: Pane) {
    // Export everything: fetch the rest first.
    await this.fetchMore(pane, true);
    return true;
  }

  private paint() {
    clear(this.tabsEl);
    this.panes.forEach((p, i) => {
      this.tabsEl.append(
        h(
          "button",
          { class: `res-tab${i === this.active ? " on" : ""}`, onclick: () => ((this.active = i), this.paint()) },
          p.label,
          p.plan
            ? h("small", null, `${p.plan.advice.filter((a) => a.level === "high" || a.level === "mid").length || "✓"}`)
            : h("small", null, `${p.grid?.rows.length.toLocaleString()}${p.grid?.hasMore ? "+" : ""}`),
        ),
      );
    });
    this.tabsEl.append(h("button", { class: `res-tab${this.active === -1 ? " on" : ""}`, onclick: () => ((this.active = -1), this.paint()) }, "메시지"));
    clear(this.bodyEl);
    if (this.active === -1) {
      if (!this.msgEl.childElementCount)
        this.msgEl.append(
          h("div", { class: "empty" }, "실행: ", h("kbd", null, "Ctrl/⌘+Enter"), " 현재 문장 · ", h("kbd", null, "Ctrl/⌘+Shift+Enter"), " 스크립트 전체 · ", h("kbd", null, "Ctrl/⌘+E"), " 실행 계획"),
        );
      this.bodyEl.append(this.msgEl);
    } else {
      this.msgEl.querySelector(".empty")?.remove();
      const p = this.panes[this.active];
      if (p.view) this.bodyEl.append(p.view);
      else if (p.grid) this.bodyEl.append(p.grid.el);
    }
    this.paintTools();
  }

  private paintTools() {
    clear(this.toolEl);
    const p = this.panes[this.active];
    if (!p?.grid) {
      if (this.active === -1 && this.msgEl.childElementCount)
        this.toolEl.append(h("button", { class: "tb-btn sm", onclick: () => (clear(this.msgEl), this.paint()) }, "지우기"));
      return;
    }
    const g = p.grid;
    const filter = h("input", { class: "input input-sm res-filter", placeholder: "결과 내 검색", oninput: (e: Event) => g.setFilter((e.target as HTMLInputElement).value) });
    put(
      this.toolEl,
      filter,
      h("span", { class: "res-info" }, `${g.rows.length.toLocaleString()}행${g.hasMore ? " (더 있음)" : ""} · ${fmtMs(p.elapsed ?? 0)}`),
      p.fetchable && !this.fetching ? h("button", { class: "tb-btn sm", onclick: () => this.fetchMore(p) }, "더 가져오기") : null,
      p.fetchable && !this.fetching ? h("button", { class: "tb-btn sm", title: "남은 행을 끝까지 가져옵니다 (중지 가능)", onclick: () => this.fetchMore(p, true) }, "전체 조회") : null,
      p.fetchable && this.fetching ? h("button", { class: "tb-btn sm", onclick: () => (this.stopAll = true) }, "중지") : null,
      h("button", { class: "tb-btn sm", title: "CSV로 내보내기", onclick: () => this.exportCsv(p) }, icon("download"), "CSV"),
    );
  }

  /** Current grid for AI agents (get_result). */
  snapshot(max: number) {
    const p = this.panes[this.active] ?? this.panes[this.panes.length - 1];
    if (!p?.grid) return null;
    return { sql: p.sql, ...p.grid.snapshot(max) };
  }
}
