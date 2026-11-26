// Modal dialogs: the danger confirmation, AI approval, connection editor, password prompt,
// value / text viewers.
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { api, ENV_LABEL, KIND_LABEL, KIND_PORT, RISK_LABEL, type ConnConfig, type Env, type Kind, type Risk, type Statement } from "./ipc";
import { newConn, reloadConns, state } from "./state";
import { copyText, errText, h, toast } from "./util";
import { ensureVault } from "./vault";

export interface Modal {
  el: HTMLElement;
  close: () => void;
}

let stack: Modal[] = [];

/** Opens a modal. Escape / backdrop click call `onCancel` (default: close). */
export function modal(title: string | Node, body: Node, footer: Node[] = [], opts: { width?: number; onCancel?: () => void; cls?: string } = {}): Modal {
  const back = h("div", { class: "modal-back" });
  const box = h(
    "div",
    { class: `modal ${opts.cls ?? ""}`, style: `width:${opts.width ?? 520}px`, role: "dialog" },
    h("div", { class: "modal-title" }, title, h("button", { class: "modal-x", title: "닫기", onclick: () => cancel() }, "✕")),
    h("div", { class: "modal-body" }, body),
    footer.length ? h("div", { class: "modal-foot" }, footer) : null,
  );
  back.append(box);
  document.body.append(back);
  const m: Modal = {
    el: box,
    close: () => {
      back.remove();
      stack = stack.filter((x) => x !== m);
      document.removeEventListener("keydown", onKey, true);
    },
  };
  const cancel = () => (opts.onCancel ? opts.onCancel() : m.close());
  const onKey = (e: KeyboardEvent) => {
    if (stack[stack.length - 1] !== m) return;
    if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      cancel();
    }
  };
  document.addEventListener("keydown", onKey, true);
  back.addEventListener("mousedown", (e) => {
    if (e.target === back) cancel();
  });
  stack.push(m);
  return m;
}

export function btn(label: string, cls: string, onclick: () => void, attrs: Record<string, unknown> = {}) {
  return h("button", { class: `btn ${cls}`, onclick, ...attrs }, label);
}

export function riskBadge(r: Risk) {
  return h("span", { class: `risk risk-${r}` }, RISK_LABEL[r]);
}

export function envBadge(env: Env | string) {
  return h("span", { class: `env env-${env}` }, ENV_LABEL[env as Env] ?? env);
}

function stmtList(statements: Statement[], only?: (s: Statement) => boolean) {
  return h(
    "div",
    { class: "stmt-list" },
    statements.filter(only ?? (() => true)).map((s) =>
      h(
        "div",
        { class: `stmt stmt-${s.risk}` },
        h("div", { class: "stmt-head" }, riskBadge(s.risk), h("b", null, s.verb || "SQL")),
        s.reasons.length ? h("ul", { class: "stmt-reasons" }, s.reasons.map((r) => h("li", null, r))) : null,
        h("pre", { class: "stmt-sql" }, s.sql.length > 1200 ? s.sql.slice(0, 1200) + "\n…" : s.sql),
      ),
    ),
  );
}

/**
 * The pre-run confirmation for risky statements. `strong`: the user types the connection
 * name (production + DDL/DANGER). Resolves true to run.
 */
export function confirmRun(opts: { connName: string; env: string; statements: Statement[]; strong: boolean; total: number }): Promise<boolean> {
  return new Promise((resolve) => {
    const risky = opts.statements.filter((s) => s.risk !== "read");
    const worst = risky.some((s) => s.risk === "danger") ? "danger" : risky.some((s) => s.risk === "ddl") ? "ddl" : "write";
    const input = h("input", { class: "input", placeholder: opts.connName, spellcheck: false, autocomplete: "off" });
    const runBtn = btn(worst === "danger" ? "위험을 이해하고 실행" : "실행", worst === "danger" ? "btn-danger" : "btn-primary", () => done(true));
    if (opts.strong) {
      runBtn.disabled = true;
      input.addEventListener("input", () => (runBtn.disabled = input.value.trim() !== opts.connName));
      input.addEventListener("keydown", (e) => {
        if (e.key === "Enter" && !runBtn.disabled) done(true);
      });
    }
    const cancelBtn = btn("취소", "btn-ghost", () => done(false));
    const body = h(
      "div",
      { class: "confirm" },
      h(
        "div",
        { class: `confirm-banner banner-${worst}` },
        h("div", { class: "confirm-ico" }, worst === "danger" ? "⚠" : "!"),
        h(
          "div",
          null,
          h("div", { class: "confirm-h" }, worst === "danger" ? "위험한 쿼리입니다" : worst === "ddl" ? "구조를 바꾸는 쿼리입니다" : "데이터를 바꾸는 쿼리입니다"),
          h("div", { class: "confirm-sub" }, envBadge(opts.env), " ", h("b", null, opts.connName), ` 에서 ${opts.total}개 문장 중 ${risky.length}개가 확인이 필요합니다.`),
        ),
      ),
      stmtList(opts.statements, (s) => s.risk !== "read"),
      opts.strong ? h("div", { class: "confirm-type" }, h("label", null, "계속하려면 연결 이름 ", h("code", null, opts.connName), " 을(를) 입력하세요"), input) : null,
    );
    const m = modal("실행 전 확인", body, [cancelBtn, runBtn], { width: 640, onCancel: () => done(false), cls: `modal-${worst}` });
    let settled = false;
    function done(v: boolean) {
      if (settled) return;
      settled = true;
      m.close();
      resolve(v);
    }
    setTimeout(() => (opts.strong ? input.focus() : cancelBtn.focus()), 30);
  });
}

/** Approval of an AI agent's statements. Resolves { ok, note }. */
export function approveAgent(opts: { client: string; connName: string; env: string; kind: string; reason: string; statements: Statement[]; strong: boolean }): Promise<{ ok: boolean; note: string }> {
  return new Promise((resolve) => {
    const worst = opts.statements.reduce<Risk>((w, s) => (["read", "write", "ddl", "danger"].indexOf(s.risk) > ["read", "write", "ddl", "danger"].indexOf(w) ? s.risk : w), "read");
    const note = h("input", { class: "input", placeholder: "거부 사유 (선택, AI에게 전달됨)" });
    const typed = h("input", { class: "input", placeholder: opts.connName, spellcheck: false });
    const ok = btn("승인하고 실행", worst === "danger" ? "btn-danger" : "btn-primary", () => done(true));
    if (opts.strong) {
      ok.disabled = true;
      typed.addEventListener("input", () => (ok.disabled = typed.value.trim() !== opts.connName));
    }
    const no = btn("거부", "btn-ghost", () => done(false));
    const body = h(
      "div",
      { class: "confirm" },
      h(
        "div",
        { class: `confirm-banner banner-ai` },
        h("div", { class: "confirm-ico" }, "✦"),
        h(
          "div",
          null,
          h("div", { class: "confirm-h" }, "AI가 쿼리 실행을 요청했습니다"),
          h("div", { class: "confirm-sub" }, h("b", null, opts.client), " → ", envBadge(opts.env), " ", h("b", null, opts.connName), ` (${KIND_LABEL[opts.kind as Kind] ?? opts.kind})`),
        ),
      ),
      opts.reason ? h("div", { class: "ai-reason" }, h("span", null, "이유"), opts.reason) : null,
      stmtList(opts.statements),
      opts.strong ? h("div", { class: "confirm-type" }, h("label", null, "승인하려면 연결 이름 ", h("code", null, opts.connName), " 을(를) 입력하세요"), typed) : null,
      h("div", { class: "confirm-type" }, note),
    );
    const m = modal("AI 실행 승인", body, [no, ok], { width: 660, onCancel: () => done(false), cls: `modal-${worst}` });
    let settled = false;
    function done(v: boolean) {
      if (settled) return;
      settled = true;
      m.close();
      resolve({ ok: v, note: note.value.trim() });
    }
    // Bring the window forward so the user sees the request.
    const w = getCurrentWindow();
    w.unminimize().catch(() => {});
    w.setFocus().catch(() => {});
    setTimeout(() => no.focus(), 30);
  });
}

export function promptPassword(c: ConnConfig): Promise<{ password: string; save: boolean } | null> {
  return new Promise((resolve) => {
    const pw = h("input", { class: "input", type: "password", autocomplete: "off" });
    const save = h("input", { type: "checkbox", checked: c.savePassword });
    const ok = btn("연결", "btn-primary", () => done(true));
    const body = h(
      "div",
      { class: "form" },
      h("div", { class: "muted" }, `${c.user}@${c.host || c.url} (${KIND_LABEL[c.kind]})`),
      h("label", { class: "field" }, h("span", null, "비밀번호"), pw),
      h("label", { class: "check" }, save, " 비밀번호 저장 (마스터 비밀번호로 암호화)"),
    );
    const m = modal(`${c.name} 연결`, body, [btn("취소", "btn-ghost", () => done(false)), ok], { width: 400, onCancel: () => done(false) });
    pw.addEventListener("keydown", (e) => e.key === "Enter" && done(true));
    let settled = false;
    function done(v: boolean) {
      if (settled) return;
      settled = true;
      m.close();
      resolve(v ? { password: pw.value, save: save.checked } : null);
    }
    setTimeout(() => pw.focus(), 30);
  });
}

export function promptText(title: string, label: string, value = ""): Promise<string | null> {
  return new Promise((resolve) => {
    const inp = h("input", { class: "input", value });
    const m = modal(title, h("label", { class: "field" }, h("span", null, label), inp), [btn("취소", "btn-ghost", () => done(null)), btn("확인", "btn-primary", () => done(inp.value))], {
      width: 400,
      onCancel: () => done(null),
    });
    inp.addEventListener("keydown", (e) => e.key === "Enter" && done(inp.value));
    let settled = false;
    function done(v: string | null) {
      if (settled) return;
      settled = true;
      m.close();
      resolve(v);
    }
    setTimeout(() => (inp.focus(), inp.select()), 30);
  });
}

export function confirmSimple(title: string, msg: string, okLabel = "확인", danger = false): Promise<boolean> {
  return new Promise((resolve) => {
    const m = modal(title, h("div", { class: "pre-wrap" }, msg), [btn("취소", "btn-ghost", () => done(false)), btn(okLabel, danger ? "btn-danger" : "btn-primary", () => done(true))], {
      width: 420,
      onCancel: () => done(false),
    });
    let settled = false;
    function done(v: boolean) {
      if (settled) return;
      settled = true;
      m.close();
      resolve(v);
    }
  });
}

export function textViewer(title: string, text: string, opts: { onInsert?: (t: string) => void } = {}) {
  const pre = h("textarea", { class: "viewer", readonly: true, spellcheck: false });
  pre.value = text;
  const m = modal(
    title,
    pre,
    [
      btn("복사", "btn-ghost", () => copyText(text)),
      opts.onInsert ? btn("편집기에 넣기", "btn-ghost", () => (opts.onInsert!(text), m.close())) : null,
      btn("닫기", "btn-primary", () => m.close()),
    ].filter(Boolean) as HTMLElement[],
    { width: 760 },
  );
}

export function valueViewer(colName: string, typeName: string, value: string | null) {
  let text = value ?? "NULL";
  let pretty = text;
  try {
    if (value && /^\s*[[{]/.test(value)) pretty = JSON.stringify(JSON.parse(value), null, 2);
  } catch {
    /* not JSON */
  }
  const ta = h("textarea", { class: "viewer", readonly: true, spellcheck: false });
  ta.value = pretty;
  const info = h("div", { class: "muted small" }, `${typeName} · ${value === null ? "NULL" : `${[...text].length}자`}`);
  const m = modal(`${colName}`, h("div", null, info, ta), [btn("복사", "btn-ghost", () => copyText(text)), btn("닫기", "btn-primary", () => m.close())], { width: 680 });
}

const KINDS: Kind[] = ["mysql", "mariadb", "postgresql", "mssql", "oracle", "tibero"];
const ENVS: Env[] = ["local", "dev", "qa", "prd"];

/** Connection editor. Resolves the saved connection (or null). */
export function connectionDialog(existing?: ConnConfig, copyOf = false, preset: Partial<ConnConfig> = {}): Promise<ConnConfig | null> {
  return new Promise((resolve) => {
    const c: ConnConfig = existing ? { ...structuredClone(existing), ...(copyOf ? { id: "", name: existing.name + " 복사본" } : {}) } : { ...newConn(), ...preset };
    const field = (label: string, el: HTMLElement, hint?: string) => h("label", { class: "field" }, h("span", null, label), el, hint ? h("small", { class: "muted" }, hint) : null);
    const inp = (v: string | number, attrs: Record<string, unknown> = {}) => h("input", { class: "input", value: String(v), spellcheck: false, autocomplete: "off", ...attrs });
    const name = inp(c.name, { placeholder: "예: 운영 주문 DB" });
    const host = inp(c.host);
    const port = inp(c.port || KIND_PORT[c.kind], { type: "number", min: 1, max: 65535 });
    const database = inp(c.database);
    const user = inp(c.user);
    const password = inp("", { type: "password", placeholder: existing?.savePassword && !copyOf ? "(저장됨 — 바꿀 때만 입력)" : "" });
    const url = inp(c.url, { placeholder: "jdbc:… (입력하면 호스트/포트/DB 대신 사용)" });
    const folder = inp(c.folder, { placeholder: "예: 운영/주문 (선택, / 로 하위 폴더)", list: "conn-folders" });
    const folderList = h("datalist", { id: "conn-folders" }, ...state.folders.map((f) => h("option", { value: f })));
    const props = h("textarea", { class: "input mono", rows: 3, spellcheck: false, placeholder: "key=value (줄마다 하나)\n예: sslmode=require" });
    props.value = Object.entries(c.props)
      .map(([k, v]) => `${k}=${v}`)
      .join("\n");
    const initSql = h("textarea", { class: "input mono", rows: 2, spellcheck: false, placeholder: "연결 직후 실행 (예: ALTER SESSION SET CURRENT_SCHEMA = APP)" });
    initSql.value = c.initSql;
    const sid = h("select", { class: "input" }, h("option", { value: "service" }, "서비스 이름"), h("option", { value: "sid" }, "SID"));
    sid.value = c.oracleSid ? "sid" : "service";
    const chk = (v: boolean) => h("input", { type: "checkbox", checked: v });
    const readOnly = chk(c.readOnly);
    const autoCommit = chk(c.autoCommit);
    const savePw = chk(c.savePassword);
    const mcp = chk(c.mcpAllowed);
    let kind = c.kind;
    let env = c.env;
    const dbLabel = h("span", null, "");
    const sidWrap = h("div", { class: "field" }, h("span", null, "방식"), sid);
    const kindRow = h("div", { class: "kind-row" });
    const envRow = h("div", { class: "env-row" });
    const paintKinds = () => {
      kindRow.innerHTML = "";
      for (const k of KINDS)
        kindRow.append(
          h(
            "button",
            {
              class: `kind-btn${k === kind ? " on" : ""}`,
              type: "button",
              onclick: () => {
                const oldDefault = KIND_PORT[kind];
                kind = k;
                if (!port.value || Number(port.value) === oldDefault) port.value = String(KIND_PORT[k]);
                paintKinds();
              },
            },
            h("span", { class: `kind-dot kd-${k}` }),
            KIND_LABEL[k],
          ),
        );
      dbLabel.textContent = kind === "oracle" ? "서비스 이름 / SID" : kind === "tibero" ? "DB 이름 (SID)" : "데이터베이스";
      sidWrap.style.display = kind === "oracle" ? "" : "none";
    };
    const paintEnvs = () => {
      envRow.innerHTML = "";
      for (const e of ENVS)
        envRow.append(
          h(
            "button",
            { class: `env-btn envb-${e}${e === env ? " on" : ""}`, type: "button", onclick: () => ((env = e), paintEnvs()) },
            ENV_LABEL[e],
          ),
        );
    };
    paintKinds();
    paintEnvs();
    const status = h("div", { class: "test-status" });
    const collect = (): ConnConfig => {
      const p: Record<string, string> = {};
      for (const line of props.value.split("\n")) {
        const i = line.indexOf("=");
        if (i > 0) p[line.slice(0, i).trim()] = line.slice(i + 1).trim();
      }
      return {
        ...c,
        name: name.value.trim(),
        kind,
        host: host.value.trim(),
        port: Number(port.value) || KIND_PORT[kind],
        database: database.value.trim(),
        user: user.value.trim(),
        url: url.value.trim(),
        oracleSid: sid.value === "sid",
        props: p,
        env,
        readOnly: readOnly.checked,
        autoCommit: autoCommit.checked,
        folder: folder.value.trim(),
        savePassword: savePw.checked,
        initSql: initSql.value.trim(),
        mcpAllowed: mcp.checked,
      };
    };
    const test = btn("연결 테스트", "btn-ghost", async () => {
      status.className = "test-status busy";
      status.textContent = "연결 중…";
      try {
        const info = await api.connTest(collect(), password.value || null);
        status.className = "test-status ok";
        status.textContent = `성공: ${info.product ?? ""} ${info.version ?? ""}`;
      } catch (e) {
        status.className = "test-status err";
        status.textContent = errText(e);
      }
    });
    const save = btn("저장", "btn-primary", async () => {
      const cfg = collect();
      if (!cfg.name) cfg.name = `${KIND_LABEL[cfg.kind]} ${cfg.host}${cfg.database ? "/" + cfg.database : ""}`;
      if (cfg.savePassword && password.value && !(await ensureVault())) return;
      try {
        const saved = await api.connSave(cfg, password.value ? password.value : null);
        await reloadConns();
        done(saved);
      } catch (e) {
        toast(errText(e), "error");
      }
    });
    const body = h(
      "div",
      { class: "form conn-form" },
      h("div", { class: "field" }, h("span", null, "DB 종류"), kindRow),
      field("이름", name),
      h("div", { class: "row" }, h("div", { class: "grow" }, field("호스트", host)), h("div", { style: "width:110px" }, field("포트", port))),
      h("div", { class: "row" }, h("div", { class: "grow" }, h("label", { class: "field" }, dbLabel, database)), sidWrap),
      h("div", { class: "row" }, h("div", { class: "grow" }, field("사용자", user)), h("div", { class: "grow" }, field("비밀번호", password))),
      h("div", { class: "field" }, h("span", null, "환경"), envRow, h("small", { class: "muted" }, "PRD(운영)는 변경 문장마다 확인하고, 위험 문장은 연결 이름을 입력해야 실행됩니다.")),
      h(
        "div",
        { class: "checks" },
        h("label", { class: "check", title: "마스터 비밀번호로 암호화해 보관합니다 (설정 > 보안)" }, savePw, " 비밀번호 저장"),
        h("label", { class: "check" }, autoCommit, " 자동 커밋"),
        h("label", { class: "check" }, readOnly, " 읽기 전용"),
        h("label", { class: "check" }, mcp, " AI(MCP) 사용 허용"),
      ),
      h(
        "details",
        { class: "adv", open: !!(c.url || c.initSql || Object.keys(c.props).length || c.folder) },
        h("summary", null, "고급"),
        field("폴더", folder),
        folderList,
        field("JDBC URL 직접 입력", url),
        field("드라이버 속성", props),
        field("초기 SQL", initSql),
      ),
      status,
    );
    const m = modal(existing && !copyOf ? "연결 편집" : "새 연결", body, [test, h("div", { class: "grow" }), btn("취소", "btn-ghost", () => done(null)), save], {
      width: 600,
      onCancel: () => done(null),
    });
    let settled = false;
    function done(v: ConnConfig | null) {
      if (settled) return;
      settled = true;
      m.close();
      resolve(v);
    }
    setTimeout(() => name.focus(), 30);
  });
}

export async function pickJar(): Promise<string | null> {
  const r = await openDialog({ multiple: false, filters: [{ name: "JDBC driver", extensions: ["jar"] }] });
  return typeof r === "string" ? r : null;
}

export function hasConns() {
  return state.conns.length > 0;
}
