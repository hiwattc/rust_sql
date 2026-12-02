// Custom title bar (the window has no OS decorations): menu, drag area, AI status, theme,
// settings and window controls (traffic lights on macOS, ─ ☐ ✕ on Windows).
import { getCurrentWindow } from "@tauri-apps/api/window";
import { api } from "./ipc";
import { connectionDialog } from "./dialogs";
import { activityDialog, unseenCount } from "./mcpui";
import { driversDialog, historyDialog, settingsDialog, themePicker } from "./panels";
import { on, state } from "./state";
import { themeById } from "./themes";
import { h, icon, isMac, modKey, put, showMenu } from "./util";
import { exportDbeaver, importDbeaver } from "./dbeaver";
import { activeTab, insertSql, newTab, openFile } from "./workspace";
import { currentMode, setMode } from "./modes";
import { monitorDialog } from "./monitor";

export function initTitlebar(root: HTMLElement) {
  const win = getCurrentWindow();
  const controls = isMac
    ? h(
        "div",
        { class: "traffic" },
        h("button", { class: "tl tl-close", title: "닫기", onclick: () => win.close() }),
        h("button", { class: "tl tl-min", title: "최소화", onclick: () => win.minimize() }),
        h("button", { class: "tl tl-max", title: "확대/축소", onclick: () => win.toggleMaximize() }),
      )
    : h(
        "div",
        { class: "winctl" },
        h("button", { class: "wc", title: "최소화", onclick: () => win.minimize() }, h("span", { class: "wc-min" })),
        h("button", { class: "wc", title: "최대화", onclick: () => win.toggleMaximize() }, h("span", { class: "wc-max" })),
        h("button", { class: "wc wc-close", title: "닫기", onclick: () => win.close() }, h("span", { class: "wc-x" })),
      );
  const menuBtn = (label: string, title: string, fn: (e?: MouseEvent) => void, ic?: HTMLElement) => h("button", { class: "tbar-btn", title, onclick: fn }, ic ?? null, label);
  const reportBtn = menuBtn("리포트", "리포트: 쿼리 결과로 HTML 보고서 만들기 (SQL 화면과 전환)", () => setMode("report", true), icon("report"));
  const artifactBtn = menuBtn("아티팩트", "아티팩트: HTML 게임·도구·데모 저장하고 실행 (SQL 화면과 전환)", () => setMode("artifact", true), icon("artifact"));
  on("mode", () => {
    reportBtn.classList.toggle("on", currentMode() === "report");
    artifactBtn.classList.toggle("on", currentMode() === "artifact");
  });
  /** SQL-side actions go back to the SQL screen first. */
  const sql = (fn: () => void) => () => {
    if (currentMode() !== "sql") setMode("sql");
    fn();
  };
  const ai = h("button", { class: "ai-pill", title: "AI 활동 (MCP)", onclick: () => activityDialog() });
  const paintAi = async () => {
    const st = await api.mcpStatus().catch(() => ({ running: false, port: 0, url: "" }));
    const n = unseenCount();
    ai.className = `ai-pill${st.running ? " on" : ""}`;
    put(ai, icon("ai"), h("span", null, st.running ? "MCP" : "MCP 꺼짐"), n ? h("b", { class: "ai-count" }, String(n > 99 ? "99+" : n)) : null);
    ai.title = st.running ? `MCP 서버 실행 중: ${st.url}\n클릭하면 AI 활동 기록` : "MCP 서버가 꺼져 있습니다 (설정 > AI / MCP)";
  };
  on("mcp-activity", paintAi);
  on("mcp-status", paintAi);
  paintAi();
  let pop: HTMLElement | null = null;
  const themeBtn = h("button", { class: "tbar-icon", title: "테마" }, icon("palette"));
  themeBtn.addEventListener("click", (e) => {
    e.stopPropagation();
    if (pop) {
      pop.remove();
      pop = null;
      return;
    }
    pop = h("div", { class: "popover theme-pop" }, h("div", { class: "pop-title" }, "테마 · ", themeById(state.settings.theme).name), themePicker(() => pop?.querySelector(".pop-title")?.replaceChildren("테마 · ", themeById(state.settings.theme).name)));
    document.body.append(pop);
    const r = themeBtn.getBoundingClientRect();
    pop.style.top = `${r.bottom + 6}px`;
    pop.style.right = `${Math.max(8, window.innerWidth - r.right)}px`;
    const close = (ev: MouseEvent) => {
      if (pop && !pop.contains(ev.target as Node) && ev.target !== themeBtn) {
        pop.remove();
        pop = null;
        document.removeEventListener("mousedown", close);
      }
    };
    document.addEventListener("mousedown", close);
  });
  const drag = h("div", { class: "tbar-drag", "data-tauri-drag-region": "" });
  // Double-click on a drag region toggles maximize (handled by Tauri).
  const parts: (HTMLElement | null)[] = [
    isMac ? controls : null,
    h("div", { class: "brand", "data-tauri-drag-region": "" }, h("span", { class: "brand-ic" }, icon("logo")), h("b", null, "sqltree")),
    h(
      "div",
      { class: "tbar-menu" },
      menuBtn("새 연결", "새 연결", () => connectionDialog(), icon("plus")),
      menuBtn("새 쿼리", `새 SQL 편집기 (${modKey}+T)`, sql(() => newTab())),
      menuBtn("열기", `SQL 파일 열기 (${modKey}+O)`, sql(() => openFile())),
      reportBtn,
      artifactBtn,
      menuBtn("기록", `쿼리 기록 (${modKey}+Shift+H)`, () => historyDialog((text, id) => sql(() => insertSql(text, id || null))()), icon("history")),
      menuBtn("모니터", "DB 세션·트랜잭션·락 모니터", (e?: MouseEvent) => {
        const cur = activeTab()?.connId;
        if (cur) return monitorDialog(cur);
        const r = (e?.currentTarget as HTMLElement | undefined)?.getBoundingClientRect();
        const list = [...state.conns].sort((a, b) => Number(state.open.has(b.id)) - Number(state.open.has(a.id)) || a.name.localeCompare(b.name));
        showMenu(
          r ? r.left : 200,
          r ? r.bottom + 2 : 40,
          list.length ? list.map((c) => ({ label: `${state.open.has(c.id) ? "● " : ""}${c.name}`, action: () => monitorDialog(c.id) })) : [{ label: "연결이 없습니다", disabled: true, action: () => {} }],
        );
      }, icon("pulse")),
      menuBtn("드라이버", "JDBC 드라이버 관리", () => driversDialog(), icon("plug")),
      menuBtn("DBeaver", "DBeaver 연결 설정 가져오기 / 내보내기", (e?: MouseEvent) => {
        const r = (e?.currentTarget as HTMLElement | undefined)?.getBoundingClientRect();
        showMenu(r ? r.left : 200, r ? r.bottom + 2 : 40, [
          { label: "DBeaver에서 연결 가져오기…", action: () => importDbeaver() },
          { label: "DBeaver로 연결 내보내기…", action: () => exportDbeaver() },
        ]);
      }),
    ),
    drag,
    ai,
    themeBtn,
    h("button", { class: "tbar-icon", title: "설정", onclick: () => settingsDialog() }, icon("gear")),
    isMac ? null : controls,
  ];
  root.append(...parts.filter((x): x is HTMLElement => !!x));
}
