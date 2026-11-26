// Virtualized result grid: only visible rows are in the DOM, so 100k rows scroll smoothly.
// Click selects a cell, shift+click a rectangle, row numbers select rows; Ctrl/Cmd+C copies
// TSV. Header click sorts (client side), header edge drag resizes.
import type { Column } from "./ipc";
import { copyText, h, showMenu } from "./util";

const RH = 24;
/** Browsers cap element height (~33.5M px in WebKit), so past this the scrollbar is scaled. */
const MAX_H = 15_000_000;
const NUM_W = 52;

type Row = (string | null)[];

function esc(s: string) {
  return s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
}

export interface GridOptions {
  onFetchMore?: () => void;
  onExport?: () => void;
  onView?: (col: Column, value: string | null) => void;
  kind?: string;
  tableName?: string;
}

export class Grid {
  el: HTMLElement;
  private scroller: HTMLElement;
  private header: HTMLElement;
  private body: HTMLElement;
  private spacer: HTMLElement;
  private widths: number[];
  private view: number[] = []; // row indexes in display order
  private sortCol = -1;
  private sortDir = 0;
  private filter = "";
  private anchor: [number, number] | null = null;
  private focus: [number, number] | null = null;
  private raf = 0;
  hasMore = false;

  constructor(
    public columns: Column[],
    public rows: Row[],
    private opts: GridOptions = {},
  ) {
    this.widths = columns.map((c, i) => this.measure(c, i));
    this.header = h("div", { class: "grid-head" });
    this.spacer = h("div", { class: "grid-spacer" });
    this.body = h("div", { class: "grid-body" });
    this.scroller = h("div", { class: "grid-scroll", tabindex: "0" }, this.header, this.spacer);
    this.spacer.append(this.body);
    this.el = h("div", { class: "grid" }, this.scroller);
    this.scroller.addEventListener("scroll", () => this.schedule());
    this.scroller.addEventListener("keydown", (e) => this.onKey(e));
    this.body.addEventListener("mousedown", (e) => this.onDown(e));
    this.body.addEventListener("dblclick", (e) => this.onDbl(e));
    this.body.addEventListener("contextmenu", (e) => this.onMenu(e));
    new ResizeObserver(() => this.schedule()).observe(this.scroller);
    this.recompute();
    this.renderHeader();
  }

  private measure(c: Column, i: number) {
    let max = c.name.length + 2;
    const n = Math.min(this.rows.length, 200);
    for (let r = 0; r < n; r++) {
      const v = this.rows[r][i];
      const l = v === null ? 4 : Math.min(v.length, 80);
      if (l > max) max = l;
    }
    return Math.max(64, Math.min(420, Math.round(max * 7.6 + 20)));
  }

  private totalWidth() {
    return NUM_W + this.widths.reduce((a, b) => a + b, 0);
  }

  setFilter(f: string) {
    this.filter = f.toLowerCase();
    this.recompute();
  }

  append(rows: Row[], hasMore: boolean) {
    // No push(...rows): spreading tens of thousands of arguments overflows the stack in WebKit.
    for (const r of rows) this.rows.push(r);
    this.hasMore = hasMore;
    this.recompute();
  }

  visibleCount() {
    return this.view.length;
  }

  private recompute() {
    let idx = this.rows.map((_, i) => i);
    if (this.filter) {
      const f = this.filter;
      idx = idx.filter((i) => this.rows[i].some((v) => v !== null && v.toLowerCase().includes(f)));
    }
    if (this.sortCol >= 0 && this.sortDir !== 0) {
      const c = this.sortCol;
      const num = this.columns[c]?.numeric;
      const d = this.sortDir;
      idx.sort((a, b) => {
        const x = this.rows[a][c];
        const y = this.rows[b][c];
        if (x === y) return 0;
        if (x === null) return 1;
        if (y === null) return -1;
        if (num) return (Number(x) - Number(y)) * d;
        return x.localeCompare(y, undefined, { numeric: true }) * d;
      });
    }
    this.view = idx;
    this.spacer.style.height = `${Math.min(this.view.length * RH, MAX_H)}px`;
    this.spacer.style.width = `${this.totalWidth()}px`;
    this.render();
  }

  private renderHeader() {
    this.header.innerHTML = "";
    this.header.style.width = `${this.totalWidth()}px`;
    this.header.append(h("div", { class: "gh gh-num", style: `width:${NUM_W}px` }, "#"));
    this.columns.forEach((c, i) => {
      const arrow = this.sortCol === i ? (this.sortDir > 0 ? " ▲" : this.sortDir < 0 ? " ▼" : "") : "";
      const cell = h(
        "div",
        {
          class: `gh${c.numeric ? " num" : ""}`,
          style: `width:${this.widths[i]}px`,
          title: `${c.name} : ${c.typeName}${c.table ? ` (${c.table})` : ""}`,
          onclick: (e: MouseEvent) => {
            if ((e.target as HTMLElement).classList.contains("gh-resize")) return;
            if (this.sortCol !== i) {
              this.sortCol = i;
              this.sortDir = 1;
            } else this.sortDir = this.sortDir === 1 ? -1 : this.sortDir === -1 ? 0 : 1;
            this.recompute();
            this.renderHeader();
          },
        },
        h("span", { class: "gh-name" }, c.name + arrow),
        h("span", { class: "gh-type" }, c.typeName?.toLowerCase() ?? ""),
      );
      const grip = h("div", { class: "gh-resize" });
      grip.addEventListener("mousedown", (e) => {
        e.preventDefault();
        e.stopPropagation();
        const startX = e.clientX;
        const start = this.widths[i];
        const move = (ev: MouseEvent) => {
          this.widths[i] = Math.max(40, start + ev.clientX - startX);
          cell.style.width = `${this.widths[i]}px`;
          this.header.style.width = `${this.totalWidth()}px`;
          this.spacer.style.width = `${this.totalWidth()}px`;
          this.render();
        };
        const up = () => {
          document.removeEventListener("mousemove", move);
          document.removeEventListener("mouseup", up);
        };
        document.addEventListener("mousemove", move);
        document.addEventListener("mouseup", up);
      });
      grip.addEventListener("dblclick", (e) => {
        e.stopPropagation();
        this.widths[i] = Math.max(64, Math.min(900, this.measure(this.columns[i], i) * 1.6));
        this.renderHeader();
        this.recompute();
      });
      cell.append(grip);
      this.header.append(cell);
    });
  }

  private schedule() {
    if (this.raf) return;
    this.raf = requestAnimationFrame(() => {
      this.raf = 0;
      this.render();
    });
  }

  private inSel(r: number, c: number) {
    if (!this.anchor || !this.focus) return false;
    const [r1, r2] = [Math.min(this.anchor[0], this.focus[0]), Math.max(this.anchor[0], this.focus[0])];
    const [c1, c2] = [Math.min(this.anchor[1], this.focus[1]), Math.max(this.anchor[1], this.focus[1])];
    return r >= r1 && r <= r2 && c >= c1 && c <= c2;
  }

  /** Virtual px per scrolled px (1 unless the row count exceeds MAX_H). */
  private ratio() {
    const full = this.view.length * RH;
    if (full <= MAX_H) return 1;
    const vh = this.scroller.clientHeight || 400;
    return (full - vh) / Math.max(1, MAX_H - vh);
  }

  /** Scroll position in virtual (unscaled) px. */
  private vTop() {
    return this.scroller.scrollTop * this.ratio();
  }

  private setVTop(v: number) {
    this.scroller.scrollTop = v / this.ratio();
  }

  private render() {
    const top = this.vTop();
    // Rows are placed relative to the real scroll position so a scaled scrollbar still lines up.
    const shift = this.scroller.scrollTop - top;
    const hgt = this.scroller.clientHeight || 400;
    const start = Math.max(0, Math.floor(top / RH) - 8);
    const end = Math.min(this.view.length, Math.ceil((top + hgt) / RH) + 8);
    const parts: string[] = [];
    for (let vi = start; vi < end; vi++) {
      const ri = this.view[vi];
      const row = this.rows[ri];
      parts.push(`<div class="gr${vi % 2 ? " alt" : ""}" style="top:${vi * RH + shift}px" data-v="${vi}"><div class="gc gc-num" style="width:${NUM_W}px" data-c="-1">${ri + 1}</div>`);
      for (let c = 0; c < this.columns.length; c++) {
        const v = row[c];
        const cls = `gc${v === null ? " null" : ""}${this.columns[c].numeric ? " num" : ""}${this.inSel(vi, c) ? " sel" : ""}`;
        const text = v === null ? "NULL" : esc(v.length > 300 ? v.slice(0, 300) + "…" : v).replace(/\n/g, "↵");
        parts.push(`<div class="${cls}" style="width:${this.widths[c]}px" data-c="${c}">${text}</div>`);
      }
      parts.push("</div>");
    }
    this.body.innerHTML = parts.join("");
    if (this.hasMore && end >= this.view.length - 2 && this.opts.onFetchMore && !this.filter) {
      this.opts.onFetchMore();
    }
  }

  private hit(e: MouseEvent): [number, number] | null {
    const cell = (e.target as HTMLElement).closest(".gc") as HTMLElement | null;
    const row = cell?.parentElement as HTMLElement | null;
    if (!cell || !row) return null;
    return [Number(row.dataset.v), Number(cell.dataset.c)];
  }

  private onDown(e: MouseEvent) {
    const p = this.hit(e);
    if (!p) return;
    this.scroller.focus({ preventScroll: true });
    if (p[1] === -1) {
      // Row number: whole row(s).
      if (e.shiftKey && this.anchor) this.focus = [p[0], this.columns.length - 1];
      else {
        this.anchor = [p[0], 0];
        this.focus = [p[0], this.columns.length - 1];
      }
    } else if (e.shiftKey && this.anchor) {
      this.focus = p;
    } else if (e.button === 2 && this.inSel(p[0], p[1])) {
      // Right click inside the selection keeps it.
    } else {
      this.anchor = p;
      this.focus = p;
    }
    this.render();
  }

  private onDbl(e: MouseEvent) {
    const p = this.hit(e);
    if (!p || p[1] < 0) return;
    const v = this.rows[this.view[p[0]]][p[1]];
    this.opts.onView?.(this.columns[p[1]], v);
  }

  private selRange() {
    if (!this.anchor || !this.focus) return null;
    return {
      r1: Math.min(this.anchor[0], this.focus[0]),
      r2: Math.max(this.anchor[0], this.focus[0]),
      c1: Math.min(this.anchor[1], this.focus[1]),
      c2: Math.max(this.anchor[1], this.focus[1]),
    };
  }

  private selectedRows(): Row[] {
    const s = this.selRange();
    if (!s) return [];
    const out: Row[] = [];
    for (let r = s.r1; r <= s.r2; r++) out.push(this.rows[this.view[r]]);
    return out;
  }

  private tsv(withHeader: boolean) {
    const s = this.selRange();
    if (!s) return "";
    const lines: string[] = [];
    if (withHeader) lines.push(this.columns.slice(s.c1, s.c2 + 1).map((c) => c.name).join("\t"));
    for (let r = s.r1; r <= s.r2; r++) {
      const row = this.rows[this.view[r]];
      lines.push(row.slice(s.c1, s.c2 + 1).map((v) => (v === null ? "" : v)).join("\t"));
    }
    return lines.join("\n");
  }

  private sqlLit(v: string | null, num: boolean) {
    if (v === null) return "NULL";
    if (num && /^-?\d+(\.\d+)?([eE][-+]?\d+)?$/.test(v)) return v;
    return `'${v.replace(/'/g, "''")}'`;
  }

  private inserts() {
    const rows = this.selectedRows();
    const t = this.opts.tableName || this.columns[0]?.table || "table_name";
    const cols = this.columns.map((c) => c.name).join(", ");
    return rows.map((r) => `INSERT INTO ${t} (${cols}) VALUES (${r.map((v, i) => this.sqlLit(v, this.columns[i].numeric)).join(", ")});`).join("\n");
  }

  private inList() {
    const s = this.selRange();
    if (!s) return "";
    const vals = new Set<string>();
    for (let r = s.r1; r <= s.r2; r++) vals.add(this.sqlLit(this.rows[this.view[r]][s.c1], this.columns[s.c1].numeric));
    return `(${[...vals].join(", ")})`;
  }

  private onMenu(e: MouseEvent) {
    e.preventDefault();
    if (!this.selRange()) this.onDown(e);
    showMenu(e.clientX, e.clientY, [
      { label: "복사", hint: "Ctrl+C", action: () => copyText(this.tsv(false)) },
      { label: "컬럼명 포함 복사", action: () => copyText(this.tsv(true)) },
      { label: "INSERT 문으로 복사", action: () => copyText(this.inserts()) },
      { label: "IN (…) 목록으로 복사", action: () => copyText(this.inList()) },
      { sep: true, label: "" },
      { label: "값 보기", action: () => this.focus && this.opts.onView?.(this.columns[this.focus[1]], this.rows[this.view[this.focus[0]]][this.focus[1]]) },
      { label: "CSV로 내보내기…", action: () => this.opts.onExport?.() },
    ]);
  }

  private onKey(e: KeyboardEvent) {
    const mod = e.metaKey || e.ctrlKey;
    if (mod && e.key.toLowerCase() === "c") {
      e.preventDefault();
      copyText(this.tsv(e.shiftKey));
      return;
    }
    if (mod && e.key.toLowerCase() === "a") {
      e.preventDefault();
      this.anchor = [0, 0];
      this.focus = [this.view.length - 1, this.columns.length - 1];
      this.render();
      return;
    }
    if (!this.focus) return;
    const moves: Record<string, [number, number]> = { ArrowUp: [-1, 0], ArrowDown: [1, 0], ArrowLeft: [0, -1], ArrowRight: [0, 1], PageDown: [20, 0], PageUp: [-20, 0] };
    const m = moves[e.key];
    if (!m) {
      if (e.key === "Enter" && this.focus) this.opts.onView?.(this.columns[this.focus[1]], this.rows[this.view[this.focus[0]]][this.focus[1]]);
      return;
    }
    e.preventDefault();
    const r = Math.max(0, Math.min(this.view.length - 1, this.focus[0] + m[0]));
    const c = Math.max(0, Math.min(this.columns.length - 1, this.focus[1] + m[1]));
    this.focus = [r, c];
    if (!e.shiftKey) this.anchor = [r, c];
    // Keep the focused cell in view.
    const y = r * RH;
    const top = this.vTop();
    if (y < top + RH) this.setVTop(Math.max(0, y - RH));
    else if (y + RH > top + this.scroller.clientHeight) this.setVTop(y + 2 * RH - this.scroller.clientHeight);
    let x = NUM_W;
    for (let k = 0; k < c; k++) x += this.widths[k];
    if (x < this.scroller.scrollLeft + NUM_W) this.scroller.scrollLeft = x - NUM_W;
    else if (x + this.widths[c] > this.scroller.scrollLeft + this.scroller.clientWidth) this.scroller.scrollLeft = x + this.widths[c] - this.scroller.clientWidth;
    this.render();
  }

  /** All rows (display order) as CSV. */
  csv(): string {
    const q = (v: string | null) => (v === null ? "" : /[",\n\r]/.test(v) ? `"${v.replace(/"/g, '""')}"` : v);
    const lines = [this.columns.map((c) => q(c.name)).join(",")];
    for (const i of this.view) lines.push(this.rows[i].map(q).join(","));
    return lines.join("\r\n");
  }

  /** Rows as JSON-able objects for AI agents. */
  snapshot(max: number) {
    return {
      columns: this.columns.map((c) => c.name),
      rows: this.view.slice(0, max).map((i) => this.rows[i]),
      totalLoaded: this.rows.length,
      hasMore: this.hasMore,
    };
  }
}
