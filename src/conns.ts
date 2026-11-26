// Opening connections (password prompt) and the per-connection completion schema.
import { api, schemaMode, type ConnConfig, type MetaTable, type OpenInfo } from "./ipc";
import { promptPassword } from "./dialogs";
import { ensureVault, unlockVaultDialog } from "./vault";
import { clearOpen, conn, emit, setOpen, state } from "./state";
import { errText, toast } from "./util";
import type { SchemaSpec } from "./editor";

const opening = new Map<string, Promise<OpenInfo | null>>();
const completion = new Map<string, { spec: SchemaSpec; def?: string }>();

/** Opens the connection if needed (asking for the password). Null when cancelled/failed. */
export function ensureOpen(id: string): Promise<OpenInfo | null> {
  const o = state.open.get(id);
  if (o) return Promise.resolve(o);
  const p = opening.get(id);
  if (p) return p;
  const run = (async () => {
    const c = conn(id);
    if (!c) return null;
    emit("connecting", id);
    try {
      let r = await api.connOpen(id, null, null);
      // Saved password behind a locked vault: unlock instead of typing the DB password.
      if (r.needPassword && c.savePassword) {
        const v = await api.vaultStatus();
        if (v.exists && !v.unlocked && v.count > 0 && (await unlockVaultDialog(`'${c.name}' 연결의 저장된 비밀번호를 쓰려면 마스터 비밀번호를 입력하세요.`))) {
          r = await api.connOpen(id, null, null);
        }
      }
      if (r.needPassword) {
        const pw = await promptPassword(c);
        if (!pw) return null;
        const save = pw.save && (await ensureVault());
        r = await api.connOpen(id, pw.password, save);
      }
      if (!r.open) return null;
      setOpen(r.open);
      toast(`${c.name} 연결됨 · ${r.open.info.product ?? ""} ${r.open.info.version ?? ""}`, "ok", 2500);
      loadCompletion(c, r.open).catch(() => {});
      return r.open;
    } catch (e) {
      toast(errText(e), "error", 8000);
      return null;
    } finally {
      emit("connecting-done", id);
    }
  })();
  opening.set(id, run);
  run.finally(() => opening.delete(id));
  return run;
}

export async function closeConn(id: string) {
  await api.connClose(id).catch(() => {});
  clearOpen(id);
}

/** Default catalog/schema of an open connection. */
export function defaultScope(c: ConnConfig, o: OpenInfo | undefined): { catalog: string; schema: string } {
  if (schemaMode(c.kind) === "catalog") return { catalog: o?.info.catalog ?? c.database, schema: "" };
  let schema = o?.info.schema ?? "";
  if (!schema && (c.kind === "oracle" || c.kind === "tibero")) schema = c.user.toUpperCase();
  if (!schema && c.kind === "postgresql") schema = "public";
  if (!schema && c.kind === "mssql") schema = "dbo";
  return { catalog: "", schema };
}

async function loadCompletion(c: ConnConfig, o: OpenInfo) {
  const { catalog, schema } = defaultScope(c, o);
  const tables = await api.meta<MetaTable[]>(c.id, "meta_tables", { catalog, schema, types: ["TABLE", "VIEW", "BASE TABLE", "SYNONYM"] });
  const spec: SchemaSpec = {};
  for (const t of tables.slice(0, 5000)) spec[t.name] = [];
  completion.set(c.id, { spec, def: undefined });
  emit("completion", c.id);
}

export function addColumns(connId: string, table: string, cols: string[]) {
  const cur = completion.get(connId) ?? { spec: {} };
  cur.spec[table] = cols;
  completion.set(connId, cur);
  emit("completion", connId);
}

export function completionFor(connId: string | null): { spec: SchemaSpec; def?: string } {
  return (connId && completion.get(connId)) || { spec: {} };
}

/** Quotes an identifier only when the dialect needs it. */
export function ident(kind: string, name: string): string {
  const plain = /^[A-Za-z_][A-Za-z0-9_$#]*$/.test(name);
  switch (kind) {
    case "mysql":
    case "mariadb":
      return plain ? name : "`" + name.replace(/`/g, "``") + "`";
    case "mssql":
      return plain ? name : `[${name.replace(/]/g, "]]")}]`;
    case "oracle":
    case "tibero":
      return plain && name === name.toUpperCase() ? name : `"${name.replace(/"/g, '""')}"`;
    case "postgresql":
      return plain && name === name.toLowerCase() ? name : `"${name.replace(/"/g, '""')}"`;
    default:
      return plain ? name : `"${name.replace(/"/g, '""')}"`;
  }
}

export function qualified(c: ConnConfig, scope: string, table: string) {
  const o = state.open.get(c.id);
  const d = defaultScope(c, o);
  const cur = schemaMode(c.kind) === "catalog" ? d.catalog : d.schema;
  const t = ident(c.kind, table);
  return scope && scope !== cur ? `${ident(c.kind, scope)}.${t}` : t;
}

export function selectTop(c: ConnConfig, scope: string, table: string, n = 100, cols = "*") {
  const q = qualified(c, scope, table);
  switch (c.kind) {
    case "mssql":
      return `SELECT TOP ${n} ${cols} FROM ${q}`;
    case "oracle":
    case "tibero":
      return `SELECT ${cols} FROM ${q} WHERE ROWNUM <= ${n}`;
    default:
      return `SELECT ${cols} FROM ${q} LIMIT ${n}`;
  }
}
