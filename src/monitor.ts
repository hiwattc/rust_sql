// DB monitor: sessions, transactions, lock waits and held locks of one connection, refreshed on
// a timer (the backend reads them on its own monitor connection). Sessions can be ended here.
// Held locks are the heaviest view on a busy server: read only while their tab is shown.
import { api, type MonitorSection, type MonitorSnapshot } from "./ipc";
import { btn, confirmSimple, envBadge, modal, promptText, valueViewer } from "./dialogs";
import { ensureOpen } from "./conns";
import { conn } from "./state";
import { clear, errText, fmtMs, h, icon, toast } from "./util";

const LABEL: Record<string, string> = {
  session_id: "세션",
  user_name: "사용자",
  host_name: "호스트",
  db_name: "DB",
  program: "프로그램",
  command: "명령",
  state: "상태",
  wait_event: "대기 이벤트",
  blocked_by: "막고 있는 세션",
  elapsed_sec: "경과",
  tx_id: "트랜잭션",
  sql_text: "SQL",
  started: "시작",
  age_sec: "경과",
  rows_locked: "잠근 행",
  rows_modified: "변경 행",
  isolation: "격리 수준",
  waiting_session: "기다리는 세션",
  wait_sec: "대기",
  object_name: "대상",
  lock_mode: "락 모드",
  blocking_session: "막고 있는 세션",
  blocking_tx_sec: "막는 트랜잭션 경과",
  blocking_state: "막는 세션 상태",
  blocking_user: "막는 사용자",
  waiting_sql: "기다리는 SQL",
  blocking_sql: "막는 세션 SQL",
  lock_type: "락 종류",
  index_name: "인덱스",
  status: "상태",
  lock_data: "락 데이터",
  open_tx: "열린 트랜잭션",
  sql_id: "SQL ID",
};
const SECONDS = new Set(["elapsed_sec", "age_sec", "wait_sec", "blocking_tx_sec"]);
const SQL = new Set(["sql_text", "waiting_sql", "blocking_sql"]);
const INTERVALS = [0, 2, 5, 10, 30];

const str = (v: unknown) => (v == null ? "" : String(v));

export function fmtSec(v: unknown): string {
  const n = Number(v);
  if (v == null || v === "" || !Number.isFinite(n)) return str(v);
  if (n < 60) return `${n}초`;
  if (n < 3600) return `${Math.floor(n / 60)}분 ${n % 60}초`;
  if (n < 86400) return `${Math.floor(n / 3600)}시간 ${Math.floor((n % 3600) / 60)}분`;
  return `${Math.floor(n / 86400)}일 ${Math.floor((n % 86400) / 3600)}시간`;
}

/** Idle sessions (MySQL Sleep, PostgreSQL idle, SQL Server sleeping, Oracle INACTIVE). */
function idle(sec: MonitorSection, row: unknown[]) {
  const get = (c: string) => {
    const i = sec.columns.indexOf(c);
    return i < 0 ? "" : str(row[i]).toLowerCase();
  };
  const cmd = get("command");
  if (sec.columns.includes("command") && cmd) return cmd === "sleep" || cmd === "daemon";
  const st = get("state");
  return st === "idle" || st === "sleeping" || st === "inactive" || (sec.columns.includes("command") && !cmd);
}

export async function monitorDialog(connId: string) {
  const c = conn(connId);
  if (!c) return;
  // The monitor opens its own connection with the password this one uses.
  if (!(await ensureOpen(connId))) return;

  let snap: MonitorSnapshot | null = null;
  let active = "sessions";
  let every = Number(localStorage.getItem("sqltree.monitorEvery") ?? 5);
  if (!INTERVALS.includes(every)) every = 5;
  let onlyActive = localStorage.getItem("sqltree.monitorActive") === "1";
  let filter = "";
  let busy = false;
  let timer: number | undefined;
  let closed = false;
  let lastError = "";

  const cards = h("div", { class: "mon-cards" });
  const tabs = h("div", { class: "mon-tabs" });
  const body = h("div", { class: "mon-body" });
  const stamp = h("span", { class: "muted small" });
  const spin = h("span", { class: "mon-spin" });
  const refreshBtn = h("button", { class: "tb-btn sm", title: "지금 새로고침", onclick: () => load() }, icon("refresh"), "새로고침");
  const every_ = h(
    "select",
    {
      class: "input input-sm",
      title: "자동 새로고침",
      onchange: (e: Event) => {
        every = Number((e.target as HTMLSelectElement).value);
        localStorage.setItem("sqltree.monitorEvery", String(every));
        schedule();
      },
    },
    INTERVALS.map((s) => h("option", { value: String(s), selected: s === every }, s ? `${s}초마다` : "자동 끔")),
  );
  const activeBox = h("input", { type: "checkbox", checked: onlyActive });
  activeBox.addEventListener("change", () => {
    onlyActive = activeBox.checked;
    localStorage.setItem("sqltree.monitorActive", onlyActive ? "1" : "0");
    paintBody();
  });
  const search = h("input", { class: "input input-sm mon-filter", placeholder: "검색 (세션·사용자·SQL…)" });
  search.addEventListener("input", () => {
    filter = search.value.trim().toLowerCase();
    paintBody();
  });

  const card = (label: string, value: string, sub: string, cls = "", tab?: string) =>
    h(
      "button",
      { class: `mon-card ${cls}${tab && tab === active ? " on" : ""}`, onclick: () => tab && show(tab) },
      h("div", { class: "mon-card-label" }, label),
      h("div", { class: "mon-card-value" }, value),
      h("div", { class: "mon-card-sub" }, sub),
    );

  /** Sessions blocking someone (from the waits section). */
  const blockers = () => {
    const w = snap?.sections.find((s) => s.id === "waits");
    const i = w ? w.columns.indexOf("blocking_session") : -1;
    return new Set(w && i >= 0 ? w.rows.map((r) => str(r[i])) : []);
  };

  /** Switches tab; held locks are read when their tab is opened. */
  function show(tab: string) {
    active = tab;
    paint();
    if (snap?.sections.find((s) => s.id === tab)?.skipped) load();
  }

  function paint() {
    if (!snap) return;
    const s = snap.summary;
    const oldest = s.oldestTxSec;
    clear(cards);
    cards.append(
      card("세션", String(s.sessions), `실행 중 ${s.active}`, "", "sessions"),
      card("트랜잭션", String(s.transactions), oldest != null ? `가장 오래된 것 ${fmtSec(oldest)}` : "열린 트랜잭션 없음", oldest != null && oldest >= 300 ? "bad" : oldest != null && oldest >= 60 ? "warn" : "", "transactions"),
      card("락 대기", String(s.waits), s.waits ? `막고 있는 세션 ${blockers().size}개` : "기다리는 세션 없음", s.waits ? "bad" : "good", "waits"),
      s.locks == null
        ? card("보유 락", "–", "탭을 열면 조회", "", "locks")
        : card("보유 락", String(s.locks), s.locks >= 1000 ? "1000개까지 표시" : "잡혀 있는 락", "", "locks"),
    );
    clear(tabs);
    for (const sec of snap.sections) {
      const n = sec.error ? "!" : sec.skipped ? "–" : String(sec.rows.length);
      tabs.append(
        h(
          "button",
          { class: `res-tab${sec.id === active ? " on" : ""}${sec.id === "waits" && sec.rows.length ? " mon-alert" : ""}`, onclick: () => show(sec.id) },
          sec.title,
          h("small", null, n),
        ),
      );
    }
    paintBody();
  }

  function paintBody() {
    clear(body);
    const sec = snap?.sections.find((s) => s.id === active);
    if (!sec) {
      body.append(h("div", { class: "empty" }, lastError || "불러오는 중…"));
      return;
    }
    if (sec.skipped) {
      body.append(h("div", { class: "empty" }, "불러오는 중… (보유 락은 DB 부담을 줄이려고 이 탭을 볼 때만 조회합니다)"));
      return;
    }
    if (sec.error) {
      body.append(
        h(
          "div",
          { class: "mon-error" },
          h("b", null, "이 정보를 읽을 권한이 없거나 조회에 실패했습니다."),
          h("pre", null, sec.error),
          sec.hint ? h("div", { class: "info-box small" }, sec.hint) : null,
        ),
      );
      return;
    }
    let rows = sec.rows;
    if (onlyActive && sec.id === "sessions") rows = rows.filter((r) => !idle(sec, r));
    if (filter) rows = rows.filter((r) => r.some((v) => str(v).toLowerCase().includes(filter)));
    if (!rows.length) {
      body.append(
        h(
          "div",
          { class: "empty" },
          sec.rows.length
            ? "조건에 맞는 행이 없습니다."
            : ({ sessions: "다른 세션이 없습니다.", transactions: "열린 트랜잭션이 없습니다.", waits: "락을 기다리는 세션이 없습니다. 👍", locks: "잡혀 있는 락이 없습니다." } as Record<string, string>)[sec.id] ?? "없음",
        ),
      );
      return;
    }
    const sessCol = sec.sessionCol ? sec.columns.indexOf(sec.sessionCol) : -1;
    const canAct = sessCol >= 0 && (snap?.actions.length ?? 0) > 0;
    const blocking = blockers();
    const col = (name: string) => sec.columns.indexOf(name);
    const [iBlockedBy, iAge, iElapsed, iWait] = [col("blocked_by"), col("age_sec"), col("elapsed_sec"), col("wait_sec")];
    const table = h(
      "table",
      { class: "mon-table" },
      h(
        "thead",
        null,
        h(
          "tr",
          null,
          canAct ? h("th", null, "") : null,
          sec.columns.map((cname) => h("th", { class: SECONDS.has(cname) ? "num" : "" }, LABEL[cname] ?? cname)),
        ),
      ),
      h(
        "tbody",
        null,
        rows.map((r) => {
          const sid = sessCol >= 0 ? str(r[sessCol]) : "";
          let cls = "";
          if (sec.id === "waits") cls = "warn";
          if (sec.id === "sessions" && iBlockedBy >= 0 && str(r[iBlockedBy])) cls = "warn";
          if ((sec.id === "sessions" || sec.id === "transactions") && blocking.has(sid)) cls = "bad";
          const age = Number(iAge >= 0 ? r[iAge] : iWait >= 0 ? r[iWait] : NaN);
          if (sec.id === "transactions" && age >= 300) cls = "bad";
          else if (sec.id === "transactions" && age >= 60 && !cls) cls = "warn";
          if (sec.id === "sessions" && iElapsed >= 0 && !idle(sec, r) && Number(r[iElapsed]) >= 60 && !cls) cls = "warn";
          return h(
            "tr",
            { class: cls },
            canAct
              ? h(
                  "td",
                  { class: "mon-act" },
                  blocking.has(sid) && sec.id !== "waits" ? h("span", { class: "mon-badge" }, "막는 중") : null,
                  snap!.actions.includes("cancel")
                    ? h("button", { class: "tb-btn sm", title: "실행 중인 문장만 멈춥니다 (세션은 유지)", onclick: () => endSession(sid, "cancel") }, "쿼리 취소")
                    : null,
                  h("button", { class: "tb-btn sm danger-text", title: "세션을 끊습니다. 진행 중인 트랜잭션은 롤백됩니다.", onclick: () => endSession(sid, "kill") }, sec.id === "waits" ? "막는 세션 종료" : "세션 종료"),
                )
              : null,
            r.map((v, i) => {
              const name = sec.columns[i];
              const text = str(v);
              if (SQL.has(name))
                return h("td", { class: "mon-sql", title: text ? "클릭하면 전체 SQL" : "", onclick: () => text && valueViewer(LABEL[name] ?? name, "SQL", text) }, text.replace(/\s+/g, " "));
              if (SECONDS.has(name)) return h("td", { class: "num", title: text ? `${text}초` : "" }, fmtSec(v));
              return h("td", { title: text.length > 30 ? text : "" }, text);
            }),
          );
        }),
      ),
    );
    body.append(table);
    if (rows.length !== sec.rows.length) body.append(h("div", { class: "muted small mon-foot" }, `${sec.rows.length}행 중 ${rows.length}행 표시`));
  }

  async function endSession(sid: string, mode: "kill" | "cancel") {
    const what = mode === "kill" ? "세션 종료" : "쿼리 취소";
    const msg =
      mode === "kill"
        ? `'${c!.name}'의 세션 ${sid}을(를) 끊습니다.\n그 세션의 커밋하지 않은 변경은 모두 롤백되고, 그 세션을 쓰던 프로그램은 연결이 끊깁니다.`
        : `'${c!.name}'의 세션 ${sid}에서 실행 중인 문장을 멈춥니다. 세션은 유지됩니다.`;
    if (c!.env === "prd") {
      const typed = await promptText(`운영 DB ${what}`, `${msg}\n\n계속하려면 연결 이름(${c!.name})을 입력하세요`);
      if (typed == null) return;
      if (typed.trim() !== c!.name) {
        toast("연결 이름이 달라 취소했습니다.", "warn");
        return;
      }
    } else if (!(await confirmSimple(what, msg, what, true))) return;
    try {
      const sql = await api.monitorKill(connId, sid, mode, true);
      toast(`${what}: ${sql}`, "ok", 4000);
      setTimeout(() => load(), 400);
    } catch (e) {
      toast(errText(e), "error", 8000);
    }
  }

  async function load() {
    if (busy || closed) return;
    busy = true;
    spin.classList.add("on");
    try {
      snap = await api.monitorSnapshot(connId, active === "locks");
      lastError = "";
      const d = new Date();
      const p = (n: number) => String(n).padStart(2, "0");
      stamp.textContent = `${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())} 기준 · ${fmtMs(snap.elapsedMs)}`;
      paint();
    } catch (e) {
      lastError = errText(e);
      stamp.textContent = "";
      if (!snap) paintBody();
      toast(lastError, "error", 6000);
      every = 0;
      every_.value = "0";
    } finally {
      busy = false;
      spin.classList.remove("on");
      schedule();
    }
  }

  function schedule() {
    clearTimeout(timer);
    if (closed || !every) return;
    timer = window.setTimeout(() => (document.hidden ? schedule() : load()), every * 1000);
  }

  const close = () => {
    closed = true;
    clearTimeout(timer);
    m.close();
    api.monitorClose(connId).catch(() => {});
  };
  const title = h("span", { class: "mon-title" }, icon("pulse"), "DB 모니터", h("b", null, c.name), envBadge(c.env));
  const m = modal(
    title,
    h(
      "div",
      { class: "mon" },
      cards,
      h("div", { class: "mon-bar" }, tabs, h("div", { class: "grow" }), h("label", { class: "check small" }, activeBox, " 실행 중인 세션만"), search, every_, refreshBtn, spin, stamp),
      body,
    ),
    [h("span", { class: "muted small" }, "모니터는 별도 연결로 조회합니다 (편집기의 세션·트랜잭션과 무관)."), h("div", { class: "grow" }), btn("닫기", "btn-ghost", close)],
    { width: 1240, onCancel: close, cls: "mon-modal" },
  );
  body.append(h("div", { class: "empty" }, "불러오는 중…"));
  load();
}
