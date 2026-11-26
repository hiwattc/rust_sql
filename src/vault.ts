// Password vault: saved connection passwords are encrypted with a master password.
// Dialogs to set / unlock / change / reset it, and the 보안 settings section.
import { api, type VaultStatus } from "./ipc";
import { btn, confirmSimple, modal } from "./dialogs";
import { state } from "./state";
import { errText, h, toast } from "./util";

const MIN_LEN = 8;

const pwInput = (placeholder = "") => h("input", { class: "input", type: "password", autocomplete: "off", placeholder });
const field = (label: string, el: HTMLElement, hint?: string) => h("label", { class: "field" }, h("span", null, label), el, hint ? h("small", { class: "muted" }, hint) : null);

/** A small form dialog: `submit` returns an error message to show, or null when done. */
/** `extra` builds footer buttons that may end the dialog themselves. */
function formDialog(
  title: string,
  body: HTMLElement[],
  okLabel: string,
  submit: (status: HTMLElement) => Promise<string | null>,
  extra: ((done: (v: boolean) => void) => Node)[] = [],
): Promise<boolean> {
  return new Promise((resolve) => {
    const status = h("div", { class: "test-status" });
    const ok = btn(okLabel, "btn-primary", () => go());
    const m = modal(title, h("div", { class: "form" }, ...body, status), [...extra.map((f) => f(done)), h("div", { class: "grow" }), btn("취소", "btn-ghost", () => done(false)), ok], {
      width: 440,
      onCancel: () => done(false),
    });
    m.el.addEventListener("keydown", (e) => {
      if (e.key === "Enter" && (e.target as HTMLElement).tagName === "INPUT") go();
    });
    let settled = false;
    let busy = false;
    async function go() {
      if (busy) return;
      busy = true;
      ok.disabled = true;
      status.className = "test-status busy";
      status.textContent = "확인 중…";
      try {
        const err = await submit(status);
        if (err) {
          status.className = "test-status err";
          status.textContent = err;
        } else done(true);
      } catch (e) {
        status.className = "test-status err";
        status.textContent = errText(e);
      } finally {
        busy = false;
        ok.disabled = false;
      }
    }
    function done(v: boolean) {
      if (settled) return;
      settled = true;
      m.close();
      resolve(v);
    }
    setTimeout(() => (m.el.querySelector("input") as HTMLInputElement | null)?.focus(), 30);
  });
}

/** First time: set the master password (optionally importing old OS credential store entries). */
export function createVaultDialog(): Promise<boolean> {
  const a = pwInput(`${MIN_LEN}자 이상`);
  const b = pwInput();
  const legacy = state.conns.filter((c) => c.savePassword).length;
  const imp = h("input", { type: "checkbox", checked: legacy > 0 });
  const body = [
    h(
      "div",
      { class: "muted small" },
      "저장하는 DB 비밀번호를 이 마스터 비밀번호로 암호화해 sqltree 설정 폴더에 보관합니다. 앱을 시작할 때 한 번 입력하면 됩니다. ",
      h("b", null, "마스터 비밀번호를 잊으면 저장된 비밀번호는 복구할 수 없습니다."),
    ),
    field("마스터 비밀번호", a),
    field("한 번 더", b),
    legacy > 0 ? h("label", { class: "check" }, imp, ` 이전에 OS 자격 증명 저장소(키체인)에 저장한 비밀번호 가져오기 (${legacy}개 연결 · 연결마다 확인 창이 뜰 수 있음)`) : h("span"),
  ];
  return formDialog("마스터 비밀번호 설정", body, "설정", async (status) => {
    if (a.value.length < MIN_LEN) return `마스터 비밀번호는 ${MIN_LEN}자 이상이어야 합니다.`;
    if (a.value !== b.value) return "두 비밀번호가 다릅니다.";
    if (imp.checked && legacy > 0) status.textContent = "설정하고 키체인에서 가져오는 중… (확인 창이 뜨면 허용하세요)";
    const n = await api.vaultCreate(a.value, imp.checked && legacy > 0);
    toast(n > 0 ? `마스터 비밀번호를 설정했습니다. 키체인에서 비밀번호 ${n}개를 가져왔습니다.` : "마스터 비밀번호를 설정했습니다.", "ok", 5000);
    return null;
  });
}

/** Unlocks the vault. "잊어버렸어요" resets it and goes on to set a new master password. */
export async function unlockVaultDialog(reason?: string): Promise<boolean> {
  const pw = pwInput();
  let wasReset = false;
  const forgot = (done: (v: boolean) => void) =>
    btn("잊어버렸어요", "btn-ghost btn-sm", async () => {
      const ok = await confirmSimple(
        "비밀번호 저장소 초기화",
        "저장된 DB 비밀번호를 모두 지우고 마스터 비밀번호를 새로 설정합니다.\n각 연결의 비밀번호는 다음에 열 때 다시 입력해야 합니다.",
        "초기화",
        true,
      );
      if (!ok) return;
      try {
        await api.vaultReset();
        wasReset = true;
        done(false);
      } catch (e) {
        toast(errText(e), "error");
      }
    });
  const body = [h("div", { class: "muted small" }, reason ?? "저장된 DB 비밀번호를 쓰려면 마스터 비밀번호를 입력하세요."), field("마스터 비밀번호", pw)];
  const ok = await formDialog(
    "비밀번호 저장소 잠금 해제",
    body,
    "잠금 해제",
    async () => {
      await api.vaultUnlock(pw.value);
      return null;
    },
    [forgot],
  );
  if (wasReset) {
    toast("비밀번호 저장소를 초기화했습니다.", "ok");
    return createVaultDialog();
  }
  return ok;
}

export function changeMasterDialog(): Promise<boolean> {
  const old = pwInput();
  const a = pwInput(`${MIN_LEN}자 이상`);
  const b = pwInput();
  return formDialog("마스터 비밀번호 변경", [field("현재 마스터 비밀번호", old), field("새 마스터 비밀번호", a), field("한 번 더", b)], "변경", async () => {
    if (a.value.length < MIN_LEN) return `마스터 비밀번호는 ${MIN_LEN}자 이상이어야 합니다.`;
    if (a.value !== b.value) return "두 비밀번호가 다릅니다.";
    await api.vaultChange(old.value, a.value);
    toast("마스터 비밀번호를 바꿨습니다.", "ok");
    return null;
  });
}

/** Before saving a password: sets up or unlocks the vault. False when the user backed out. */
export async function ensureVault(): Promise<boolean> {
  const s = await api.vaultStatus();
  if (s.unlocked) return true;
  return s.exists ? unlockVaultDialog("비밀번호를 저장하려면 마스터 비밀번호를 입력하세요.") : createVaultDialog();
}

/** At startup: ask once to unlock when passwords are saved. */
export async function bootUnlock() {
  const s = await api.vaultStatus();
  if (s.exists && !s.unlocked && s.count > 0) await unlockVaultDialog();
}

/** The 보안 tab of the settings dialog. */
export function vaultSection(): HTMLElement {
  const box = h("div", { class: "form" });
  const paint = async () => {
    let s: VaultStatus;
    try {
      s = await api.vaultStatus();
    } catch (e) {
      box.replaceChildren(h("div", { class: "err-text" }, errText(e)));
      return;
    }
    const again = (p: Promise<unknown>) => p.then(paint);
    const state_ = !s.exists ? "설정 안 됨" : s.unlocked ? `잠금 해제됨 · 저장된 비밀번호 ${s.count}개` : `잠김 · 저장된 비밀번호 ${s.count}개`;
    box.replaceChildren(
      h(
        "div",
        { class: "info-box" },
        h("b", null, "DB 비밀번호 저장"),
        h(
          "ul",
          null,
          h("li", null, "‘비밀번호 저장’을 켠 연결의 비밀번호는 마스터 비밀번호로 암호화(AES-256-GCM)해 설정 폴더의 vault.json에 보관합니다."),
          h("li", null, "마스터 비밀번호는 어디에도 저장하지 않습니다. 앱을 시작할 때 한 번 입력하면 앱을 닫을 때까지 유지됩니다."),
          h("li", null, "잊으면 복구할 수 없습니다. 초기화한 뒤 각 연결의 비밀번호를 다시 입력하세요."),
        ),
      ),
      h("div", { class: "row" }, h("span", null, "상태: "), h("b", { class: s.unlocked ? "ok-text" : "" }, state_)),
      h(
        "div",
        { class: "row" },
        !s.exists ? btn("마스터 비밀번호 설정", "btn-primary btn-sm", () => again(createVaultDialog())) : null,
        s.exists && !s.unlocked ? btn("잠금 해제", "btn-primary btn-sm", () => again(unlockVaultDialog())) : null,
        s.exists && s.unlocked ? btn("지금 잠그기", "btn-ghost btn-sm", () => again(api.vaultLock())) : null,
        s.exists ? btn("마스터 비밀번호 변경", "btn-ghost btn-sm", () => again(changeMasterDialog())) : null,
        s.exists
          ? btn("초기화", "btn-ghost btn-sm", async () => {
              const ok = await confirmSimple("비밀번호 저장소 초기화", "저장된 DB 비밀번호를 모두 지웁니다. 되돌릴 수 없습니다.", "초기화", true);
              if (ok) await again(api.vaultReset().then(() => toast("비밀번호 저장소를 초기화했습니다.", "ok")));
            })
          : null,
      ),
      h("div", { class: "muted small" }, "지금 잠그기: 이미 열린 연결은 계속 쓸 수 있고, 새로 여는 연결과 AI(MCP) 연결은 다시 잠금을 해제해야 저장된 비밀번호를 씁니다."),
    );
  };
  paint();
  return box;
}
