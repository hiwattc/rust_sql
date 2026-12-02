// Window side of the MCP server: approvals, editor access and the AI activity log.
import { listen } from "@tauri-apps/api/event";
import { api, type Statement } from "./ipc";
import { approveAgent, modal, btn } from "./dialogs";
import { conn, emit, state } from "./state";
import { activeTab, aiRun, newTab, type AiRunEvent } from "./workspace";
import { openReport } from "./reports";
import { currentMode, setMode } from "./modes";
import { clear, errText, fmtTime, h, toast } from "./util";

interface UiCall {
  id: number;
  client: string;
  tool: string;
  args: Record<string, unknown>;
}

export interface Activity {
  ts: number;
  client: string;
  tool: string;
  connection: string;
  summary: string;
  ok: boolean;
  decision: string;
}

export const activity: Activity[] = [];
let unseen = 0;

export function unseenCount() {
  return unseen;
}

export function markSeen() {
  unseen = 0;
  emit("mcp-activity");
}

// Approvals are shown one at a time.
let queue: Promise<unknown> = Promise.resolve();

async function handle(call: UiCall) {
  const reply = (ok: boolean, text: string) => api.mcpReply(call.id, { ok, text });
  try {
    switch (call.tool) {
      case "approve": {
        const a = call.args as { connection: { id: string; name: string; env: string; kind: string }; statements: Statement[]; reason: string; strong: boolean };
        queue = queue.then(async () => {
          const r = await approveAgent({ client: call.client, connName: a.connection.name, env: a.connection.env, kind: a.connection.kind, reason: a.reason, statements: a.statements, strong: a.strong });
          await reply(r.ok, r.note);
        });
        return;
      }
      case "open_in_editor": {
        const a = call.args as { sql: string; connection?: string; title?: string };
        if (currentMode() !== "sql") setMode("sql");
        const t = newTab({ connId: a.connection && conn(a.connection) ? a.connection : (activeTab()?.connId ?? null), sql: a.sql, title: a.title || "AI 쿼리" });
        toast(`AI가 '${t.title}' 탭에 SQL을 열었습니다. 검토 후 실행하세요.`, "info", 5000);
        await reply(true, `새 편집기 탭 '${t.title}'에 SQL을 열었습니다. 사용자가 검토 후 직접 실행합니다.`);
        return;
      }
      case "open_report": {
        const a = call.args as { id: string; params?: Record<string, unknown>; mode?: "view" | "edit" };
        const ok = await openReport(a.id, { mode: a.mode ?? "view", params: a.params ?? undefined, run: true });
        if (ok) toast("AI가 리포트를 열었습니다.", "info", 3000);
        await reply(ok, ok ? "sqltree의 리포트 화면에 열었습니다." : "리포트를 열지 못했습니다 (사용자가 저장하지 않은 변경을 버리지 않았거나 리포트가 없음).");
        return;
      }
      case "get_editor": {
        const t = activeTab();
        if (!t) return reply(false, "열린 편집기 탭이 없습니다.");
        const c = conn(t.connId);
        const sel = t.editor.selection();
        await reply(
          true,
          JSON.stringify({ title: t.title, connectionId: t.connId, connectionName: c?.name ?? null, kind: c?.kind ?? null, env: c?.env ?? null, sql: t.editor.getText(), selection: sel.text || null }),
        );
        return;
      }
      case "get_result": {
        const t = activeTab();
        const max = Math.min(1000, Number(call.args.max_rows) || state.settings.mcpMaxRows);
        const snap = t?.results.snapshot(max);
        if (!snap) return reply(false, "현재 탭에 결과 그리드가 없습니다. 사용자가 먼저 쿼리를 실행해야 합니다.");
        const c = conn(t!.connId);
        await reply(true, JSON.stringify({ connection: c?.name ?? null, kind: c?.kind ?? null, ...snap }));
        return;
      }
      default:
        await reply(false, `알 수 없는 요청: ${call.tool}`);
    }
  } catch (e) {
    await reply(false, errText(e));
  }
}

export function initMcpUi() {
  listen<UiCall>("mcp-call", (e) => handle(e.payload));
  listen<AiRunEvent>("mcp-run", (e) => aiRun(e.payload));
  listen<Activity>("mcp-activity", (e) => {
    activity.unshift(e.payload);
    if (activity.length > 300) activity.pop();
    unseen++;
    emit("mcp-activity");
  });
}

export function activityDialog() {
  markSeen();
  const list = h("div", { class: "act-list" });
  const paint = () => {
    clear(list);
    if (!activity.length) list.append(h("div", { class: "empty" }, "아직 AI 요청이 없습니다. 설정 > AI / MCP에서 서버를 켜고 Claude Code에 등록하세요."));
    for (const a of activity) {
      list.append(
        h(
          "div",
          { class: `act ${a.ok ? "" : "fail"}` },
          h(
            "div",
            { class: "act-meta" },
            h("span", null, fmtTime(a.ts)),
            h("code", null, a.tool),
            a.connection ? h("span", { class: "hist-conn" }, a.connection) : null,
            a.decision !== "auto" ? h("span", { class: `dec dec-${a.decision}` }, { approved: "승인됨", rejected: "거부됨", blocked: "차단됨", cancelled: "중지됨" }[a.decision] ?? a.decision) : null,
            h("div", { class: "grow" }),
            h("small", { class: "muted" }, a.client),
          ),
          h("div", { class: "act-sum" }, a.summary),
        ),
      );
    }
  };
  paint();
  const off = setInterval(paint, 1500);
  const m = modal("AI 활동", list, [btn("닫기", "btn-primary", () => (clearInterval(off), m.close()))], { width: 720, onCancel: () => (clearInterval(off), m.close()) });
}
