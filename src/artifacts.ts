// Artifacts screen: self-contained HTML pages (games, tools, demos) in a folder tree, with the page
// running in a sandboxed iframe beside / instead of its source.
// The iframe has an opaque origin (no app access) and a CSP that allows the page's own inline
// scripts but nothing from the network.
import { listen } from "@tauri-apps/api/event";
import { open as openDialog, save as saveDialog } from "@tauri-apps/plugin-dialog";
import { api, type Artifact, type ArtifactSummary, type TreeMeta } from "./ipc";
import { newFolder, renderDocTree } from "./doctree";
import { reinstallSamples } from "./reports";
import { codeEditor, type CodeHandle } from "./editor";
import { btn, confirmSimple, modal, promptText } from "./dialogs";
import { currentMode, registerMode, setMode } from "./modes";
import { clear, debounce, dragSplit, errText, fmtTime, h, icon, modKey, showMenu, toast, type MenuItem } from "./util";

type View = "run" | "source" | "split";

let root: HTMLElement;
let side: HTMLElement;
let main: HTMLElement;
let list: ArtifactSummary[] = [];
let search = "";
let cur: Artifact | null = null;
let saved = "";
let view: View = (localStorage.getItem("sqltree.art.view") as View) || "split";
let autoRun = localStorage.getItem("sqltree.art.auto") !== "0";
let splitW = Number(localStorage.getItem("sqltree.art.splitW")) || 0.45;
let frame: HTMLIFrameElement | null = null;
let editor: CodeHandle | null = null;
let headState: HTMLElement | null = null;

const dirty = () => !!cur && JSON.stringify(cur) !== saved;

const CSP =
  "default-src 'none'; script-src 'unsafe-inline' blob: data:; style-src 'unsafe-inline' data:; img-src data: blob:; font-src data:; media-src data: blob:; worker-src blob:; connect-src 'none'; form-action 'none'; base-uri 'none'";

/** The page as run: our CSP first in <head>; tags that would send the page elsewhere removed. */
export function artifactPage(html: string, title = ""): string {
  let s = html
    .replace(/<meta\b[^>]*http-equiv\s*=\s*["']?\s*(refresh|content-security-policy)[^>]*>/gi, "<!-- removed -->")
    .replace(/<base\b[^>]*>/gi, "<!-- removed -->");
  const meta = `<meta http-equiv="Content-Security-Policy" content="${CSP}">`;
  if (/<head[\s>]/i.test(s)) s = s.replace(/<head(\s[^>]*)?>/i, (m) => m + meta);
  else if (/<html[\s>]/i.test(s)) s = s.replace(/<html(\s[^>]*)?>/i, (m) => `${m}<head>${meta}</head>`);
  else s = `<!doctype html><html lang="ko"><head><meta charset="utf-8">${meta}<title>${title.replace(/</g, "&lt;")}</title></head><body>${s}</body></html>`;
  return s;
}

function run() {
  if (!frame || !cur) return;
  frame.srcdoc = artifactPage(cur.html, cur.name);
  frame.onload = () => frame?.focus();
}

const autoRunSoon = debounce(() => {
  if (autoRun && view === "split") run();
}, 900);

function newFrame() {
  // allow-modals: alert()/confirm() in games; no allow-same-origin (no app, no storage access).
  frame = h("iframe", { class: "art-iframe", sandbox: "allow-scripts allow-modals allow-pointer-lock", referrerpolicy: "no-referrer", title: cur?.name ?? "아티팩트", allow: "fullscreen" }) as HTMLIFrameElement;
  return frame;
}

// ---- list ----

let treeMeta: TreeMeta = { folders: [], order: [] };

let reloadSeq = 0;

/** Reloads the list and tree; only the latest of overlapping reloads is shown (moves trigger two). */
async function reloadList() {
  const n = ++reloadSeq;
  try {
    const [l, m] = await Promise.all([api.artifactList(), api.treeGet("artifact")]);
    if (n !== reloadSeq) return;
    [list, treeMeta] = [l, m];
  } catch (e) {
    if (n === reloadSeq) toast(errText(e), "error");
  }
  if (n === reloadSeq) paintSide();
}

function itemMenu(id: string): MenuItem[] {
  return [
    { label: "열기", action: () => openArtifact(id) },
    { label: "정보 편집…", action: () => openArtifact(id).then((ok) => ok && infoDialog()) },
    { label: "복제", action: () => duplicate(id) },
    { label: "HTML 파일로 저장…", action: () => exportHtml(id) },
    { label: "최상위로 옮기기", action: () => api.treeMoveItems("artifact", [id], "", null).then(reloadList).catch((e) => toast(errText(e), "error")) },
    { sep: true, label: "" },
    { label: "삭제…", danger: true, action: () => remove(id) },
  ];
}

function paintSide() {
  clear(side);
  const box = h("input", { class: "input rpt-search", placeholder: "아티팩트 검색", value: search });
  box.addEventListener("input", () => {
    search = box.value;
    paintSide();
    const s = side.querySelector<HTMLInputElement>(".rpt-search");
    s?.focus();
    s?.setSelectionRange(search.length, search.length);
  });
  side.append(
    h(
      "div",
      { class: "rpt-side-head" },
      h("b", null, "아티팩트 ", h("small", { class: "muted" }, String(list.length))),
      h("div", { class: "grow" }),
      h("button", { class: "icon-btn", title: "새 폴더", onclick: () => newFolder("artifact", "", reloadList) }, icon("folderPlus")),
      h("button", { class: "icon-btn", title: "새 아티팩트", onclick: () => newArtifact() }, icon("plus")),
      h(
        "button",
        {
          class: "icon-btn",
          title: "더 보기",
          onclick: (e: MouseEvent) => {
            const r = (e.currentTarget as HTMLElement).getBoundingClientRect();
            showMenu(r.left, r.bottom + 2, [
              { label: "새 폴더…", action: () => newFolder("artifact", "", reloadList) },
              { label: "HTML 파일 가져오기…", action: () => importHtml() },
              { label: "삭제한 아티팩트 되살리기…", action: () => deletedDialog() },
              { label: "샘플 다시 설치", action: () => reinstallSamples(reloadList) },
            ]);
          },
        },
        icon("more"),
      ),
    ),
    box,
  );
  const wrap = h("div", { class: "rpt-list" });
  side.append(wrap);
  if (!list.length && !treeMeta.folders.length) {
    wrap.append(
      h(
        "div",
        { class: "rpt-empty-side" },
        h("p", null, "아티팩트가 없습니다."),
        h("button", { class: "tb-btn", onclick: () => newArtifact() }, "새 아티팩트"),
        h("button", { class: "tb-btn", onclick: () => reinstallSamples(reloadList) }, "샘플 게임 넣기"),
        h("p", { class: "muted" }, "HTML 하나로 된 게임·도구·데모를 저장하고 바로 실행합니다."),
      ),
    );
    return;
  }
  renderDocTree(wrap, {
    kind: "artifact",
    label: "아티팩트",
    items: list.map((a) => ({
      id: a.id,
      name: a.name,
      folder: a.folder,
      icon: "artifact",
      tip: `${a.name}${a.description ? `\n${a.description}` : ""}\n${(a.size / 1024).toFixed(1)}KB · 수정 ${fmtTime(a.updatedAt)}\n끌어서 다른 폴더로 옮기거나 순서를 바꿀 수 있습니다`,
    })),
    meta: treeMeta,
    activeId: cur?.id ?? null,
    search,
    closedKey: "sqltree.art.tree.closed",
    onOpen: (id) => void openArtifact(id),
    itemMenu,
    onNew: (folder) => void newArtifact(folder),
    reload: reloadList,
  });
}

// ---- open / save ----

async function confirmLeave() {
  if (!dirty()) return true;
  return confirmSimple("저장하지 않은 변경", `'${cur?.name}'의 변경 내용을 저장하지 않았습니다. 버리고 계속할까요?`, "버리기", true);
}

function destroyEditor() {
  editor?.view.destroy();
  editor = null;
}

export async function openArtifact(id: string, force = false) {
  if (!force && cur?.id !== id && !(await confirmLeave())) return false;
  if (currentMode() !== "artifact") setMode("artifact");
  try {
    const a = await api.artifactGet(id);
    destroyEditor();
    cur = a;
    saved = JSON.stringify(a);
    paintSide();
    paintMain();
    return true;
  } catch (e) {
    toast(errText(e), "error");
    return false;
  }
}

async function save() {
  if (!cur) return;
  try {
    cur = await api.artifactSave(cur, null);
    saved = JSON.stringify(cur);
    await reloadList();
    paintHead();
    toast("저장했습니다.", "ok", 1500);
    if (view !== "source") run();
  } catch (e) {
    toast(errText(e), "error");
  }
}

const BLANK = `<!doctype html>
<html lang="ko">
<head>
<meta charset="utf-8">
<title>새 아티팩트</title>
<style>
  body { font-family: system-ui, sans-serif; display: grid; place-items: center; min-height: 100vh; margin: 0; background: #0f172a; color: #e2e8f0; }
  button { font-size: 16px; padding: 8px 16px; border-radius: 8px; border: 0; background: #22d3ee; cursor: pointer; }
</style>
</head>
<body>
  <div>
    <h1>안녕하세요</h1>
    <p>클릭 수: <b id="n">0</b></p>
    <button id="b">눌러 보기</button>
  </div>
  <script>
    let n = 0;
    document.getElementById("b").onclick = () => (document.getElementById("n").textContent = ++n);
  </script>
</body>
</html>
`;

async function newArtifact(folder = "") {
  if (!(await confirmLeave())) return;
  const name = await promptText(folder ? `새 아티팩트 (${folder} 안)` : "새 아티팩트", "이름", "새 아티팩트");
  if (!name?.trim()) return;
  try {
    const a = await api.artifactSave({ id: "", name: name.trim(), folder, description: "", html: BLANK, updatedAt: 0, updatedBy: "" }, null);
    await reloadList();
    await openArtifact(a.id, true);
  } catch (e) {
    toast(errText(e), "error");
  }
}

async function duplicate(id: string) {
  try {
    const a = await api.artifactGet(id);
    const c = await api.artifactSave({ ...a, id: "", name: `${a.name} 복사본` }, null);
    await reloadList();
    await openArtifact(c.id, !dirty());
  } catch (e) {
    toast(errText(e), "error");
  }
}

async function remove(id: string) {
  const a = list.find((x) => x.id === id);
  if (!(await confirmSimple("아티팩트 삭제", `'${a?.name ?? id}'을(를) 삭제할까요? (목록 메뉴 > '삭제한 아티팩트 되살리기'로 되살릴 수 있습니다)`, "삭제", true))) return;
  try {
    await api.artifactDelete(id);
    if (cur?.id === id) {
      destroyEditor();
      cur = null;
      paintMain();
    }
    await reloadList();
  } catch (e) {
    toast(errText(e), "error");
  }
}

async function exportHtml(id: string) {
  try {
    const a = cur?.id === id ? cur : await api.artifactGet(id);
    const path = await saveDialog({ defaultPath: `${a.name}.html`, filters: [{ name: "HTML", extensions: ["html", "htm"] }] });
    if (!path) return;
    await api.fileWrite(path, a.html);
    toast("HTML 파일로 저장했습니다.", "ok");
  } catch (e) {
    toast(errText(e), "error");
  }
}

async function importHtml() {
  const path = await openDialog({ multiple: false, filters: [{ name: "HTML", extensions: ["html", "htm"] }] });
  if (!path || Array.isArray(path)) return;
  try {
    const html = await api.fileRead(path as string);
    const title = /<title[^>]*>([^<]*)<\/title>/i.exec(html)?.[1]?.trim();
    const file = String(path).split(/[\\/]/).pop()?.replace(/\.html?$/i, "") || "가져온 페이지";
    const a = await api.artifactSave({ id: "", name: title || file, folder: "", description: `가져옴: ${file}`, html, updatedAt: 0, updatedBy: "" }, "import");
    await reloadList();
    await openArtifact(a.id, !dirty());
  } catch (e) {
    toast(errText(e), "error");
  }
}

function infoDialog() {
  if (!cur) return;
  const a = cur;
  const name = h("input", { class: "input", value: a.name });
  const folder = h("input", { class: "input", value: a.folder, list: "art-folders", placeholder: "예: 게임/퍼즐 (비우면 맨 위)" });
  const desc = h("textarea", { class: "input", rows: 3 });
  desc.value = a.description;
  const folders = [...new Set(list.map((x) => x.folder).filter(Boolean))];
  const m = modal(
    "아티팩트 정보",
    h(
      "div",
      { class: "rpt-info" },
      h("label", { class: "field" }, h("span", null, "이름"), name),
      h("label", { class: "field" }, h("span", null, "폴더"), folder, h("datalist", { id: "art-folders" }, folders.map((f) => h("option", { value: f })))),
      h("label", { class: "field" }, h("span", null, "설명"), desc),
    ),
    [
      btn("취소", "btn-ghost", () => m.close()),
      btn("적용", "btn-primary", () => {
        a.name = name.value;
        a.folder = folder.value;
        a.description = desc.value;
        m.close();
        paintMain();
        void save();
      }),
    ],
    { width: 460 },
  );
}

function historyDialog() {
  if (!cur) return;
  const id = cur.id;
  const body = h("div", null, h("div", { class: "muted" }, "불러오는 중…"));
  const m = modal(`이력 — ${cur.name}`, body, [btn("닫기", "btn-ghost", () => m.close())], { width: 520 });
  api.artifactVersions(id).then((vs) => {
    clear(body);
    if (!vs.length) {
      body.append(h("p", { class: "muted" }, "이전 버전이 없습니다. 저장할 때마다 이전 버전이 남습니다 (최근 20개)."));
      return;
    }
    body.append(
      h("p", { class: "muted" }, "버전을 불러오면 편집 중인 내용이 그 버전으로 바뀝니다. 저장해야 확정됩니다."),
      h(
        "table",
        { class: "rpt-hist-table" },
        h("tbody", null, vs.map((v) =>
          h(
            "tr",
            null,
            h("td", null, fmtTime(v.ts)),
            h("td", null, v.name),
            h("td", { class: "muted" }, `${(v.size / 1024).toFixed(1)}KB`),
            h(
              "td",
              null,
              h("button", {
                class: "tb-btn sm",
                onclick: async () => {
                  const old = await api.artifactVersion(id, v.ts);
                  if (!cur || cur.id !== id) return;
                  destroyEditor();
                  cur = { ...old, id, updatedAt: cur.updatedAt, updatedBy: cur.updatedBy };
                  m.close();
                  paintMain();
                  toast("이전 버전을 불러왔습니다. 저장하면 확정됩니다.", "info", 4000);
                },
              }, "불러오기"),
            ),
          ),
        )),
      ),
    );
  });
}

function deletedDialog() {
  const body = h("div", null, h("div", { class: "muted" }, "불러오는 중…"));
  const m = modal("삭제한 아티팩트", body, [btn("닫기", "btn-ghost", () => m.close())], { width: 480 });
  api.artifactDeleted().then((vs) => {
    clear(body);
    if (!vs.length) {
      body.append(h("p", { class: "muted" }, "삭제한 아티팩트가 없습니다."));
      return;
    }
    body.append(
      h(
        "table",
        { class: "rpt-hist-table" },
        h("tbody", null, vs.map((v) => {
          const [id, name] = v.name.split("|");
          return h(
            "tr",
            null,
            h("td", null, name),
            h("td", { class: "muted" }, fmtTime(v.ts)),
            h(
              "td",
              null,
              h("button", {
                class: "tb-btn sm",
                onclick: async () => {
                  try {
                    const a = await api.artifactVersion(id, v.ts);
                    await api.artifactSave({ ...a, id }, null);
                    m.close();
                    await reloadList();
                    await openArtifact(id, !dirty());
                  } catch (e) {
                    toast(errText(e), "error");
                  }
                },
              }, "되살리기"),
            ),
          );
        })),
      ),
    );
  });
}

// ---- main area ----

function paintHead() {
  if (!headState) return;
  clear(headState);
  headState.append(
    h("button", { class: `tb-btn${dirty() ? " primary" : ""}`, disabled: !dirty(), title: `저장 (${modKey}+S)`, onclick: () => save() }, dirty() ? "저장 •" : "저장됨"),
  );
}

function setView(v: View) {
  view = v;
  localStorage.setItem("sqltree.art.view", v);
  destroyEditor();
  paintMain();
}

function paintMain() {
  clear(main);
  frame = null;
  headState = null;
  if (!cur) {
    main.append(
      h(
        "div",
        { class: "rpt-welcome" },
        icon("artifact", "ic-big"),
        h("h2", null, "아티팩트"),
        h("p", null, "HTML 하나로 된 게임·도구·데모를 저장해 두고 바로 실행합니다. 소스를 고치면서 옆에서 결과를 볼 수 있습니다."),
        h("p", { class: "muted" }, "페이지는 격리된 화면에서 실행되어 앱과 네트워크에 접근할 수 없습니다."),
        h("div", { class: "art-welcome-btns" }, h("button", { class: "tb-btn primary", onclick: () => newArtifact() }, "새 아티팩트"), h("button", { class: "tb-btn", onclick: () => importHtml() }, "HTML 파일 가져오기")),
      ),
    );
    return;
  }
  const a = cur;
  const seg = h(
    "div",
    { class: "seg" },
    (["run", "split", "source"] as View[]).map((v) =>
      h("button", { class: `seg-btn${view === v ? " on" : ""}`, onclick: () => setView(v) }, v === "run" ? "실행" : v === "split" ? "나란히" : "소스"),
    ),
  );
  headState = h("div", { class: "rpt-head-state" });
  const auto = h("input", { type: "checkbox", checked: autoRun });
  auto.addEventListener("change", () => {
    autoRun = auto.checked;
    localStorage.setItem("sqltree.art.auto", autoRun ? "1" : "0");
  });
  main.append(
    h(
      "div",
      { class: "rpt-head" },
      h("div", { class: "rpt-title" }, h("b", null, a.name), h("small", { class: "muted" }, [a.folder, a.description].filter(Boolean).join(" · ") || "설명 없음")),
      seg,
      view !== "source" ? h("button", { class: "tb-btn run", title: `다시 실행 (${modKey}+Enter)`, onclick: () => run() }, h("span", null, icon("play"), "실행")) : null,
      view === "split" ? h("label", { class: "rpt-fresh", title: "소스를 고치고 잠시 멈추면 자동으로 다시 실행합니다" }, auto, "자동 실행") : null,
      h("div", { class: "grow" }),
      headState,
      h(
        "button",
        {
          class: "tb-btn",
          onclick: (e: MouseEvent) => {
            const r = (e.currentTarget as HTMLElement).getBoundingClientRect();
            showMenu(r.left, r.bottom + 2, [
              { label: "브라우저에서 열기", action: () => api.reportOpenBrowser(artifactPage(a.html, a.name), a.name).then(() => toast("브라우저에서 열었습니다.", "ok")).catch((e) => toast(errText(e), "error")) },
              { label: "HTML 파일로 저장…", action: () => exportHtml(a.id) },
            ]);
          },
        },
        "내보내기 ▾",
      ),
      h(
        "button",
        {
          class: "icon-btn",
          title: "더 보기",
          onclick: (e: MouseEvent) => {
            const b = (e.currentTarget as HTMLElement).getBoundingClientRect();
            showMenu(b.left - 160, b.bottom + 2, [
              { label: "정보 편집 (이름·폴더·설명)…", action: () => infoDialog() },
              { label: "이력 (이전 버전)…", action: () => historyDialog() },
              { label: "복제", action: () => duplicate(a.id) },
              { sep: true, label: "" },
              { label: "삭제…", danger: true, action: () => remove(a.id) },
            ]);
          },
        },
        icon("more"),
      ),
    ),
  );
  paintHead();
  const body = h("div", { class: "art-body" });
  main.append(body);
  const code = h("div", { class: "rpt-code art-code" });
  const mountEditor = () => {
    editor = codeEditor(code, a.html, "html", {
      onChange: (t) => {
        if (!cur) return;
        cur.html = t;
        paintHead();
        autoRunSoon();
      },
      run: () => run(),
      save: () => save(),
    });
  };
  if (view === "source") {
    body.append(code);
    mountEditor();
  } else if (view === "run") {
    body.append(h("div", { class: "art-frame-wrap" }, newFrame()));
    run();
  } else {
    const left = h("div", { class: "art-left" }, code);
    const grip = h("div", { class: "split-x" });
    const right = h("div", { class: "art-frame-wrap" }, newFrame());
    const apply = () => (left.style.flex = `0 0 ${Math.round(splitW * 1000) / 10}%`);
    apply();
    dragSplit(
      grip,
      "x",
      (d) => {
        splitW = Math.max(0.2, Math.min(0.8, splitW + d / (body.clientWidth || 1)));
        apply();
      },
      () => localStorage.setItem("sqltree.art.splitW", String(splitW)),
    );
    body.append(left, grip, right);
    mountEditor();
    run();
  }
}

// ---- mode / init ----

export function artifactsVisible() {
  return currentMode() === "artifact";
}

export function showArtifacts(on?: boolean) {
  if (on === undefined) setMode("artifact", true);
  else setMode(on ? "artifact" : "sql");
}

export function initArtifacts(container: HTMLElement) {
  side = h("aside", { class: "rpt-side" });
  main = h("section", { class: "rpt-main" });
  const grip = h("div", { class: "split-x" });
  side.style.width = `${Number(localStorage.getItem("sqltree.art.side")) || 240}px`;
  dragSplit(
    grip,
    "x",
    (d) => (side.style.width = `${Math.max(160, Math.min(480, side.offsetWidth + d))}px`),
    () => localStorage.setItem("sqltree.art.side", String(side.offsetWidth)),
  );
  root = h("div", { class: "rpt body art" }, side, grip, main);
  container.append(root);
  registerMode("artifact", root, () => {
    void reloadList();
    if (!cur) paintMain();
  });
  paintMain();
  document.addEventListener("keydown", (e) => {
    if (!artifactsVisible() || !cur) return;
    const mod = e.metaKey || e.ctrlKey;
    if (mod && e.key.toLowerCase() === "s") {
      e.preventDefault();
      void save();
    } else if (mod && e.key === "Enter" && !(e.target as HTMLElement).closest?.(".cm-editor")) {
      e.preventDefault();
      run();
    }
  });
  listen<{ id: string; by: string }>("artifact-changed", () => {
    if (artifactsVisible()) void reloadList();
  });
}
