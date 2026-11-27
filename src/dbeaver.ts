// DBeaver connection settings: import (data-sources.json + credentials-config.json beside it,
// or a .dbp project export archive)
// and export (a data-sources-sqltree.json DBeaver picks up next to its own files).
import { open as openDialog, save as saveDialog } from "@tauri-apps/plugin-dialog";
import { api, KIND_LABEL, type Kind } from "./ipc";
import { btn, envBadge, modal } from "./dialogs";
import { reloadConns, state } from "./state";
import { ensureVault } from "./vault";
import { errText, h, toast } from "./util";

export interface DbeaverItem {
  sourceId: string;
  name: string;
  kind: Kind;
  host: string;
  port: number;
  database: string;
  user: string;
  url: string;
  env: string;
  folder: string;
  hasPassword: boolean;
  duplicate: boolean;
}

const target = (c: { url: string; host: string; port: number; database: string }) => c.url || `${c.host}:${c.port}${c.database ? "/" + c.database : ""}`;

/** A checkbox list with a select-all toggle. */
function checkList<T>(items: T[], checked: (t: T) => boolean, row: (t: T) => Node[]) {
  const boxes = items.map((t) => h("input", { type: "checkbox", checked: checked(t) }));
  const all = h("input", { type: "checkbox" });
  const sync = () => {
    const n = boxes.filter((b) => b.checked).length;
    all.checked = n === boxes.length && n > 0;
    all.indeterminate = n > 0 && n < boxes.length;
  };
  all.addEventListener("change", () => {
    boxes.forEach((b) => (b.checked = all.checked));
    sync();
  });
  boxes.forEach((b) => b.addEventListener("change", sync));
  sync();
  const el = h(
    "div",
    { class: "dbv-list" },
    h("label", { class: "dbv-row dbv-head" }, all, h("span", null, `전체 (${items.length})`)),
    ...items.map((t, i) => h("label", { class: "dbv-row" }, boxes[i], ...row(t))),
  );
  return { el, selected: () => items.filter((_, i) => boxes[i].checked) };
}

export async function importDbeaver() {
  const dir = await api.dbeaverDefaultDir().catch(() => null);
  const path = await openDialog({
    title: "DBeaver 설정 파일 선택 (data-sources.json 또는 프로젝트 내보내기 .dbp)",
    defaultPath: dir ? `${dir}/data-sources.json` : undefined,
    filters: [
      { name: "DBeaver 설정 (data-sources.json, .dbp)", extensions: ["json", "dbp"] },
      { name: "모든 파일", extensions: ["*"] },
    ],
  });
  if (!path || Array.isArray(path)) return;
  let preview: { items: DbeaverItem[]; skipped: number };
  try {
    preview = await api.dbeaverPreview(path);
  } catch (e) {
    toast(errText(e), "error", 7000);
    return;
  }
  if (!preview.items.length) {
    toast(`가져올 연결이 없습니다${preview.skipped ? ` (지원하지 않는 DB ${preview.skipped}개 제외)` : ""}.`, "warn", 6000);
    return;
  }
  const list = checkList(
    preview.items,
    (t) => !t.duplicate,
    (t) => [
      envBadge(t.env),
      h("b", { class: "dbv-name" }, t.name),
      h("span", { class: "muted" }, KIND_LABEL[t.kind] ?? t.kind),
      h("span", { class: "dbv-target", title: target(t) }, `${t.user ? t.user + "@" : ""}${target(t)}`),
      t.folder ? h("span", { class: "muted small" }, t.folder) : null,
      h("div", { class: "grow" }),
      t.hasPassword ? h("span", { class: "dbv-tag" }, "비밀번호") : null,
      t.duplicate ? h("span", { class: "dbv-tag warn" }, "이미 있음") : null,
    ].filter((x): x is HTMLElement => !!x),
  );
  const anyPw = preview.items.some((t) => t.hasPassword);
  const withPw = h("input", { type: "checkbox", checked: anyPw });
  const status = h("div", { class: "test-status" });
  const body = h(
    "div",
    { class: "form" },
    h("div", { class: "muted small" }, path),
    list.el,
    preview.skipped ? h("div", { class: "muted small" }, `지원하지 않는 DB 연결 ${preview.skipped}개는 제외했습니다.`) : null,
    anyPw ? h("label", { class: "check" }, withPw, " DBeaver에 저장된 비밀번호도 가져오기 (마스터 비밀번호로 암호화해 저장)") : null,
    status,
  );
  const go = btn("가져오기", "btn-primary", async () => {
    const pick = list.selected();
    if (!pick.length) {
      status.className = "test-status err";
      status.textContent = "가져올 연결을 고르세요.";
      return;
    }
    const pw = withPw.checked && pick.some((t) => t.hasPassword);
    if (pw && !(await ensureVault())) return;
    go.disabled = true;
    try {
      const r = await api.dbeaverImport(
        path,
        pick.map((t) => t.sourceId),
        pw,
      );
      await reloadConns();
      toast(`DBeaver 연결 ${r.imported}개를 가져왔습니다${r.passwords ? ` (비밀번호 ${r.passwords}개 저장)` : ""}.`, "ok", 5000);
      m.close();
    } catch (e) {
      status.className = "test-status err";
      status.textContent = errText(e);
    } finally {
      go.disabled = false;
    }
  });
  const m = modal("DBeaver 연결 가져오기", body, [btn("취소", "btn-ghost", () => m.close()), go], { width: 760 });
}

export async function exportDbeaver() {
  if (!state.conns.length) {
    toast("내보낼 연결이 없습니다.", "warn");
    return;
  }
  const list = checkList(
    state.conns,
    () => true,
    (c) => [
      envBadge(c.env),
      h("b", { class: "dbv-name" }, c.name),
      h("span", { class: "muted" }, KIND_LABEL[c.kind] ?? c.kind),
      h("span", { class: "dbv-target", title: target(c) }, `${c.user ? c.user + "@" : ""}${target(c)}`),
      c.folder ? h("span", { class: "muted small" }, c.folder) : h("span"),
    ],
  );
  const status = h("div", { class: "test-status" });
  const body = h(
    "div",
    { class: "form" },
    h(
      "div",
      { class: "info-box small" },
      "data-sources-sqltree.json 하나로 저장합니다. DBeaver를 끈 뒤 이 파일을 워크스페이스의 .dbeaver 폴더(예: DBeaverData/workspace6/General/.dbeaver)에 넣으면 기존 연결은 그대로 두고 추가됩니다. ",
      h("b", null, "비밀번호는 내보내지 않습니다."),
    ),
    list.el,
    status,
  );
  const go = btn("내보내기", "btn-primary", async () => {
    const pick = list.selected();
    if (!pick.length) {
      status.className = "test-status err";
      status.textContent = "내보낼 연결을 고르세요.";
      return;
    }
    const dir = await api.dbeaverDefaultDir().catch(() => null);
    const path = await saveDialog({
      title: "DBeaver 연결 내보내기",
      defaultPath: dir ? `${dir}/data-sources-sqltree.json` : "data-sources-sqltree.json",
      filters: [{ name: "DBeaver data-sources", extensions: ["json"] }],
    });
    if (!path) return;
    try {
      const n = await api.dbeaverExport(
        path,
        pick.map((c) => c.id),
      );
      toast(`연결 ${n}개를 내보냈습니다: ${path}`, "ok", 6000);
      m.close();
    } catch (e) {
      status.className = "test-status err";
      status.textContent = errText(e);
    }
  });
  const m = modal("DBeaver로 연결 내보내기", body, [btn("취소", "btn-ghost", () => m.close()), go], { width: 760 });
}
