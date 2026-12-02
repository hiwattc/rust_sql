//! Open connections and statement execution, shared by the editor (key = connection id) and
//! AI agents (key = `mcp:<id>`, a separate physical connection with auto-commit on, so an agent
//! never touches the user's open transaction).

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Mutex;

use serde::Serialize;
use serde_json::{Value, json};

use crate::bridge::Bridge;
use crate::drivers;
use crate::error::AppError;
use crate::guard::{self, Dialect, Statement};
use crate::history::{Entry, History};
use crate::secrets::Secrets;
use crate::store::{ConnConfig, Settings};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenInfo {
    pub key: String,
    pub conn_id: String,
    pub info: Value,
    pub auto_commit: bool,
    /// Statements that changed data ran since the last commit/rollback (manual commit mode).
    pub tx_pending: bool,
}

pub struct Db {
    pub bridge: Bridge,
    pub secrets: Secrets,
    pub history: History,
    pub driver_dirs: Vec<PathBuf>,
    open: Mutex<HashMap<String, OpenInfo>>,
    cancelled: Mutex<HashSet<String>>,
}

/// Result of one statement of a run.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecItem {
    pub index: usize,
    pub from: usize,
    pub to: usize,
    pub sql: String,
    pub verb: String,
    pub risk: guard::Risk,
    pub ok: bool,
    pub error: Option<String>,
    /// Bridge results: [{type:"rows", columns, rows, hasMore} | {type:"count", count}]
    pub results: Value,
    pub warnings: Value,
    /// In the bridge: running the statement plus reading its rows.
    pub elapsed_ms: i64,
    /// Part of elapsed_ms spent reading rows.
    pub read_ms: i64,
    /// Bridge round trip seen from here (elapsed plus passing the rows to this process).
    pub bridge_ms: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Checked {
    pub statement: Statement,
    pub decision: guard::Decision,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase", rename_all_fields = "camelCase", tag = "status")]
pub enum Outcome {
    /// Some statements need the user's OK; nothing ran.
    NeedsConfirm { checked: Vec<Checked>, strong: bool, conn_name: String, env: String },
    /// A statement may not run here (read-only connection); nothing ran.
    Blocked { reason: String, statement: Statement },
    Done { items: Vec<ExecItem>, auto_commit: bool, tx_pending: bool, cancelled: bool },
}

pub fn agent_key(id: &str) -> String {
    format!("mcp:{id}")
}

impl Db {
    pub fn new(bridge: Bridge, history: History, driver_dirs: Vec<PathBuf>) -> Self {
        Self {
            bridge,
            secrets: Secrets::default(),
            history,
            driver_dirs,
            open: Mutex::default(),
            cancelled: Mutex::default(),
        }
    }

    pub fn user_driver_dir(&self) -> PathBuf {
        self.driver_dirs[0].clone()
    }

    pub fn open_list(&self) -> Vec<OpenInfo> {
        self.open.lock().unwrap().values().cloned().collect()
    }

    pub fn is_open(&self, key: &str) -> bool {
        self.open.lock().unwrap().contains_key(key)
    }

    pub fn forget_all(&self) {
        self.open.lock().unwrap().clear();
    }

    /// Opens (or reopens) `cfg` under `key`. `password` None: the saved / session copy.
    pub async fn open(&self, key: &str, cfg: &ConnConfig, password: Option<String>, auto_commit: bool) -> Result<OpenInfo, AppError> {
        let def = drivers::def(&cfg.kind).ok_or_else(|| AppError::new(format!("지원하지 않는 DB 종류입니다: {}", cfg.kind), &cfg.kind))?;
        let jars = drivers::jars(&self.driver_dirs, &cfg.kind);
        if jars.is_empty() {
            return Err(AppError::new(
                format!("{} JDBC 드라이버가 없습니다. 상단 메뉴 > 드라이버 관리에서 다운로드하거나 jar를 추가하세요.", def.label),
                "no driver jar",
            ));
        }
        let password = match password {
            Some(p) => Some(p),
            None => self.secrets.get(&cfg.id),
        };
        let mut props = drivers::default_props(&cfg.kind);
        props.extend(cfg.props.clone());
        let jar_list: Vec<String> = jars.iter().map(|p| p.display().to_string()).collect();
        let url = drivers::build_url(cfg);
        let r = self
            .bridge
            .call(
                "connect",
                json!({
                    "conn": key,
                    "className": def.class_name,
                    "jars": jar_list,
                    "url": url,
                    "user": cfg.user,
                    "password": password.clone().unwrap_or_default(),
                    "props": props,
                    "autoCommit": auto_commit,
                    "readOnly": cfg.read_only,
                    "initSql": cfg.init_sql,
                    "timeoutSec": 30,
                }),
            )
            .await
            .map_err(|e| AppError::new(format!("접속 실패: {e}"), format!("connect {url}")))?;
        if let Some(p) = password {
            self.secrets.remember(&cfg.id, &p);
        }
        let ac = r.get("autoCommit").and_then(Value::as_bool).unwrap_or(auto_commit);
        let info = OpenInfo { key: key.to_string(), conn_id: cfg.id.clone(), info: r, auto_commit: ac, tx_pending: false };
        self.open.lock().unwrap().insert(key.to_string(), info.clone());
        Ok(info)
    }

    pub async fn close(&self, key: &str) {
        self.open.lock().unwrap().remove(key);
        let _ = self.bridge.call("disconnect", json!({ "conn": key })).await;
    }

    pub async fn call(&self, key: &str, op: &str, mut params: Value) -> Result<Value, AppError> {
        if !self.is_open(key) {
            return Err(AppError::new("연결되어 있지 않습니다. 먼저 연결하세요.", key));
        }
        params["conn"] = json!(key);
        self.bridge.call(op, params).await.map_err(|e| AppError::new(e, op))
    }

    pub async fn cancel(&self, key: &str) -> bool {
        self.cancelled.lock().unwrap().insert(key.to_string());
        self.bridge.call("cancel", json!({ "conn": key })).await.ok().and_then(|v| v.as_bool()).unwrap_or(false)
    }

    pub async fn set_auto_commit(&self, key: &str, value: bool) -> Result<bool, AppError> {
        let v = self.call(key, "set_autocommit", json!({ "value": value })).await?;
        let ac = v.as_bool().unwrap_or(value);
        if let Some(o) = self.open.lock().unwrap().get_mut(key) {
            o.auto_commit = ac;
            o.tx_pending = false;
        }
        Ok(ac)
    }

    pub async fn end_tx(&self, key: &str, commit: bool) -> Result<(), AppError> {
        self.call(key, if commit { "commit" } else { "rollback" }, json!({})).await?;
        if let Some(o) = self.open.lock().unwrap().get_mut(key) {
            o.tx_pending = false;
        }
        Ok(())
    }

    /// Checks every statement against the policy. Returns the outcome when something needs a
    /// confirmation or is blocked; None when all may run.
    pub fn check(&self, cfg: &ConnConfig, st: &Settings, statements: &[Statement]) -> Option<Outcome> {
        let mut checked = Vec::new();
        let mut need = false;
        let mut strong = false;
        for s in statements {
            let d = guard::decide(s.risk, cfg.is_prod(), cfg.read_only, st.confirm_write, st.confirm_ddl);
            match &d {
                guard::Decision::Block { reason } => return Some(Outcome::Blocked { reason: reason.clone(), statement: s.clone() }),
                guard::Decision::Confirm { strong: s } => {
                    need = true;
                    strong |= *s;
                }
                guard::Decision::Allow => {}
            }
            checked.push(Checked { statement: s.clone(), decision: d });
        }
        need.then(|| Outcome::NeedsConfirm { checked, strong, conn_name: cfg.name.clone(), env: cfg.env.clone() })
    }

    #[allow(clippy::too_many_arguments)]
    /// Runs `statements` one by one on `key` (already checked/confirmed by the caller).
    pub async fn run(
        &self,
        key: &str,
        cfg: &ConnConfig,
        statements: &[Statement],
        max_rows: u32,
        timeout_sec: u32,
        stop_on_error: bool,
        source: &str,
        mut progress: impl FnMut(usize, usize),
    ) -> Result<Outcome, AppError> {
        if !self.is_open(key) {
            return Err(AppError::new("연결되어 있지 않습니다. 먼저 연결하세요.", key));
        }
        self.cancelled.lock().unwrap().remove(key);
        let mut items = Vec::new();
        let mut cancelled = false;
        let mut auto_commit = self.open.lock().unwrap().get(key).map(|o| o.auto_commit).unwrap_or(true);
        for (i, s) in statements.iter().enumerate() {
            if self.cancelled.lock().unwrap().remove(key) {
                cancelled = true;
                break;
            }
            progress(i, statements.len());
            let started = std::time::Instant::now();
            let r = self
                .bridge
                .call("execute", json!({ "conn": key, "sql": s.sql, "maxRows": max_rows.max(1), "timeoutSec": timeout_sec }))
                .await;
            let bridge_ms = started.elapsed().as_millis() as i64;
            let (ok, error, results, warnings, elapsed, read_ms) = match r {
                Ok(mut v) => {
                    if let Some(ac) = v.get("autoCommit").and_then(Value::as_bool) {
                        auto_commit = ac;
                    }
                    (true, None, v["results"].take(), v["warnings"].take(), v["elapsedMs"].as_i64().unwrap_or(0), v["readMs"].as_i64().unwrap_or(0))
                }
                Err(e) => (false, Some(e), json!([]), json!([]), 0, 0),
            };
            let rows = results
                .as_array()
                .map(|a| {
                    a.iter()
                        .map(|r| r.get("count").and_then(Value::as_i64).unwrap_or_else(|| r["rows"].as_array().map(|x| x.len() as i64).unwrap_or(0)))
                        .sum()
                })
                .unwrap_or(0);
            self.history.add(Entry {
                conn_id: cfg.id.clone(),
                conn_name: cfg.name.clone(),
                sql: s.sql.clone(),
                ok,
                rows,
                ms: elapsed,
                source: source.to_string(),
                error: error.clone(),
                risk: format!("{:?}", s.risk).to_lowercase(),
                ts: 0,
            });
            if ok
                && s.risk > guard::Risk::Read
                && !auto_commit
                && let Some(o) = self.open.lock().unwrap().get_mut(key)
            {
                o.tx_pending = true;
            }
            let failed = !ok;
            items.push(ExecItem {
                index: i,
                from: s.from,
                to: s.to,
                sql: s.sql.clone(),
                verb: s.verb.clone(),
                risk: s.risk,
                ok,
                error,
                results,
                warnings,
                elapsed_ms: elapsed,
                read_ms,
                bridge_ms,
            });
            if failed && stop_on_error {
                break;
            }
        }
        let tx_pending = {
            let mut g = self.open.lock().unwrap();
            match g.get_mut(key) {
                Some(o) => {
                    o.auto_commit = auto_commit;
                    if auto_commit {
                        o.tx_pending = false;
                    }
                    o.tx_pending
                }
                None => false,
            }
        };
        Ok(Outcome::Done { items, auto_commit, tx_pending, cancelled })
    }

    /// Metadata through the bridge's metadata connection.
    pub async fn meta(&self, key: &str, op: &str, params: Value) -> Result<Value, AppError> {
        const OPS: [&str; 6] = ["meta_catalogs", "meta_schemas", "meta_tables", "meta_columns", "meta_indexes", "meta_query"];
        if !OPS.contains(&op) {
            return Err(AppError::new("지원하지 않는 메타데이터 요청입니다.", op));
        }
        self.call(key, op, params).await
    }

    /// CREATE statement of a table or view: the database's own when it has one, otherwise
    /// built from the column list.
    pub async fn ddl(&self, key: &str, kind: &str, catalog: &str, schema: &str, table: &str, view: bool) -> Result<String, AppError> {
        let q = |s: &str| s.replace('\'', "''");
        let bt = |s: &str| s.replace('`', "``");
        let native = match kind {
            "mysql" | "mariadb" => {
                let db = if catalog.is_empty() { schema } else { catalog };
                Some(format!("SHOW CREATE {} `{}`.`{}`", if view { "VIEW" } else { "TABLE" }, bt(db), bt(table)))
            }
            "oracle" | "tibero" => Some(format!(
                "SELECT DBMS_METADATA.GET_DDL('{}', '{}', '{}') FROM DUAL",
                if view { "VIEW" } else { "TABLE" },
                q(table),
                q(schema)
            )),
            "postgresql" if view => Some(format!("SELECT 'CREATE OR REPLACE VIEW \"{0}\".\"{1}\" AS' || chr(10) || pg_get_viewdef('\"{0}\".\"{1}\"'::regclass, true)", schema.replace('"', "\"\"").replace('\'', "''"), table.replace('"', "\"\"").replace('\'', "''"))),
            "mssql" if view => Some(format!("SELECT OBJECT_DEFINITION(OBJECT_ID('{}.{}'))", q(schema), q(table))),
            _ => None,
        };
        if let Some(sql) = native {
            match self.meta(key, "meta_query", json!({ "sql": sql, "maxRows": 1 })).await {
                Ok(v) => {
                    let row = &v["rows"][0];
                    let text = if matches!(kind, "mysql" | "mariadb") { &row[1] } else { &row[0] };
                    if let Some(s) = text.as_str() {
                        return Ok(s.trim().to_string() + ";");
                    }
                }
                Err(e) => tracing::info!(error = %e.user_message, "native DDL failed, building from columns"),
            }
        }
        let cols = self.meta(key, "meta_columns", json!({ "catalog": catalog, "schema": schema, "table": table })).await?;
        let cols = cols.as_array().cloned().unwrap_or_default();
        if cols.is_empty() {
            return Err(AppError::new("컬럼 정보를 가져오지 못했습니다.", table));
        }
        Ok(build_ddl(kind, schema, table, &cols))
    }
}

fn quote_ident(kind: &str, s: &str) -> String {
    match kind {
        "mysql" | "mariadb" => format!("`{}`", s.replace('`', "``")),
        "mssql" => format!("[{}]", s.replace(']', "]]")),
        _ => format!("\"{}\"", s.replace('"', "\"\"")),
    }
}

/// CREATE TABLE from JDBC column metadata (approximate: no foreign keys, checks or storage).
pub fn build_ddl(kind: &str, schema: &str, table: &str, cols: &[Value]) -> String {
    let name = if schema.is_empty() { quote_ident(kind, table) } else { format!("{}.{}", quote_ident(kind, schema), quote_ident(kind, table)) };
    let mut lines = Vec::new();
    let mut pk: Vec<(i64, String)> = Vec::new();
    for c in cols {
        let n = c["name"].as_str().unwrap_or("?");
        let t = c["typeName"].as_str().unwrap_or("?");
        let size = c["size"].as_i64();
        let dec = c["decimals"].as_i64();
        let sized = matches!(
            t.to_ascii_lowercase().as_str(),
            "varchar" | "char" | "nvarchar" | "nchar" | "varchar2" | "nvarchar2" | "character varying" | "character" | "bpchar" | "varbinary" | "binary" | "raw"
        );
        let decimal = matches!(t.to_ascii_lowercase().as_str(), "numeric" | "decimal" | "number");
        let mut ty = t.to_string();
        if sized && let Some(s) = size.filter(|s| *s > 0 && *s < 1_000_000_000) {
            ty = format!("{t}({s})");
        } else if decimal && let Some(s) = size.filter(|s| *s > 0 && *s < 1000) {
            ty = match dec { Some(d) if d > 0 => format!("{t}({s},{d})"), _ => format!("{t}({s})") };
        }
        let mut line = format!("  {} {}", quote_ident(kind, n), ty);
        if let Some(d) = c["default"].as_str().filter(|d| !d.is_empty()) {
            line.push_str(&format!(" DEFAULT {d}"));
        }
        if c["nullable"].as_bool() == Some(false) {
            line.push_str(" NOT NULL");
        }
        lines.push(line);
        if let Some(p) = c["pk"].as_i64() {
            pk.push((p, n.to_string()));
        }
    }
    pk.sort();
    if !pk.is_empty() {
        lines.push(format!("  PRIMARY KEY ({})", pk.iter().map(|(_, n)| quote_ident(kind, n)).collect::<Vec<_>>().join(", ")));
    }
    format!("CREATE TABLE {name} (\n{}\n);", lines.join(",\n"))
}

pub fn dialect(cfg: &ConnConfig) -> Dialect {
    Dialect::from_kind(&cfg.kind)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ddl_from_columns() {
        let cols = vec![
            json!({"name":"id","typeName":"int4","nullable":false,"pk":1}),
            json!({"name":"title","typeName":"varchar","size":200,"nullable":true,"default":"'x'::character varying"}),
            json!({"name":"amount","typeName":"numeric","size":10,"decimals":2,"nullable":true}),
        ];
        let d = build_ddl("postgresql", "public", "todos", &cols);
        assert!(d.starts_with("CREATE TABLE \"public\".\"todos\" ("));
        assert!(d.contains("\"title\" varchar(200) DEFAULT 'x'::character varying"));
        assert!(d.contains("\"amount\" numeric(10,2)"));
        assert!(d.contains("PRIMARY KEY (\"id\")"));
    }
}
