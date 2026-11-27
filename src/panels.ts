// Settings, driver manager and query history dialogs.
import { api, KIND_LABEL, type HistoryEntry, type Settings } from "./ipc";
import { btn, modal, pickJar, confirmSimple } from "./dialogs";
import { emit, saveSettings, state } from "./state";
import { THEMES, applyTheme } from "./themes";
import { clear, copyText, errText, fmtMs, fmtTime, h, toast } from "./util";
import { vaultSection } from "./vault";

export function themePicker(onPick?: () => void) {
  return h(
    "div",
    { class: "theme-grid" },
    THEMES.map((t) =>
      h(
        "button",
        {
          class: `theme-card${state.settings.theme === t.id ? " on" : ""}`,
          onclick: async (e: MouseEvent) => {
            // currentTarget is null after the await: keep the card first.
            const card = e.currentTarget as HTMLElement;
            applyTheme(t.id);
            card.parentElement?.querySelectorAll(".theme-card").forEach((x) => x.classList.remove("on"));
            card.classList.add("on");
            await saveSettings({ theme: t.id });
            onPick?.();
          },
        },
        h(
          "div",
          { class: "theme-swatch", style: `background:${t.c.bg};border-color:${t.c.border}` },
          h("div", { style: `background:${t.c.bg3};height:8px` }),
          h(
            "div",
            { class: "theme-code", style: `color:${t.c.fg}` },
            h("span", { style: `color:${t.c.kw};font-weight:600` }, "SELECT "),
            h("span", { style: `color:${t.c.fn}` }, "id"),
            h("span", { style: `color:${t.c.op}` }, ", "),
            h("span", { style: `color:${t.c.str}` }, "'a'"),
          ),
          h("div", { class: "theme-dots" }, [t.c.accent, t.c.ok, t.c.warn, t.c.danger].map((c) => h("i", { style: `background:${c}` }))),
        ),
        h("div", { class: "theme-name" }, t.name, h("small", null, t.dark ? "다크" : "라이트")),
      ),
    ),
  );
}

export async function mcpCommand(): Promise<string> {
  const token = await api.mcpToken(false);
  // Removing first makes the command re-runnable (`add` fails when "sqltree" already exists, e.g. after
  // a new token). `;` separates commands in zsh/bash and PowerShell alike.
  return `claude mcp remove sqltree; claude mcp add --transport http sqltree http://127.0.0.1:${state.settings.mcpPort}/mcp --header "Authorization: Bearer ${token}"`;
}

export function settingsDialog(tab: "general" | "safety" | "security" | "ai" | "theme" = "general") {
  const s: Settings = { ...state.settings };
  const tabs: [typeof tab, string][] = [
    ["general", "일반"],
    ["safety", "안전"],
    ["security", "보안"],
    ["ai", "AI / MCP"],
    ["theme", "테마"],
  ];
  const nav = h("div", { class: "set-nav" });
  const pane = h("div", { class: "set-pane" });
  const num = (k: keyof Settings, min: number, max: number) => {
    const i = h("input", { class: "input", type: "number", min, max, value: String(s[k]) });
    i.addEventListener("change", () => ((s as unknown as Record<string, number>)[k] = Math.max(min, Math.min(max, Number(i.value) || min))));
    return i;
  };
  const chk = (k: keyof Settings) => {
    const i = h("input", { type: "checkbox", checked: !!s[k] });
    i.addEventListener("change", () => ((s as unknown as Record<string, boolean>)[k] = i.checked));
    return i;
  };
  const field = (label: string, el: HTMLElement, hint?: string) => h("label", { class: "field" }, h("span", null, label), el, hint ? h("small", { class: "muted" }, hint) : null);
  const show = async (t: typeof tab) => {
    nav.querySelectorAll("button").forEach((b) => b.classList.toggle("on", b.dataset.t === t));
    clear(pane);
    if (t === "general") {
      const java = h("input", { class: "input mono", value: s.javaPath, placeholder: "비우면 자동 감지 (JAVA_HOME, 설치 경로, PATH)" });
      java.addEventListener("change", () => (s.javaPath = java.value.trim()));
      const st = h("div", { class: "muted small" }, "확인 중…");
      const check = async () => {
        st.textContent = "확인 중…";
        try {
          const b = await api.bridgeStatus();
          st.textContent = b.version ? `Java ${b.version} · ${b.java}` : `실행 실패: ${b.error ?? "?"}`;
          st.className = b.version ? "small ok-text" : "small err-text";
        } catch (e) {
          st.textContent = errText(e);
        }
      };
      check();
      pane.append(
        h("div", { class: "row" }, h("div", { class: "grow" }, field("UI 글자 크기", num("uiFontSize", 11, 18))), h("div", { class: "grow" }, field("편집기 글자 크기", num("editorFontSize", 10, 24)))),
        h("div", { class: "row" }, h("div", { class: "grow" }, field("기본 조회 최대 행 수", num("maxRows", 10, 100000), "처음에 이만큼 가져오고, 스크롤·더 가져오기로 이어서, 전체 조회로 끝까지 가져옵니다.")), h("div", { class: "grow" }, field("쿼리 제한 시간(초)", num("queryTimeoutSec", 0, 86400), "0 = 제한 없음"))),
        h("label", { class: "check" }, chk("stopOnError"), " 스크립트 실행 중 오류가 나면 멈춤"),
        field("Java 경로", java),
        h("div", { class: "row" }, st, h("div", { class: "grow" }), btn("다시 확인", "btn-ghost btn-sm", async () => {
          await saveSettings({ javaPath: s.javaPath });
          await api.bridgeRestart();
          check();
        })),
        h("div", { class: "muted small" }, `설정 폴더: ${state.configDir}`),
      );
    } else if (t === "safety") {
      const cw = h(
        "select",
        { class: "input" },
        h("option", { value: "prod" }, "운영(PRD) 연결에서만 확인"),
        h("option", { value: "always" }, "항상 확인"),
        h("option", { value: "never" }, "확인하지 않음"),
      );
      cw.value = s.confirmWrite;
      cw.addEventListener("change", () => (s.confirmWrite = cw.value as Settings["confirmWrite"]));
      pane.append(
        h(
          "div",
          { class: "info-box" },
          h("b", null, "위험 쿼리 사전 확인"),
          h(
            "ul",
            null,
            h("li", null, h("span", { class: "risk risk-danger" }, "위험"), " DROP · TRUNCATE · WHERE 없는(또는 항상 참인) UPDATE/DELETE · ALTER … DROP — 항상 확인, 운영은 연결 이름 입력"),
            h("li", null, h("span", { class: "risk risk-ddl" }, "구조 변경"), " CREATE · ALTER · GRANT · REVOKE — 아래 설정, 운영은 연결 이름 입력"),
            h("li", null, h("span", { class: "risk risk-write" }, "변경"), " INSERT · UPDATE/DELETE … WHERE · MERGE · CALL — 아래 설정"),
            h("li", null, h("span", { class: "risk risk-read" }, "조회"), " SELECT · SHOW · EXPLAIN — 확인 없음"),
          ),
          h("div", { class: "muted small" }, "읽기 전용 연결에서는 조회 외의 문장이 실행되지 않습니다."),
        ),
        field("변경(INSERT/UPDATE/DELETE) 확인", cw),
        h("label", { class: "check" }, chk("confirmDdl"), " 구조 변경(DDL)도 확인 (개발 DB 포함)"),
      );
    } else if (t === "security") {
      pane.append(vaultSection());
    } else if (t === "ai") {
      const status = await api.mcpStatus();
      const cmd = h("pre", { class: "cmd" }, "…");
      const tokenBox = h("input", { class: "input mono token-input", readonly: true, spellcheck: false }) as HTMLInputElement;
      tokenBox.type = "password";
      let shown = false;
      const mask = (c: string) => (shown ? c : c.replace(/Bearer [0-9a-f]+/, "Bearer ••••••••"));
      const refresh = async () => {
        tokenBox.value = await api.mcpToken(false);
        cmd.textContent = mask(await mcpCommand());
      };
      const eye = btn("보기", "btn-ghost btn-sm", () => {
        shown = !shown;
        tokenBox.type = shown ? "text" : "password";
        eye.textContent = shown ? "숨기기" : "보기";
        refresh();
      });
      tokenBox.addEventListener("focus", () => tokenBox.select());
      refresh();
      const [tools] = await api.mcpTools();
      pane.append(
        h("label", { class: "check big" }, chk("mcpEnabled"), " MCP 서버 켜기 (Claude Code 등 AI 에이전트 연결)"),
        h("div", { class: `muted small ${status.running ? "ok-text" : ""}` }, status.running ? `실행 중: ${status.url}` : "꺼져 있음"),
        h("div", { class: "row" }, h("div", { style: "width:140px" }, field("포트", num("mcpPort", 1024, 65535))), h("div", { style: "width:180px" }, field("AI 조회 최대 행 수", num("mcpMaxRows", 1, 1000)))),
        h("label", { class: "check" }, chk("mcpAutoRead"), " AI의 조회(SELECT)는 승인 없이 실행"),
        h("label", { class: "check" }, chk("mcpBlockDangerProd"), " 운영(PRD) 연결에서 AI의 위험 문장은 거부 (편집기로만 넘김)"),
        h("div", { class: "muted small" }, "AI의 변경 문장은 항상 이 창에서 승인해야 실행됩니다. 연결마다 'AI(MCP) 사용 허용'을 끌 수 있습니다."),
        h("div", { class: "field" }, h("span", null, "토큰 (Bearer)"), h("div", { class: "row token-row" }, tokenBox, eye, btn("토큰 복사", "btn-ghost btn-sm", async () => copyText(await api.mcpToken(false), "토큰")))),
        h("div", { class: "field" }, h("span", null, "Claude Code 등록 명령"), cmd, h("div", { class: "muted small" }, "프로젝트 폴더의 터미널에서 실행하세요. 기존 sqltree 등록은 지우고 다시 등록합니다(처음이면 'No MCP server' 메시지는 무시). 화면의 ••• 가 아니라 '명령 복사'로 복사하세요.")),
        h(
          "div",
          { class: "row" },
          btn("명령 복사", "btn-primary btn-sm", async () => copyText(await mcpCommand(), "등록 명령")),
          btn("토큰 새로 만들기", "btn-ghost btn-sm", async () => {
            if (!(await confirmSimple("토큰 새로 만들기", "기존 토큰으로 등록한 에이전트는 다시 등록해야 합니다."))) return;
            await api.mcpToken(true);
            await api.mcpApply().catch(() => {});
            await refresh();
            toast("새 토큰을 만들었습니다.", "ok");
          }),
        ),
        h("div", { class: "field" }, h("span", null, `제공 도구 (${tools.length})`), h("div", { class: "tool-list" }, tools.map((t) => h("div", { class: "tool" }, h("code", null, t.name), t.readOnly ? h("span", { class: "risk risk-read" }, "읽기") : h("span", { class: "risk risk-write" }, "승인"), h("div", { class: "muted small" }, t.description))))),
      );
    } else {
      pane.append(themePicker(() => (s.theme = state.settings.theme)));
    }
  };
  for (const [id, label] of tabs) nav.append(h("button", { dataset: { t: id }, onclick: () => show(id) }, label));
  const save = btn("저장", "btn-primary", async () => {
    const mcpChanged = s.mcpEnabled !== state.settings.mcpEnabled || s.mcpPort !== state.settings.mcpPort;
    try {
      await saveSettings({ ...s, theme: state.settings.theme });
      if (mcpChanged) {
        const st = await api.mcpApply();
        toast(st.running ? `MCP 서버 실행 중 (${st.url})` : "MCP 서버를 껐습니다.", "ok");
      }
      emit("mcp-status");
      m.close();
    } catch (e) {
      toast(errText(e), "error");
    }
  });
  const m = modal("설정", h("div", { class: "settings" }, nav, pane), [btn("취소", "btn-ghost", () => m.close()), save], { width: 760 });
  show(tab);
}

export function driversDialog() {
  const list = h("div", { class: "drivers" });
  const paint = async () => {
    const ds = await api.driversList();
    clear(list);
    for (const d of ds) {
      const bundled = d.jars.length > 0 && !d.jars.some((j) => j.startsWith(d.folder));
      const status = h(
        "span",
        { class: `drv-status ${d.jars.length ? "ok" : "none"}`, title: bundled ? "앱에 포함된 드라이버입니다. 다른 버전을 받거나 jar를 추가하면 그쪽이 먼저 쓰입니다." : "" },
        bundled ? "내장" : d.jars.length ? "설치됨" : "없음",
      );
      const busy = (b: HTMLButtonElement, label: string, fn: () => Promise<void>) => async () => {
        const old = b.textContent;
        b.disabled = true;
        b.textContent = label;
        try {
          await fn();
        } catch (e) {
          toast(errText(e), "error", 7000);
        } finally {
          b.disabled = false;
          b.textContent = old;
        }
      };
      const dl = h("button", { class: "btn btn-sm btn-primary", disabled: d.maven.length === 0, title: d.maven.length ? "Maven Central에서 다운로드" : "자동 다운로드 없음" }, "다운로드");
      dl.onclick = busy(dl, "받는 중…", async () => {
        await api.driverDownload(d.kind);
        toast(`${d.label} 드라이버를 받았습니다.`, "ok");
        paint();
      });
      const add = h("button", { class: "btn btn-sm btn-ghost" }, "jar 추가");
      add.onclick = busy(add, "추가 중…", async () => {
        const p = await pickJar();
        if (!p) return;
        await api.driverImport(d.kind, p);
        paint();
      });
      const chk = h("button", { class: "btn btn-sm btn-ghost", disabled: !d.jars.length }, "확인");
      chk.onclick = busy(chk, "확인 중…", async () => {
        const v = await api.driverCheck(d.kind);
        toast(`${d.label} 드라이버 로드 성공 (v${v})`, "ok");
      });
      list.append(
        h(
          "div",
          { class: "drv" },
          h("div", { class: "drv-head" }, h("span", { class: `kind-dot kd-${d.kind}` }), h("b", null, d.label), status, h("div", { class: "grow" }), dl, add, chk),
          h("div", { class: "muted small" }, d.note),
          h("div", { class: "muted small mono" }, d.className),
          d.jars.length
            ? h(
                "div",
                { class: "drv-jars" },
                d.jars.map((j) =>
                  h(
                    "div",
                    { class: "drv-jar mono" },
                    h("span", { title: j }, j.split(/[\\/]/).pop()),
                    j.startsWith(d.folder)
                      ? h("button", {
                          class: "icon-btn",
                          title: "삭제",
                          onclick: async () => {
                            await api.driverRemove(j).catch((e) => toast(errText(e), "error"));
                            paint();
                          },
                        }, "✕")
                      : h("small", { class: "muted" }, "번들"),
                  ),
                ),
              )
            : null,
        ),
      );
    }
  };
  paint();
  const m = modal(
    "JDBC 드라이버",
    h("div", null, h("div", { class: "muted small", style: "margin-bottom:10px" }, "드라이버 jar는 사용자 설정 폴더의 drivers/<종류>/ 에 저장됩니다. 폐쇄망에서는 jar를 직접 추가하세요."), list),
    [btn("닫기", "btn-primary", () => m.close())],
    { width: 720 },
  );
}

/** Query history. `opts.connId`: start filtered to that connection. */
export function historyDialog(onPick: (sql: string, connId: string) => void, opts: { connId?: string } = {}) {
  const q = h("input", { class: "input", placeholder: "SQL 검색" });
  const src = h("select", { class: "input", style: "width:110px" }, h("option", { value: "" }, "전체"), h("option", { value: "ui" }, "편집기"), h("option", { value: "mcp" }, "AI"));
  const connList = h("div", { class: "hist-conns" });
  const list = h("div", { class: "hist-list" });
  const info = h("div", { class: "muted small" });
  let connId = opts.connId ?? "";
  const clearBtn = btn("", "btn-ghost", async () => {
    const name = connId ? (state.conns.find((c) => c.id === connId)?.name ?? connId) : "";
    const ok = await confirmSimple("기록 지우기", connId ? `'${name}' 연결의 쿼리 기록을 지웁니다.` : "모든 연결의 쿼리 기록을 지웁니다.", "지우기", true);
    if (!ok) return;
    await api.historyClear(connId || null);
    if (connId) connId = "";
    paintConns();
    paint();
  });
  const paintConns = async () => {
    const stats = await api.historyStats();
    const total = stats.reduce((n, s) => n + s.count, 0);
    const item = (id: string, label: string, count: number, extra?: Node | null) =>
      h(
        "button",
        {
          class: `hist-conn-item${id === connId ? " on" : ""}`,
          title: label,
          onclick: () => {
            connId = id;
            paintConns();
            paint();
          },
        },
        h("span", { class: "hist-conn-name" }, label),
        extra ?? null,
        h("small", { class: "muted" }, count.toLocaleString()),
      );
    clear(connList);
    connList.append(item("", "모든 연결", total));
    // The chosen connection stays listed even with no entries yet.
    if (connId && !stats.some((s) => s.connId === connId)) stats.unshift({ connId, connName: state.conns.find((c) => c.id === connId)?.name ?? connId, count: 0, lastTs: 0 });
    for (const s of stats) {
      const c = state.conns.find((x) => x.id === s.connId);
      connList.append(item(s.connId, c?.name ?? s.connName, s.count, c ? h("span", { class: `env-dot env-dot-${c.env}` }) : h("small", { class: "muted" }, "삭제됨")));
    }
    clearBtn.textContent = connId ? "이 연결 기록 지우기" : "기록 모두 지우기";
  };
  const paint = async () => {
    const items: HistoryEntry[] = await api.historyList(500, connId || null, src.value || null, q.value || null);
    clear(list);
    info.textContent = `${items.length >= 500 ? "최근 500" : items.length.toLocaleString()}개 · 더블클릭하면 편집기에 넣습니다.`;
    if (!items.length) list.append(h("div", { class: "empty" }, "기록이 없습니다."));
    for (const e of items) {
      list.append(
        h(
          "div",
          {
            class: `hist ${e.ok ? "" : "fail"}`,
            ondblclick: () => {
              onPick(e.sql, e.connId);
              m.close();
            },
          },
          h(
            "div",
            { class: "hist-meta" },
            h("span", null, fmtTime(e.ts)),
            connId ? null : h("span", { class: "hist-conn" }, e.connName),
            e.source === "mcp" ? h("span", { class: "ai-chip" }, "AI") : null,
            h("span", { class: `risk risk-${e.risk || "read"}` }, e.risk || "read"),
            h("span", null, e.ok ? `${e.rows}행 · ${fmtMs(e.ms)}` : "실패"),
            h("div", { class: "grow" }),
            h("button", { class: "icon-btn", title: "복사", onclick: (ev: MouseEvent) => (ev.stopPropagation(), copyText(e.sql)) }, "⧉"),
          ),
          h("pre", { class: "hist-sql" }, e.sql.length > 600 ? e.sql.slice(0, 600) + "…" : e.sql),
          e.error ? h("div", { class: "err-text small" }, e.error) : null,
        ),
      );
    }
  };
  let t: number | undefined;
  q.addEventListener("input", () => {
    clearTimeout(t);
    t = window.setTimeout(paint, 200);
  });
  src.addEventListener("change", paint);
  paintConns();
  paint();
  const m = modal(
    "쿼리 기록",
    h("div", { class: "hist-layout" }, connList, h("div", { class: "hist-wrap" }, h("div", { class: "row" }, q, src), info, list)),
    [clearBtn, h("div", { class: "grow" }), btn("닫기", "btn-primary", () => m.close())],
    { width: 980 },
  );
  setTimeout(() => q.focus(), 30);
}

export function kindLabel(k: string) {
  return KIND_LABEL[k as keyof typeof KIND_LABEL] ?? k;
}
