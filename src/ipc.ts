// Typed wrappers around the Rust commands.
import { invoke } from "@tauri-apps/api/core";

export type Kind = "mysql" | "mariadb" | "postgresql" | "mssql" | "oracle" | "tibero";
export type Env = "local" | "dev" | "qa" | "prd";
export type Risk = "read" | "write" | "ddl" | "danger";

export interface ConnConfig {
  id: string;
  name: string;
  kind: Kind;
  host: string;
  port: number;
  database: string;
  user: string;
  url: string;
  oracleSid: boolean;
  props: Record<string, string>;
  env: Env;
  readOnly: boolean;
  autoCommit: boolean;
  folder: string;
  color: string;
  savePassword: boolean;
  initSql: string;
  mcpAllowed: boolean;
  favorite: boolean;
}

export interface Settings {
  theme: string;
  uiFontSize: number;
  editorFontSize: number;
  maxRows: number;
  queryTimeoutSec: number;
  confirmWrite: "prod" | "always" | "never";
  confirmDdl: boolean;
  stopOnError: boolean;
  javaPath: string;
  mcpEnabled: boolean;
  mcpPort: number;
  mcpAutoRead: boolean;
  mcpBlockDangerProd: boolean;
  mcpMaxRows: number;
}

export interface DriverStatus {
  kind: Kind;
  label: string;
  className: string;
  defaultPort: number;
  schemaMode: "catalog" | "schema";
  maven: string[];
  note: string;
  databaseLabel: string;
  jars: string[];
  folder: string;
}

export interface Statement {
  from: number;
  to: number;
  sql: string;
  risk: Risk;
  verb: string;
  reasons: string[];
}

export interface Column {
  name: string;
  typeName: string;
  numeric: boolean;
  table?: string | null;
}

export interface RowsResult {
  type: "rows";
  columns: Column[];
  rows: (string | null)[][];
  hasMore: boolean;
}
export interface CountResult {
  type: "count";
  count: number;
}
export type Result = RowsResult | CountResult;

export interface ExecItem {
  index: number;
  from: number;
  to: number;
  sql: string;
  verb: string;
  risk: Risk;
  ok: boolean;
  error: string | null;
  results: Result[];
  warnings: string[];
  /** In the bridge: running the statement plus reading its rows. */
  elapsedMs: number;
  /** Part of elapsedMs spent reading rows. */
  readMs?: number;
  /** Bridge round trip seen from the Rust side (elapsedMs plus passing the rows over). */
  bridgeMs?: number;
}

export interface PlanNode {
  depth: number;
  op: string;
  object: string;
  detail: string;
  rows: number | null;
  cost: number | null;
  actualRows: number | null;
  loops: number | null;
  actualMs: number | null;
  flag: string;
}
export interface Advice {
  level: "high" | "mid" | "low" | "ok";
  title: string;
  detail: string;
  fix: string | null;
  node: number | null;
}
export interface Plan {
  kind: string;
  actual: boolean;
  sql: string;
  nodes: PlanNode[];
  raw: string;
  advice: Advice[];
  notes: string[];
  totalCost: number | null;
  totalMs: number | null;
  elapsedMs: number;
}

export interface MonitorSection {
  id: "sessions" | "transactions" | "waits" | "locks";
  title: string;
  columns: string[];
  rows: unknown[][];
  error: string | null;
  hint: string | null;
  sessionCol: string | null;
  /** Not read this time (held locks: only while their tab is shown). */
  skipped: boolean;
}
export interface MonitorSnapshot {
  kind: string;
  sections: MonitorSection[];
  summary: { sessions: number; active: number; transactions: number; oldestTxSec: number | null; waits: number; locks: number | null };
  elapsedMs: number;
  actions: ("kill" | "cancel")[];
}

export type Decision = { kind: "allow" } | { kind: "confirm"; strong: boolean } | { kind: "block"; reason: string };

export type Outcome =
  | { status: "needsConfirm"; checked: { statement: Statement; decision: Decision }[]; strong: boolean; connName: string; env: Env }
  | { status: "blocked"; reason: string; statement: Statement }
  | { status: "done"; items: ExecItem[]; autoCommit: boolean; txPending: boolean; cancelled: boolean };

export interface OpenInfo {
  key: string;
  connId: string;
  info: { product?: string; version?: string; driver?: string; user?: string; catalog?: string | null; schema?: string | null; autoCommit?: boolean };
  autoCommit: boolean;
  txPending: boolean;
}

export interface HistoryEntry {
  ts: number;
  connId: string;
  connName: string;
  sql: string;
  ok: boolean;
  rows: number;
  ms: number;
  source: string;
  error: string | null;
  risk: string;
}

export interface MetaColumn {
  name: string;
  typeName: string;
  size: number | null;
  decimals: number | null;
  nullable: boolean;
  default: string | null;
  remarks: string | null;
  position: number;
  autoIncrement: boolean;
  pk: number | null;
}

export interface MetaTable {
  name: string;
  type: string;
  remarks: string | null;
}

export interface VaultStatus {
  exists: boolean;
  unlocked: boolean;
  count: number;
}

export const api = {
  appInfo: () => invoke<{ name: string; version: string; os: string; configDir: string }>("app_info"),
  settingsGet: () => invoke<Settings>("settings_get"),
  settingsSave: (settings: Settings) => invoke<void>("settings_save", { settings }),
  driversList: () => invoke<DriverStatus[]>("drivers_list"),
  driverDownload: (kind: string) => invoke<string[]>("driver_download", { kind }),
  driverImport: (kind: string, path: string) => invoke<string>("driver_import", { kind, path }),
  driverRemove: (path: string) => invoke<void>("driver_remove", { path }),
  driverCheck: (kind: string) => invoke<string>("driver_check", { kind }),
  bridgeStatus: () => invoke<{ java: string | null; version: string | null; error: string | null; running: boolean }>("bridge_status"),
  bridgeRestart: () => invoke<void>("bridge_restart"),
  dbeaverDefaultDir: () => invoke<string | null>("dbeaver_default_dir"),
  dbeaverPreview: (path: string) => invoke<{ items: import("./dbeaver").DbeaverItem[]; skipped: number }>("dbeaver_preview", { path }),
  dbeaverImport: (path: string, ids: string[], withPasswords: boolean) => invoke<{ imported: number; passwords: number }>("dbeaver_import", { path, ids, withPasswords }),
  dbeaverExport: (path: string, ids: string[]) => invoke<number>("dbeaver_export", { path, ids }),
  mcpCancel: (connId: string) => invoke<boolean>("mcp_cancel", { connId }),
  vaultStatus: () => invoke<VaultStatus>("vault_status"),
  vaultCreate: (master: string, importLegacy: boolean) => invoke<number>("vault_create", { master, import: importLegacy }),
  vaultUnlock: (master: string) => invoke<void>("vault_unlock", { master }),
  vaultLock: () => invoke<void>("vault_lock"),
  vaultChange: (old: string, next: string) => invoke<void>("vault_change", { old, new: next }),
  vaultReset: () => invoke<void>("vault_reset"),
  connList: () => invoke<ConnConfig[]>("conn_list"),
  folderList: () => invoke<string[]>("folder_list"),
  folderCreate: (path: string) => invoke<string>("folder_create", { path }),
  folderRename: (from: string, to: string) => invoke<string>("folder_rename", { from, to }),
  folderDelete: (path: string) => invoke<void>("folder_delete", { path }),
  connMove: (ids: string[], folder: string) => invoke<void>("conn_move", { ids, folder }),
  connFavorite: (id: string, favorite: boolean) => invoke<void>("conn_favorite", { id, favorite }),
  connSave: (config: ConnConfig, password: string | null) => invoke<ConnConfig>("conn_save", { config, password }),
  connDelete: (id: string) => invoke<void>("conn_delete", { id }),
  connReorder: (ids: string[]) => invoke<void>("conn_reorder", { ids }),
  connTest: (config: ConnConfig, password: string | null) => invoke<OpenInfo["info"]>("conn_test", { config, password }),
  connOpen: (id: string, password: string | null, savePassword: boolean | null) =>
    invoke<{ needPassword: boolean; open: OpenInfo | null }>("conn_open", { id, password, savePassword }),
  connClose: (id: string) => invoke<void>("conn_close", { id }),
  connOpenList: () => invoke<OpenInfo[]>("conn_open_list"),
  sqlAnalyze: (kind: string, sql: string) => invoke<Statement[]>("sql_analyze", { kind, sql }),
  sqlExecute: (id: string, sql: string, confirmed: boolean, maxRows: number | null) => invoke<Outcome>("sql_execute", { id, sql, confirmed, maxRows }),
  sqlExplain: (id: string, sql: string, actual: boolean) => invoke<Plan>("sql_explain", { id, sql, actual }),
  monitorSnapshot: (id: string, withLocks: boolean) => invoke<MonitorSnapshot>("monitor_snapshot", { id, withLocks }),
  monitorKill: (id: string, session: string, mode: "kill" | "cancel", confirmed: boolean) => invoke<string>("monitor_kill", { id, session, mode, confirmed }),
  monitorClose: (id: string) => invoke<void>("monitor_close", { id }),
  sqlCancel: (id: string) => invoke<boolean>("sql_cancel", { id }),
  sqlFetch: (id: string, maxRows: number) => invoke<{ rows: (string | null)[][]; hasMore: boolean; elapsedMs: number }>("sql_fetch", { id, maxRows }),
  txSetAutoCommit: (id: string, value: boolean) => invoke<boolean>("tx_set_autocommit", { id, value }),
  txEnd: (id: string, commit: boolean) => invoke<void>("tx_end", { id, commit }),
  meta: <T>(id: string, op: string, params: Record<string, unknown> = {}) => invoke<T>("meta", { id, op, params }),
  metaDdl: (id: string, catalog: string, schema: string, table: string, view: boolean) => invoke<string>("meta_ddl", { id, catalog, schema, table, view }),
  historyList: (limit: number, connId: string | null, source: string | null, query: string | null) => invoke<HistoryEntry[]>("history_list", { limit, connId, source, query }),
  historyStats: () => invoke<{ connId: string; connName: string; count: number; lastTs: number }[]>("history_stats"),
  historyClear: (connId: string | null) => invoke<void>("history_clear", { connId }),
  fileWrite: (path: string, content: string, bom = false) => invoke<void>("file_write", { path, content, bom }),
  fileRead: (path: string) => invoke<string>("file_read", { path }),
  mcpApply: () => invoke<{ running: boolean; port: number; url: string }>("mcp_apply"),
  mcpStatus: () => invoke<{ running: boolean; port: number; url: string }>("mcp_status"),
  mcpToken: (renew: boolean) => invoke<string>("mcp_token", { renew }),
  mcpTools: () => invoke<[{ name: string; description: string; readOnly: boolean }[], string]>("mcp_tools"),
  mcpReply: (id: number, reply: { ok: boolean; text: string }) => invoke<void>("mcp_reply", { id, reply }),
  reportList: () => invoke<ReportSummary[]>("report_list"),
  reportGet: (id: string) => invoke<Report>("report_get", { id }),
  reportSave: (report: Report) => invoke<{ report: Report; warnings: string[] }>("report_save", { report }),
  reportDelete: (id: string) => invoke<void>("report_delete", { id }),
  reportVersions: (id: string) => invoke<ReportVersion[]>("report_versions", { id }),
  reportVersion: (id: string, ts: number) => invoke<Report>("report_version", { id, ts }),
  reportDeleted: () => invoke<ReportVersion[]>("report_deleted"),
  reportRun: (report: Report, values: Record<string, unknown>, only: string[] | null, maxRows: number | null = null, fresh = false) =>
    invoke<ReportRun>("report_run", { report, values, only, maxRows, fresh }),
  reportCacheClear: () => invoke<number>("report_cache_clear"),
  artifactList: () => invoke<ArtifactSummary[]>("artifact_list"),
  artifactGet: (id: string) => invoke<Artifact>("artifact_get", { id }),
  artifactSave: (artifact: Artifact, by: "import" | null) => invoke<Artifact>("artifact_save", { artifact, by }),
  artifactDelete: (id: string) => invoke<void>("artifact_delete", { id }),
  artifactVersions: (id: string) => invoke<(ReportVersion & { size: number })[]>("artifact_versions", { id }),
  artifactVersion: (id: string, ts: number) => invoke<Artifact>("artifact_version", { id, ts }),
  artifactDeleted: () => invoke<ReportVersion[]>("artifact_deleted"),
  treeGet: (kind: TreeKind) => invoke<TreeMeta>("tree_get", { kind }),
  treeFolderCreate: (kind: TreeKind, path: string) => invoke<string>("tree_folder_create", { kind, path }),
  treeFolderRename: (kind: TreeKind, path: string, name: string) => invoke<string>("tree_folder_rename", { kind, path, name }),
  treeFolderDelete: (kind: TreeKind, path: string) => invoke<void>("tree_folder_delete", { kind, path }),
  treeMoveItems: (kind: TreeKind, ids: string[], folder: string, before: string | null) => invoke<void>("tree_move_items", { kind, ids, folder, before }),
  treeMoveFolder: (kind: TreeKind, path: string, parent: string, before: string | null) => invoke<string>("tree_move_folder", { kind, path, parent, before }),
  samplesInstall: () => invoke<{ reports: number; artifacts: number }>("samples_install"),
  reportRender: (report: Report, datasets: DatasetResult[], values: Record<string, unknown>) => invoke<ReportRun>("report_render", { report, datasets, values }),
  reportOptions: (report: Report) => invoke<Record<string, { Ok?: ParamOption[]; Err?: string }>>("report_options", { report }),
  reportXlsx: (path: string, sheets: { name: string; columns: string[]; rows: unknown[][] }[]) => invoke<void>("report_xlsx", { path, sheets }),
  reportOpenBrowser: (html: string, name: string) => invoke<string>("report_open_browser", { html, name }),
};

export type TreeKind = "report" | "artifact";
export interface TreeMeta {
  folders: string[];
  order: string[];
}

export interface Artifact {
  id: string;
  name: string;
  folder: string;
  description: string;
  html: string;
  updatedAt: number;
  updatedBy: string;
}
export interface ArtifactSummary {
  id: string;
  name: string;
  folder: string;
  description: string;
  size: number;
  updatedAt: number;
  updatedBy: string;
}

export type ParamKind = "text" | "number" | "date" | "datetime" | "select" | "multi" | "bool";
export interface ParamOption {
  value: string;
  label: string;
}
export interface ReportParam {
  name: string;
  label: string;
  kind: ParamKind;
  default: string;
  required: boolean;
  options: ParamOption[];
  optionsSql: string;
  placeholder: string;
}
export interface ReportDataset {
  name: string;
  connId: string;
  sql: string;
  maxRows: number;
  /** Always query (never reuse a cached result). */
  noCache: boolean;
}
export interface Report {
  id: string;
  name: string;
  folder: string;
  description: string;
  connId: string;
  params: ReportParam[];
  datasets: ReportDataset[];
  template: string;
  css: string;
  updatedAt: number;
  updatedBy: string;
}
export interface ReportSummary {
  id: string;
  name: string;
  folder: string;
  description: string;
  connId: string;
  datasets: number;
  updatedAt: number;
  updatedBy: string;
}
export interface ReportVersion {
  ts: number;
  name: string;
  updatedBy: string;
  deleted: boolean;
}
export interface DatasetResult {
  name: string;
  columns: string[];
  numeric: boolean[];
  rows: (string | number | boolean | null)[][];
  truncated: boolean;
  error: string | null;
  execMs: number;
  readMs: number;
  elapsedMs: number;
  /** A result fetched earlier and reused (ms since epoch of that fetch). */
  cachedAt: number | null;
}
export interface ReportRun {
  html: string;
  error: { message: string; line: number | null } | null;
  datasets: DatasetResult[];
  used: string[];
  warnings: string[];
  values: Record<string, unknown>;
  renderMs: number;
  elapsedMs: number;
}

export const KIND_LABEL: Record<Kind, string> = {
  mysql: "MySQL",
  mariadb: "MariaDB",
  postgresql: "PostgreSQL",
  mssql: "SQL Server",
  oracle: "Oracle",
  tibero: "Tibero",
};

export const KIND_PORT: Record<Kind, number> = { mysql: 3306, mariadb: 3306, postgresql: 5432, mssql: 1433, oracle: 1521, tibero: 8629 };

export const ENV_LABEL: Record<Env, string> = { local: "LOCAL", dev: "DEV", qa: "QA", prd: "PRD" };

export const RISK_LABEL: Record<Risk, string> = { read: "조회", write: "변경", ddl: "구조 변경", danger: "위험" };

export function schemaMode(kind: Kind): "catalog" | "schema" {
  return kind === "mysql" || kind === "mariadb" ? "catalog" : "schema";
}
