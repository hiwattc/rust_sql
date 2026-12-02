import "@fontsource/jetbrains-mono/400.css";
import "@fontsource/jetbrains-mono/600.css";
import "./styles/app.css";
import { listen } from "@tauri-apps/api/event";
import { api } from "./ipc";
import { emit, on, reloadConns, reloadOpen, saveSettings, state } from "./state";
import { applyTheme, themeById } from "./themes";
import { initTitlebar } from "./titlebar";
import { initSidebar } from "./sidebar";
import { activeTab, allTabs, closeTab, initWorkspace, insertSql, newTab, openFile } from "./workspace";
import { initMcpUi } from "./mcpui";
import { initReports } from "./reports";
import { initArtifacts } from "./artifacts";
import { registerMode } from "./modes";
import { historyDialog, settingsDialog } from "./panels";
import { bootUnlock } from "./vault";
import { debounce, dragSplit, errText, h, isMac, put, toast } from "./util";

function applyFonts() {
  const r = document.documentElement.style;
  r.setProperty("--ui-font-size", `${state.settings.uiFontSize}px`);
  r.setProperty("--editor-font-size", `${state.settings.editorFontSize}px`);
  // CodeMirror caches line heights: re-measure after a font change.
  for (const t of allTabs()) t.editor.view.requestMeasure();
}

const FONT_LIMITS = { editorFontSize: [10, 24], uiFontSize: [11, 18] } as const;
const FONT_DEFAULTS = { editorFontSize: 14, uiFontSize: 13 } as const;
const saveFonts = debounce(() => {
  saveSettings({ editorFontSize: state.settings.editorFontSize, uiFontSize: state.settings.uiFontSize }).catch((e) => toast(errText(e), "error"));
}, 500);

function setFont(key: keyof typeof FONT_LIMITS, size: number) {
  const [min, max] = FONT_LIMITS[key];
  const v = Math.max(min, Math.min(max, size));
  if (v === state.settings[key]) return;
  state.settings = { ...state.settings, [key]: v };
  applyFonts();
  saveFonts();
  toast(`${key === "editorFontSize" ? "편집기" : "화면"} 글자 크기 ${v}px`, "info", 900);
}

/**
 * Ctrl (⌘ on macOS) + mouse wheel / trackpad pinch: over the SQL editor its font size,
 * elsewhere the UI font size. Ctrl/⌘+0 over the same areas resets it.
 */
function initFontZoom() {
  let acc = 0;
  let pointerInEditor = false;
  document.addEventListener("mousemove", (e) => (pointerInEditor = !!(e.target as HTMLElement).closest?.(".cm-editor")), { passive: true });
  document.addEventListener(
    "wheel",
    (e) => {
      if (!(e.ctrlKey || (isMac && e.metaKey))) return;
      e.preventDefault();
      // A mouse notch is ~100px; a pinch sends many small deltas: step every 50px.
      acc += e.deltaMode === 1 ? e.deltaY * 33 : e.deltaY;
      if (Math.abs(acc) < 50) return;
      const step = acc < 0 ? 1 : -1;
      acc = 0;
      const key = (e.target as HTMLElement).closest?.(".cm-editor") ? "editorFontSize" : "uiFontSize";
      setFont(key, state.settings[key] + step);
    },
    { passive: false, capture: true },
  );
  document.addEventListener("keydown", (e) => {
    if ((isMac ? e.metaKey : e.ctrlKey) && e.key === "0") {
      e.preventDefault();
      const key = pointerInEditor || (document.activeElement as HTMLElement | null)?.closest?.(".cm-editor") ? "editorFontSize" : "uiFontSize";
      setFont(key, FONT_DEFAULTS[key]);
    }
  });
}

async function boot() {
  state.settings = await api.settingsGet();
  applyTheme(state.settings.theme);
  applyFonts();
  const info = await api.appInfo();
  state.os = info.os;
  state.configDir = info.configDir;
  document.documentElement.classList.add(isMac ? "os-mac" : "os-win");
  await reloadConns();
  await reloadOpen();

  const app = document.getElementById("app")!;
  const titlebar = h("header", { class: "titlebar", "data-tauri-drag-region": "" });
  const side = h("aside", { class: "sidebar" });
  const split = h("div", { class: "split-x" });
  const work = h("main", { class: "workspace" });
  const status = h("footer", { class: "statusbar" });
  const body = h("div", { class: "body" }, side, split, work);
  app.append(titlebar, body);
  registerMode("sql", body);
  initReports(app);
  initArtifacts(app);
  app.append(status);

  const sw = Number(localStorage.getItem("sqltree.sidebar")) || 280;
  side.style.width = `${sw}px`;
  dragSplit(
    split,
    "x",
    (d) => (side.style.width = `${Math.max(180, Math.min(640, side.offsetWidth + d))}px`),
    () => localStorage.setItem("sqltree.sidebar", String(side.offsetWidth)),
  );

  initWorkspace(work);
  initSidebar(side);
  initTitlebar(titlebar);
  initMcpUi();
  initFontZoom();

  const paintStatus = () => {
    const t = activeTab();
    const c = t?.connId ? state.conns.find((x) => x.id === t.connId) : undefined;
    const o = c ? state.open.get(c.id) : undefined;
    put(status,
      h("span", { class: `sb-dot ${o ? "on" : ""}` }),
      h("span", null, c ? `${c.user ? c.user + "@" : ""}${c.url || `${c.host}:${c.port}${c.database ? "/" + c.database : ""}`}` : "연결 없음"),
      o ? h("span", null, o.autoCommit ? "Auto-commit" : o.txPending ? "트랜잭션 진행 중 (미확정 변경)" : "수동 커밋") : null,
      o?.info.driver ? h("span", { class: "muted" }, o.info.driver) : null,
      h("div", { class: "grow" }),
      h("span", null, `${state.open.size}개 연결 열림`),
      h("span", null, themeById(state.settings.theme).name),
      h("span", { class: "muted" }, `sqltree ${info.version}`),
    );
  };
  on("open", paintStatus);
  on("active-tab", paintStatus);
  on("settings", () => {
    applyFonts();
    paintStatus();
  });
  paintStatus();

  listen("bridge-exit", () => {
    state.open.clear();
    emit("open");
    toast("JDBC 브리지가 종료되어 모든 연결이 닫혔습니다. 다시 연결하세요.", "warn", 6000);
  });

  document.addEventListener("keydown", (e) => {
    const mod = isMac ? e.metaKey : e.ctrlKey;
    if (!mod) return;
    const k = e.key.toLowerCase();
    if (k === "t" && !e.shiftKey) {
      e.preventDefault();
      newTab();
    } else if (k === "w" && !e.shiftKey) {
      e.preventDefault();
      const t = activeTab();
      if (t) closeTab(t);
    } else if (k === "o" && !e.shiftKey) {
      e.preventDefault();
      openFile();
    } else if (k === "h" && e.shiftKey) {
      e.preventDefault();
      historyDialog((sql, id) => insertSql(sql, id || null));
    } else if (k === ",") {
      e.preventDefault();
      settingsDialog();
    }
  });
  // No browser context menu outside our own menus (inputs keep theirs).
  document.addEventListener("contextmenu", (e) => {
    const t = e.target as HTMLElement;
    if (!t.closest("input, textarea, .cm-content")) e.preventDefault();
  });

  // Saved passwords are behind the master password: ask once now rather than on first connect.
  bootUnlock().catch((e) => toast(errText(e), "error"));

  if (state.settings.mcpEnabled) {
    api
      .mcpApply()
      .then(() => emit("mcp-status"))
      .catch((e) => toast(`MCP 서버를 시작하지 못했습니다: ${errText(e)}`, "error", 8000));
  }
}

boot().catch((e) => {
  document.body.textContent = `시작 실패: ${errText(e)}`;
});
