// The report page as one HTML document (no imports: also used by the page test in Node).
import type { Report, ReportRun } from "../ipc";

export function esc(s: string) {
  return s.replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]!);
}

function nonce() {
  const b = new Uint8Array(16);
  crypto.getRandomValues(b);
  return Array.from(b, (x) => x.toString(16).padStart(2, "0")).join("");
}

/** CSP (only the runtime may run, nothing loads from outside), styles, the rendered HTML, the
 *  data the charts / tables use, the runtime. */
export function reportPage(r: Pick<Report, "name" | "css">, run: Pick<ReportRun, "datasets" | "used" | "html" | "error">, runtime: string, baseCss: string): string {
  const n = nonce();
  const data: Record<string, unknown> = {};
  for (const d of run.datasets) {
    if (run.used.includes(d.name)) data[d.name] = { columns: d.columns, numeric: d.numeric, rows: d.rows, truncated: d.truncated, error: d.error };
  }
  const json = JSON.stringify({ datasets: data }).replace(/</g, "\\u003c");
  const userCss = (r.css || "").replace(/<\/style/gi, "<\\/style");
  const body = run.error
    ? `<div class="rp-problem"><b>템플릿 오류${run.error.line ? ` (${run.error.line}행)` : ""}</b><br>${esc(run.error.message)}</div>`
    : run.html;
  return `<!doctype html>
<html lang="ko"><head><meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'nonce-${n}'; style-src 'unsafe-inline'; img-src data:; font-src data:; base-uri 'none'; form-action 'none'">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>${esc(r.name)}</title>
<style>${baseCss}</style>
<style>${userCss}</style>
</head><body><main class="report">
${body}
</main>
<script type="application/json" id="sqltree-data">${json}</script>
<script nonce="${n}">${runtime}</script>
</body></html>`;
}
