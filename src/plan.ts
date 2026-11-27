// Execution plan view: the plan tree (or the database's text form) beside the tuning advice.
import { KIND_LABEL, type Advice, type Plan, type PlanNode } from "./ipc";
import { conn } from "./state";
import { copyText, fmtMs, h, icon } from "./util";

export interface PlanCtx {
  connId: string | null;
  /** Puts SQL (a suggested index …) into the editor. */
  insert: (sql: string) => void;
  /** Explains the same statement again (estimate or measured). */
  rerun: (actual: boolean) => void;
}

const LEVEL: Record<string, string> = { high: "높음", mid: "보통", low: "참고", ok: "양호" };

const n = (v: number | null | undefined, digits = 0) =>
  v == null ? "" : v >= 1e6 ? `${(v / 1e6).toFixed(1)}M` : v.toLocaleString(undefined, { maximumFractionDigits: v < 10 ? Math.max(digits, 2) : digits });

/** Prompt for an AI assistant (Claude Code with the sqltree MCP tools). */
export function aiPrompt(plan: Plan, connId: string | null): string {
  const c = conn(connId);
  const raw = plan.raw.length > 12000 ? plan.raw.slice(0, 12000) + "\n… (잘림)" : plan.raw;
  const adv = plan.advice
    .filter((a) => a.level !== "ok")
    .map((a) => `- [${LEVEL[a.level] ?? a.level}] ${a.title}: ${a.detail}${a.fix ? ` (제안: ${a.fix})` : ""}`)
    .join("\n");
  return [
    `다음 ${KIND_LABEL[plan.kind as keyof typeof KIND_LABEL] ?? plan.kind} 쿼리의 실행 계획을 보고 튜닝해 줘.`,
    "sqltree MCP 도구로 관련 테이블의 컬럼·인덱스(describe_table)와 데이터 분포를 확인하고, 개선안은 explain_query로 실행 계획을 비교해 줘.",
    "인덱스 추가나 쿼리 재작성 제안은 이유와 기대 효과를 설명하고, SQL은 open_in_editor로 넘겨 줘 (직접 실행하지 말 것).",
    "",
    c ? `연결: ${c.name} (id: ${c.id}, ${c.kind}, 환경 ${c.env})` : "",
    "",
    "## SQL",
    "```sql",
    plan.sql,
    "```",
    "",
    `## 실행 계획 (${plan.actual ? "실제 실행 측정" : "예상"})`,
    "```",
    raw,
    "```",
    plan.notes.length ? `\n${plan.notes.join(" · ")}` : "",
    "",
    "## sqltree 자동 진단",
    adv || "- 자동 진단 규칙에 걸린 항목 없음",
  ]
    .filter((x, i, a) => !(x === "" && a[i - 1] === ""))
    .join("\n");
}

export function planView(plan: Plan, ctx: PlanCtx): HTMLElement {
  let mode: "tree" | "text" = "tree";
  const rows: HTMLElement[] = [];
  const maxMs = Math.max(0, ...plan.nodes.map((x) => x.actualMs ?? 0));
  const hasActual = plan.nodes.some((x) => x.actualRows != null);
  const hasCost = plan.nodes.some((x) => x.cost != null);

  const focusNode = (i: number | null) => {
    rows.forEach((r, k) => r.classList.toggle("focus", k === i));
    if (i != null) rows[i]?.scrollIntoView({ block: "nearest" });
  };

  const nodeRow = (x: PlanNode, i: number) => {
    const bar = maxMs > 0 && x.actualMs != null ? h("div", { class: "plan-bar", style: `width:${Math.max(2, (x.actualMs / maxMs) * 100)}%` }) : null;
    const r = h(
      "tr",
      { class: `plan-row${x.flag ? ` flag-${x.flag}` : ""}`, onclick: () => focusNode(i) },
      h(
        "td",
        { class: "plan-op" },
        h("span", { class: "plan-indent", style: `width:${x.depth * 16}px` }),
        x.flag ? h("span", { class: `plan-dot lv-${x.flag}`, title: LEVEL[x.flag] }) : null,
        h("span", null, x.op),
      ),
      h("td", { class: "plan-obj", title: x.object }, x.object),
      h("td", { class: "num" }, n(x.rows)),
      hasCost ? h("td", { class: "num" }, n(x.cost, 1)) : null,
      hasActual ? h("td", { class: "num" }, n(x.actualRows)) : null,
      hasActual ? h("td", { class: "num" }, n(x.loops)) : null,
      hasActual ? h("td", { class: "num plan-ms" }, bar, h("span", null, x.actualMs != null ? n(x.actualMs, 1) : "")) : null,
      h("td", { class: "plan-detail", title: x.detail }, x.detail.replace(/\n/g, " · ")),
    );
    rows.push(r);
    return r;
  };

  const tree = h(
    "div",
    { class: "plan-tree" },
    h(
      "table",
      null,
      h(
        "thead",
        null,
        h(
          "tr",
          null,
          h("th", null, "단계"),
          h("th", null, "대상"),
          h("th", { class: "num" }, "예상 행"),
          hasCost ? h("th", { class: "num" }, "비용") : null,
          hasActual ? h("th", { class: "num" }, "실제 행") : null,
          hasActual ? h("th", { class: "num" }, "반복") : null,
          hasActual ? h("th", { class: "num" }, "시간(ms)") : null,
          h("th", null, "상세"),
        ),
      ),
      h("tbody", null, ...plan.nodes.map(nodeRow)),
    ),
  );
  const text = h("pre", { class: "plan-raw" }, plan.raw);

  const advCard = (a: Advice) =>
    h(
      "div",
      { class: `adv lv-${a.level}${a.node != null ? " linked" : ""}`, onclick: () => a.node != null && (mode === "tree" || setMode("tree"), focusNode(a.node)) },
      h("div", { class: "adv-head" }, h("span", { class: `adv-level lv-${a.level}` }, LEVEL[a.level] ?? a.level), h("b", null, a.title)),
      h("div", { class: "adv-detail" }, a.detail),
      a.fix
        ? h(
            "div",
            { class: "adv-fix" },
            h("code", null, a.fix),
            h(
              "div",
              { class: "adv-fix-btns" },
              h("button", { class: "tb-btn sm", onclick: (e: Event) => (e.stopPropagation(), copyText(a.fix!, "제안 SQL")) }, "복사"),
              h("button", { class: "tb-btn sm", title: "편집기 끝에 넣습니다 (실행하지 않음)", onclick: (e: Event) => (e.stopPropagation(), ctx.insert(a.fix!)) }, "편집기에 넣기"),
            ),
          )
        : null,
    );
  const counts = (["high", "mid", "low"] as const).map((l) => [l, plan.advice.filter((a) => a.level === l).length] as const).filter(([, c]) => c > 0);

  const main = h("div", { class: "plan-main" }, tree);
  const treeBtn = h("button", { class: "seg-btn on", onclick: () => setMode("tree") }, "트리");
  const textBtn = h("button", { class: "seg-btn", onclick: () => setMode("text") }, "텍스트");
  function setMode(m: "tree" | "text") {
    mode = m;
    treeBtn.classList.toggle("on", m === "tree");
    textBtn.classList.toggle("on", m === "text");
    main.replaceChildren(m === "tree" ? tree : text);
  }
  const canActual = !plan.actual && !["oracle", "tibero"].includes(plan.kind);

  return h(
    "div",
    { class: "plan" },
    h(
      "div",
      { class: "plan-head" },
      h("span", { class: `plan-mode${plan.actual ? " actual" : ""}` }, plan.actual ? "실제 실행" : "예상 계획"),
      plan.totalCost != null ? h("span", { class: "plan-chip" }, `비용 ${n(plan.totalCost, 1)}`) : null,
      plan.totalMs != null ? h("span", { class: "plan-chip" }, `실행 ${fmtMs(plan.totalMs)}`) : null,
      h("span", { class: "plan-chip" }, `${plan.nodes.length}단계`),
      ...plan.notes.map((x) => h("span", { class: "plan-note" }, x)),
      h("div", { class: "grow" }),
      h("div", { class: "seg" }, treeBtn, textBtn),
      canActual ? h("button", { class: "tb-btn sm", title: "쿼리를 실제로 실행해 행 수와 시간을 잽니다 (SELECT만)", onclick: () => ctx.rerun(true) }, "실제 실행으로 보기") : null,
      plan.actual ? h("button", { class: "tb-btn sm", onclick: () => ctx.rerun(false) }, "예상 계획") : null,
      h("button", { class: "tb-btn sm", title: "실행 계획 텍스트 복사", onclick: () => copyText(plan.raw, "실행 계획") }, "복사"),
      h(
        "button",
        {
          class: "tb-btn sm primary",
          title: "SQL·실행 계획·자동 진단을 AI용 질문으로 복사합니다. Claude Code(sqltree MCP 연결)에 붙여 넣으면 테이블 구조까지 확인해 조언합니다.",
          onclick: () => copyText(aiPrompt(plan, ctx.connId), "AI 튜닝 질문(Claude Code에 붙여 넣으세요)"),
        },
        icon("ai"),
        "AI에게 묻기",
      ),
    ),
    h(
      "div",
      { class: "plan-body" },
      main,
      h(
        "div",
        { class: "plan-advice" },
        h(
          "div",
          { class: "adv-title" },
          "튜닝 진단",
          ...counts.map(([l, c]) => h("span", { class: `adv-count lv-${l}` }, `${LEVEL[l]} ${c}`)),
        ),
        ...plan.advice.map(advCard),
      ),
    ),
  );
}
