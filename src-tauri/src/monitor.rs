//! Database monitor: sessions, open transactions, lock waits (who blocks whom) and held locks,
//! read from each database's system views on a separate connection (`mon:<id>`), so the
//! monitor never touches the user's session or transaction. Columns get the same names on
//! every database so the UI (and the AI) can read them alike.
//!
//! Ending a session (KILL / pg_terminate_backend / ALTER SYSTEM KILL SESSION) goes through the
//! guard as a dangerous statement whatever its text looks like (`SELECT pg_terminate_backend()`
//! reads as a query), so it always needs the user's confirmation and is blocked on read-only
//! connections.

use serde::Serialize;
use serde_json::{Value, json};

use crate::db::{Db, Outcome};
use crate::error::AppError;
use crate::guard::{self, Risk};
use crate::store::{ConnConfig, Settings};

pub fn monitor_key(id: &str) -> String {
    format!("mon:{id}")
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Section {
    /// sessions | transactions | waits | locks
    pub id: &'static str,
    pub title: &'static str,
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Value>>,
    pub error: Option<String>,
    /// What to grant when the account may not read these views.
    pub hint: Option<String>,
    /// Column with the session id (and serial, Oracle) — rows can be ended from the UI.
    pub session_col: Option<&'static str>,
    /// Not read this time (held locks: only while their tab is shown).
    pub skipped: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub sessions: usize,
    pub active: usize,
    pub transactions: usize,
    pub oldest_tx_sec: Option<f64>,
    pub waits: usize,
    /// None when the held locks were not read this time.
    pub locks: Option<usize>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub kind: String,
    pub sections: Vec<Section>,
    pub summary: Summary,
    pub elapsed_ms: i64,
    /// End session: "kill" (and "cancel": stop the running statement only) where supported.
    pub actions: Vec<&'static str>,
}

struct Query {
    id: &'static str,
    title: &'static str,
    sql: &'static str,
    session_col: Option<&'static str>,
}

const fn q(id: &'static str, title: &'static str, sql: &'static str, session_col: Option<&'static str>) -> Query {
    Query { id, title, sql, session_col }
}

const SESSIONS: &str = "세션";
const TRANSACTIONS: &str = "트랜잭션";
const WAITS: &str = "락 대기";
const LOCKS: &str = "보유 락";

fn queries(kind: &str) -> Vec<Query> {
    match kind {
        "mysql" => vec![
            // performance_schema.processlist (8.0.22+) reads the sessions without the global
            // lock information_schema.PROCESSLIST takes; older servers fall back to the latter.
            q("sessions", SESSIONS, "SELECT p.ID AS session_id, p.USER AS user_name, p.HOST AS host_name, p.DB AS db_name, p.COMMAND AS command, p.STATE AS state, p.TIME AS elapsed_sec, t.trx_id AS tx_id, LEFT(p.INFO, 2000) AS sql_text FROM performance_schema.processlist p LEFT JOIN information_schema.INNODB_TRX t ON t.trx_mysql_thread_id = p.ID WHERE p.ID <> CONNECTION_ID() AND p.COMMAND <> 'Daemon' ORDER BY p.COMMAND = 'Sleep', p.TIME DESC", Some("session_id")),
            q("transactions", TRANSACTIONS, "SELECT t.trx_mysql_thread_id AS session_id, t.trx_id AS tx_id, t.trx_state AS state, t.trx_started AS started, TIMESTAMPDIFF(SECOND, t.trx_started, NOW()) AS age_sec, t.trx_rows_locked AS rows_locked, t.trx_rows_modified AS rows_modified, t.trx_isolation_level AS isolation, LEFT(t.trx_query, 2000) AS sql_text FROM information_schema.INNODB_TRX t ORDER BY t.trx_started", Some("session_id")),
            q("waits", WAITS, "SELECT r.trx_mysql_thread_id AS waiting_session, TIMESTAMPDIFF(SECOND, r.trx_wait_started, NOW()) AS wait_sec, CONCAT(l.OBJECT_SCHEMA, '.', l.OBJECT_NAME) AS object_name, l.LOCK_MODE AS lock_mode, b.trx_mysql_thread_id AS blocking_session, TIMESTAMPDIFF(SECOND, b.trx_started, NOW()) AS blocking_tx_sec, LEFT(r.trx_query, 1000) AS waiting_sql, LEFT(b.trx_query, 1000) AS blocking_sql FROM performance_schema.data_lock_waits w JOIN information_schema.INNODB_TRX r ON r.trx_id = w.REQUESTING_ENGINE_TRANSACTION_ID JOIN information_schema.INNODB_TRX b ON b.trx_id = w.BLOCKING_ENGINE_TRANSACTION_ID LEFT JOIN performance_schema.data_locks l ON l.ENGINE_LOCK_ID = w.REQUESTING_ENGINE_LOCK_ID ORDER BY wait_sec DESC", Some("blocking_session")),
            q("locks", LOCKS, "SELECT t.trx_mysql_thread_id AS session_id, l.ENGINE_TRANSACTION_ID AS tx_id, l.LOCK_TYPE AS lock_type, CONCAT(l.OBJECT_SCHEMA, '.', l.OBJECT_NAME) AS object_name, l.INDEX_NAME AS index_name, l.LOCK_MODE AS lock_mode, l.LOCK_STATUS AS status, LEFT(l.LOCK_DATA, 200) AS lock_data FROM performance_schema.data_locks l LEFT JOIN information_schema.INNODB_TRX t ON t.trx_id = l.ENGINE_TRANSACTION_ID ORDER BY l.LOCK_STATUS = 'GRANTED', t.trx_mysql_thread_id LIMIT 1000", Some("session_id")),
        ],
        "mariadb" => vec![
            q("sessions", SESSIONS, "SELECT p.ID AS session_id, p.USER AS user_name, p.HOST AS host_name, p.DB AS db_name, p.COMMAND AS command, p.STATE AS state, p.TIME AS elapsed_sec, t.trx_id AS tx_id, LEFT(p.INFO, 2000) AS sql_text FROM information_schema.PROCESSLIST p LEFT JOIN information_schema.INNODB_TRX t ON t.trx_mysql_thread_id = p.ID WHERE p.ID <> CONNECTION_ID() AND p.COMMAND <> 'Daemon' ORDER BY p.COMMAND = 'Sleep', p.TIME DESC", Some("session_id")),
            q("transactions", TRANSACTIONS, "SELECT t.trx_mysql_thread_id AS session_id, t.trx_id AS tx_id, t.trx_state AS state, t.trx_started AS started, TIMESTAMPDIFF(SECOND, t.trx_started, NOW()) AS age_sec, t.trx_rows_locked AS rows_locked, t.trx_rows_modified AS rows_modified, t.trx_isolation_level AS isolation, LEFT(t.trx_query, 2000) AS sql_text FROM information_schema.INNODB_TRX t ORDER BY t.trx_started", Some("session_id")),
            q("waits", WAITS, "SELECT r.trx_mysql_thread_id AS waiting_session, TIMESTAMPDIFF(SECOND, r.trx_wait_started, NOW()) AS wait_sec, l.lock_table AS object_name, l.lock_mode AS lock_mode, b.trx_mysql_thread_id AS blocking_session, TIMESTAMPDIFF(SECOND, b.trx_started, NOW()) AS blocking_tx_sec, LEFT(r.trx_query, 1000) AS waiting_sql, LEFT(b.trx_query, 1000) AS blocking_sql FROM information_schema.INNODB_LOCK_WAITS w JOIN information_schema.INNODB_TRX r ON r.trx_id = w.requesting_trx_id JOIN information_schema.INNODB_TRX b ON b.trx_id = w.blocking_trx_id LEFT JOIN information_schema.INNODB_LOCKS l ON l.lock_id = w.requested_lock_id ORDER BY wait_sec DESC", Some("blocking_session")),
            // MariaDB lists only the locks involved in a wait.
            q("locks", LOCKS, "SELECT t.trx_mysql_thread_id AS session_id, l.lock_trx_id AS tx_id, l.lock_type AS lock_type, l.lock_table AS object_name, l.lock_index AS index_name, l.lock_mode AS lock_mode, CASE WHEN w.requesting_trx_id IS NULL THEN 'GRANTED' ELSE 'WAITING' END AS status, LEFT(l.lock_data, 200) AS lock_data FROM information_schema.INNODB_LOCKS l LEFT JOIN information_schema.INNODB_TRX t ON t.trx_id = l.lock_trx_id LEFT JOIN information_schema.INNODB_LOCK_WAITS w ON w.requested_lock_id = l.lock_id LIMIT 1000", Some("session_id")),
        ],
        "postgresql" => vec![
            q("sessions", SESSIONS, "SELECT a.pid AS session_id, a.usename AS user_name, COALESCE(host(a.client_addr), 'local') AS host_name, a.datname AS db_name, a.application_name AS program, a.state AS state, CASE WHEN a.wait_event IS NULL THEN NULL ELSE a.wait_event_type || ': ' || a.wait_event END AS wait_event, CASE WHEN a.wait_event_type = 'Lock' THEN NULLIF(array_to_string(pg_blocking_pids(a.pid), ','), '') END AS blocked_by, EXTRACT(EPOCH FROM now() - COALESCE(a.query_start, a.backend_start))::bigint AS elapsed_sec, a.backend_xid::text AS tx_id, left(a.query, 2000) AS sql_text FROM pg_stat_activity a WHERE a.backend_type = 'client backend' AND a.pid <> pg_backend_pid() ORDER BY a.state = 'idle', a.query_start NULLS LAST", Some("session_id")),
            q("transactions", TRANSACTIONS, "SELECT a.pid AS session_id, a.backend_xid::text AS tx_id, a.state AS state, a.xact_start AS started, EXTRACT(EPOCH FROM now() - a.xact_start)::bigint AS age_sec, a.usename AS user_name, a.datname AS db_name, left(a.query, 2000) AS sql_text FROM pg_stat_activity a WHERE a.xact_start IS NOT NULL AND a.backend_type = 'client backend' AND a.pid <> pg_backend_pid() ORDER BY a.xact_start", Some("session_id")),
            q("waits", WAITS, "SELECT w.pid AS waiting_session, EXTRACT(EPOCH FROM now() - w.query_start)::bigint AS wait_sec, w.wait_event_type || ': ' || w.wait_event AS lock_mode, b.pid AS blocking_session, b.state AS blocking_state, EXTRACT(EPOCH FROM now() - b.xact_start)::bigint AS blocking_tx_sec, left(w.query, 1000) AS waiting_sql, left(b.query, 1000) AS blocking_sql FROM pg_stat_activity w CROSS JOIN LATERAL unnest(pg_blocking_pids(w.pid)) AS bp(pid) JOIN pg_stat_activity b ON b.pid = bp.pid WHERE w.wait_event_type = 'Lock' ORDER BY wait_sec DESC", Some("blocking_session")),
            q("locks", LOCKS, "SELECT l.pid AS session_id, l.locktype AS lock_type, COALESCE(c.relname, l.relation::text, l.transactionid::text, l.virtualxid) AS object_name, l.mode AS lock_mode, CASE WHEN l.granted THEN 'GRANTED' ELSE 'WAITING' END AS status, a.usename AS user_name, a.state AS state FROM pg_locks l LEFT JOIN pg_class c ON c.oid = l.relation LEFT JOIN pg_stat_activity a ON a.pid = l.pid WHERE l.pid IS DISTINCT FROM pg_backend_pid() AND l.locktype <> 'virtualxid' ORDER BY l.granted, l.pid LIMIT 1000", Some("session_id")),
        ],
        "mssql" => vec![
            q("sessions", SESSIONS, "SELECT s.session_id, s.login_name AS user_name, s.host_name, s.program_name AS program, DB_NAME(s.database_id) AS db_name, COALESCE(r.status, s.status) AS state, r.command, r.wait_type AS wait_event, NULLIF(r.blocking_session_id, 0) AS blocked_by, DATEDIFF(SECOND, COALESCE(r.start_time, s.last_request_start_time), GETDATE()) AS elapsed_sec, s.open_transaction_count AS open_tx, LEFT(t.text, 2000) AS sql_text FROM sys.dm_exec_sessions s LEFT JOIN sys.dm_exec_requests r ON r.session_id = s.session_id OUTER APPLY sys.dm_exec_sql_text(r.sql_handle) t WHERE s.is_user_process = 1 AND s.session_id <> @@SPID ORDER BY CASE WHEN r.session_id IS NULL THEN 1 ELSE 0 END, elapsed_sec DESC", Some("session_id")),
            q("transactions", TRANSACTIONS, "SELECT st.session_id, CAST(at.transaction_id AS varchar(30)) AS tx_id, CASE at.transaction_state WHEN 0 THEN 'initializing' WHEN 1 THEN 'initialized' WHEN 2 THEN 'active' WHEN 3 THEN 'ended' WHEN 4 THEN 'commit started' WHEN 5 THEN 'prepared' WHEN 6 THEN 'committed' WHEN 7 THEN 'rolling back' WHEN 8 THEN 'rolled back' END AS state, at.transaction_begin_time AS started, DATEDIFF(SECOND, at.transaction_begin_time, GETDATE()) AS age_sec, s.login_name AS user_name, s.host_name, LEFT(t.text, 2000) AS sql_text FROM sys.dm_tran_active_transactions at JOIN sys.dm_tran_session_transactions st ON st.transaction_id = at.transaction_id JOIN sys.dm_exec_sessions s ON s.session_id = st.session_id LEFT JOIN sys.dm_exec_connections c ON c.session_id = st.session_id OUTER APPLY sys.dm_exec_sql_text(c.most_recent_sql_handle) t WHERE st.session_id <> @@SPID ORDER BY at.transaction_begin_time", Some("session_id")),
            q("waits", WAITS, "SELECT r.session_id AS waiting_session, r.wait_time / 1000 AS wait_sec, r.wait_resource AS object_name, r.wait_type AS lock_mode, r.blocking_session_id AS blocking_session, bs.status AS blocking_state, LEFT(t.text, 1000) AS waiting_sql, LEFT(bt.text, 1000) AS blocking_sql FROM sys.dm_exec_requests r LEFT JOIN sys.dm_exec_sessions bs ON bs.session_id = r.blocking_session_id LEFT JOIN sys.dm_exec_connections bc ON bc.session_id = r.blocking_session_id OUTER APPLY sys.dm_exec_sql_text(r.sql_handle) t OUTER APPLY sys.dm_exec_sql_text(bc.most_recent_sql_handle) bt WHERE r.blocking_session_id <> 0 ORDER BY r.wait_time DESC", Some("blocking_session")),
            q("locks", LOCKS, "SELECT TOP 1000 l.request_session_id AS session_id, l.resource_type AS lock_type, CASE WHEN l.resource_type = 'OBJECT' THEN DB_NAME(l.resource_database_id) + '.' + OBJECT_SCHEMA_NAME(l.resource_associated_entity_id, l.resource_database_id) + '.' + OBJECT_NAME(l.resource_associated_entity_id, l.resource_database_id) ELSE DB_NAME(l.resource_database_id) + ' ' + RTRIM(l.resource_description) END AS object_name, l.request_mode AS lock_mode, l.request_status AS status FROM sys.dm_tran_locks l WHERE l.request_session_id <> @@SPID AND l.resource_type <> 'DATABASE' ORDER BY CASE WHEN l.request_status = 'GRANT' THEN 1 ELSE 0 END, l.request_session_id", Some("session_id")),
        ],
        "oracle" => vec![
            q("sessions", SESSIONS, "SELECT s.sid || ',' || s.serial# AS session_id, s.username AS user_name, s.machine AS host_name, s.program, s.status AS state, s.event AS wait_event, (SELECT b.sid || ',' || b.serial# FROM v$session b WHERE b.sid = s.blocking_session) AS blocked_by, s.last_call_et AS elapsed_sec, s.sql_id, SUBSTR(q.sql_text, 1, 1000) AS sql_text FROM v$session s LEFT JOIN v$sql q ON q.sql_id = s.sql_id AND q.child_number = s.sql_child_number WHERE s.type = 'USER' AND s.sid <> SYS_CONTEXT('USERENV', 'SID') ORDER BY CASE s.status WHEN 'ACTIVE' THEN 0 ELSE 1 END, s.last_call_et DESC", Some("session_id")),
            q("transactions", TRANSACTIONS, "SELECT s.sid || ',' || s.serial# AS session_id, t.xidusn || '.' || t.xidslot || '.' || t.xidsqn AS tx_id, t.status AS state, t.start_date AS started, ROUND((SYSDATE - t.start_date) * 86400) AS age_sec, t.used_urec AS rows_modified, s.username AS user_name, s.machine AS host_name FROM v$transaction t JOIN v$session s ON s.taddr = t.addr ORDER BY t.start_date", Some("session_id")),
            q("waits", WAITS, "SELECT w.sid || ',' || w.serial# AS waiting_session, w.seconds_in_wait AS wait_sec, w.event AS lock_mode, b.sid || ',' || b.serial# AS blocking_session, b.status AS blocking_state, b.username AS blocking_user, SUBSTR(q.sql_text, 1, 1000) AS waiting_sql FROM v$session w JOIN v$session b ON b.sid = w.blocking_session LEFT JOIN v$sql q ON q.sql_id = w.sql_id AND q.child_number = w.sql_child_number WHERE w.blocking_session IS NOT NULL ORDER BY w.seconds_in_wait DESC", Some("blocking_session")),
            q("locks", LOCKS, "SELECT s.sid || ',' || s.serial# AS session_id, o.object_type AS lock_type, o.owner || '.' || o.object_name AS object_name, DECODE(lo.locked_mode, 1, 'Null', 2, 'Row-S (SS)', 3, 'Row-X (SX)', 4, 'Share', 5, 'S/Row-X (SSX)', 6, 'Exclusive', TO_CHAR(lo.locked_mode)) AS lock_mode, s.status AS status, s.username AS user_name FROM v$locked_object lo JOIN all_objects o ON o.object_id = lo.object_id JOIN v$session s ON s.sid = lo.session_id ORDER BY s.sid", Some("session_id")),
        ],
        // Tibero has Oracle-like dynamic views with its own columns: shown as they are.
        "tibero" => vec![
            q("sessions", SESSIONS, "SELECT * FROM v$session", None),
            q("transactions", TRANSACTIONS, "SELECT * FROM v$transaction", None),
            q("waits", WAITS, "SELECT * FROM v$lock WHERE lmode = 0", None),
            q("locks", LOCKS, "SELECT * FROM v$lock", None),
        ],
        _ => vec![],
    }
}

/// A second form for servers too old for the first (MySQL before 8.0.22).
fn fallback(kind: &str, id: &str) -> Option<&'static str> {
    match (kind, id) {
        ("mysql", "sessions") => Some("SELECT p.ID AS session_id, p.USER AS user_name, p.HOST AS host_name, p.DB AS db_name, p.COMMAND AS command, p.STATE AS state, p.TIME AS elapsed_sec, t.trx_id AS tx_id, LEFT(p.INFO, 2000) AS sql_text FROM information_schema.PROCESSLIST p LEFT JOIN information_schema.INNODB_TRX t ON t.trx_mysql_thread_id = p.ID WHERE p.ID <> CONNECTION_ID() AND p.COMMAND <> 'Daemon' ORDER BY p.COMMAND = 'Sleep', p.TIME DESC"),
        _ => None,
    }
}

fn hint(kind: &str) -> &'static str {
    match kind {
        "mysql" => "다른 세션까지 보려면 PROCESS 권한, 락은 performance_schema 조회 권한이 필요합니다 (GRANT PROCESS ON *.* TO 계정; GRANT SELECT ON performance_schema.* TO 계정).",
        "mariadb" => "다른 세션과 트랜잭션을 보려면 PROCESS 권한이 필요합니다 (GRANT PROCESS ON *.* TO 계정).",
        "postgresql" => "다른 계정 세션의 SQL까지 보려면 pg_read_all_stats 역할이 필요합니다 (GRANT pg_read_all_stats TO 계정).",
        "mssql" => "VIEW SERVER STATE 권한이 필요합니다 (GRANT VIEW SERVER STATE TO 로그인). SQL Server 2022는 VIEW SERVER PERFORMANCE STATE.",
        "oracle" | "tibero" => "V$ 뷰 조회 권한이 필요합니다 (GRANT SELECT_CATALOG_ROLE TO 계정 또는 GRANT SELECT ANY DICTIONARY TO 계정).",
        _ => "",
    }
}

fn actions(kind: &str) -> Vec<&'static str> {
    match kind {
        "mysql" | "mariadb" | "postgresql" => vec!["cancel", "kill"],
        "mssql" | "oracle" => vec!["kill"],
        _ => vec![],
    }
}

fn cell_f(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// Opens the monitor's own connection (with the saved or this session's password).
async fn ensure(db: &Db, cfg: &ConnConfig) -> Result<String, AppError> {
    let key = monitor_key(&cfg.id);
    if !db.is_open(&key) {
        db.open(&key, cfg, None, true).await.map_err(|e| {
            AppError::new(format!("모니터 연결을 열지 못했습니다: {} (먼저 이 연결을 한 번 열어 비밀번호를 입력하세요)", e.user_message), e.detail)
        })?;
    }
    Ok(key)
}

/// Every text sent goes through the guard like the editor's; `at_least` raises the risk
/// (ending a session is dangerous even when it reads like a SELECT).
fn check(db: &Db, cfg: &ConnConfig, st: &Settings, sql: &str, at_least: Risk, confirmed: bool) -> Result<(), AppError> {
    let mut stmts = guard::analyze(sql, crate::db::dialect(cfg));
    if stmts.len() != 1 {
        return Err(AppError::new("모니터 문장을 만들지 못했습니다.", sql.to_string()));
    }
    if stmts[0].risk < at_least {
        stmts[0].risk = at_least;
    }
    match db.check(cfg, st, &stmts) {
        None => Ok(()),
        Some(Outcome::Blocked { reason, .. }) => Err(AppError::new(reason, "blocked")),
        Some(_) if confirmed => Ok(()),
        Some(_) => Err(AppError::new("확인이 필요한 문장입니다.", "needs confirm")),
    }
}

/// `with_locks`: also read the held locks — the heaviest view on a busy server (it walks every
/// lock), so the UI asks for it only while that tab is shown.
pub async fn snapshot(db: &Db, cfg: &ConnConfig, st: &Settings, with_locks: bool) -> Result<Snapshot, AppError> {
    let list = queries(&cfg.kind);
    if list.is_empty() {
        return Err(AppError::new(format!("이 DB 종류({})는 모니터링을 지원하지 않습니다.", cfg.kind), cfg.kind.clone()));
    }
    let key = ensure(db, cfg).await?;
    let t0 = std::time::Instant::now();
    let mut sections = Vec::new();
    for qy in list {
        let mut sec = Section { id: qy.id, title: qy.title, columns: vec![], rows: vec![], error: None, hint: None, session_col: qy.session_col, skipped: false };
        if qy.id == "locks" && !with_locks {
            sec.skipped = true;
            sections.push(sec);
            continue;
        }
        let run = |sql: &'static str| {
            let key = key.clone();
            async move {
                check(db, cfg, st, sql, Risk::Read, false)?;
                db.call(&key, "execute", json!({ "sql": sql, "maxRows": 1000, "timeoutSec": 15 })).await
            }
        };
        let mut r = run(qy.sql).await;
        if r.is_err()
            && let Some(alt) = fallback(&cfg.kind, qy.id)
        {
            r = run(alt).await;
        }
        match r {
            Ok(v) => {
                if let Some(t) = v["results"].as_array().and_then(|a| a.iter().find(|x| x["type"] == "rows")) {
                    sec.columns = t["columns"].as_array().map(|c| c.iter().map(|x| x["name"].as_str().unwrap_or("").to_lowercase()).collect()).unwrap_or_default();
                    sec.rows = t["rows"].as_array().map(|rs| rs.iter().map(|r| r.as_array().cloned().unwrap_or_default()).collect()).unwrap_or_default();
                }
            }
            Err(e) => {
                sec.error = Some(e.user_message);
                sec.hint = Some(hint(&cfg.kind).to_string());
            }
        }
        sections.push(sec);
    }
    let summary = summarize(&sections);
    Ok(Snapshot { kind: cfg.kind.clone(), sections, summary, elapsed_ms: t0.elapsed().as_millis() as i64, actions: actions(&cfg.kind) })
}

fn summarize(sections: &[Section]) -> Summary {
    let mut s = Summary::default();
    for sec in sections {
        let col = |name: &str| sec.columns.iter().position(|c| c == name);
        match sec.id {
            "sessions" => {
                s.sessions = sec.rows.len();
                let (cmd, state) = (col("command"), col("state"));
                // A command column (MySQL/MariaDB, SQL Server: empty when idle) decides; otherwise the state.
                s.active = sec
                    .rows
                    .iter()
                    .filter(|r| {
                        let get = |i: Option<usize>| i.and_then(|i| r.get(i)).and_then(Value::as_str).unwrap_or("").to_lowercase();
                        match cmd {
                            Some(_) => {
                                let c = get(cmd);
                                !c.is_empty() && c != "sleep" && c != "daemon"
                            }
                            None => get(state) == "active",
                        }
                    })
                    .count();
            }
            "transactions" => {
                s.transactions = sec.rows.len();
                s.oldest_tx_sec = col("age_sec").and_then(|i| sec.rows.iter().filter_map(|r| r.get(i).and_then(cell_f)).reduce(f64::max));
            }
            "waits" => s.waits = sec.rows.len(),
            "locks" => s.locks = (!sec.skipped).then_some(sec.rows.len()),
            _ => {}
        }
    }
    s
}

/// SQL that ends `session` ("kill": the whole session, "cancel": its running statement).
pub fn kill_sql(kind: &str, session: &str, mode: &str) -> Result<String, AppError> {
    let bad = || AppError::new("세션 번호가 올바르지 않습니다.", session.to_string());
    let num = |s: &str| !s.is_empty() && s.len() <= 20 && s.chars().all(|c| c.is_ascii_digit());
    let cancel = mode == "cancel";
    Ok(match kind {
        "mysql" | "mariadb" => {
            if !num(session) {
                return Err(bad());
            }
            if cancel { format!("KILL QUERY {session}") } else { format!("KILL {session}") }
        }
        "postgresql" => {
            if !num(session) {
                return Err(bad());
            }
            if cancel { format!("SELECT pg_cancel_backend({session})") } else { format!("SELECT pg_terminate_backend({session})") }
        }
        "mssql" if !cancel => {
            if !num(session) {
                return Err(bad());
            }
            format!("KILL {session}")
        }
        "oracle" if !cancel => {
            let (sid, serial) = session.split_once(',').ok_or_else(bad)?;
            if !num(sid) || !num(serial) {
                return Err(bad());
            }
            format!("ALTER SYSTEM KILL SESSION '{sid},{serial}' IMMEDIATE")
        }
        _ => return Err(AppError::new("이 DB에서는 지원하지 않는 작업입니다.", format!("{kind} {mode}"))),
    })
}

/// Ends a session after the user confirmed it (risk forced to dangerous).
pub async fn kill(db: &Db, cfg: &ConnConfig, st: &Settings, session: &str, mode: &str, confirmed: bool) -> Result<String, AppError> {
    let sql = kill_sql(&cfg.kind, session, mode)?;
    check(db, cfg, st, &sql, Risk::Danger, confirmed)?;
    let key = ensure(db, cfg).await?;
    db.call(&key, "execute", json!({ "sql": sql, "maxRows": 1, "timeoutSec": 15 })).await.map_err(|e| AppError::new(format!("세션을 종료하지 못했습니다: {}", e.user_message), e.detail))?;
    db.history.add(crate::history::Entry {
        conn_id: cfg.id.clone(),
        conn_name: cfg.name.clone(),
        sql: sql.clone(),
        ok: true,
        rows: 0,
        ms: 0,
        source: "monitor".into(),
        error: None,
        risk: "danger".into(),
        ts: 0,
    });
    Ok(sql)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kill_sql_is_built_safely() {
        assert_eq!(kill_sql("mysql", "42", "kill").unwrap(), "KILL 42");
        assert_eq!(kill_sql("mariadb", "42", "cancel").unwrap(), "KILL QUERY 42");
        assert_eq!(kill_sql("postgresql", "7", "kill").unwrap(), "SELECT pg_terminate_backend(7)");
        assert_eq!(kill_sql("oracle", "12,345", "kill").unwrap(), "ALTER SYSTEM KILL SESSION '12,345' IMMEDIATE");
        assert!(kill_sql("mysql", "1; DROP TABLE t", "kill").is_err());
        assert!(kill_sql("oracle", "12", "kill").is_err());
        assert!(kill_sql("oracle", "1,2' --", "kill").is_err());
        assert!(kill_sql("mssql", "5", "cancel").is_err());
        // The guard sees the PostgreSQL form as a read: the monitor raises it.
        let s = guard::analyze("SELECT pg_terminate_backend(7)", guard::Dialect::Postgres);
        assert_eq!(s[0].risk, Risk::Read);
        assert_eq!(guard::analyze("KILL 42", guard::Dialect::MySql)[0].risk, Risk::Danger);
    }

    #[test]
    fn every_kind_has_four_sections() {
        for k in ["mysql", "mariadb", "postgresql", "mssql", "oracle", "tibero"] {
            let qs = queries(k);
            assert_eq!(qs.iter().map(|q| q.id).collect::<Vec<_>>(), ["sessions", "transactions", "waits", "locks"], "{k}");
            for q in qs {
                for sql in [Some(q.sql), fallback(k, q.id)].into_iter().flatten() {
                    let st = guard::analyze(sql, guard::Dialect::from_kind(k));
                    assert_eq!(st.len(), 1, "{k} {}", q.id);
                    assert_eq!(st[0].risk, Risk::Read, "{k} {}", q.id);
                }
                let st = guard::analyze(q.sql, guard::Dialect::from_kind(k));
                assert_eq!(st.len(), 1, "{k} {}", q.id);
                assert_eq!(st[0].risk, Risk::Read, "{k} {}", q.id);
            }
        }
    }

    #[test]
    fn summary_counts() {
        let sec = |id: &'static str, cols: &[&str], rows: Vec<Vec<Value>>| Section {
            id,
            title: "",
            columns: cols.iter().map(|s| s.to_string()).collect(),
            rows,
            error: None,
            hint: None,
            session_col: None,
            skipped: false,
        };
        let s = summarize(&[
            sec("sessions", &["session_id", "command", "state"], vec![vec![json!(1), json!("Sleep"), json!("")], vec![json!(2), json!("Query"), json!("executing")]]),
            sec("transactions", &["session_id", "age_sec"], vec![vec![json!(1), json!("30")], vec![json!(2), json!(600)]]),
            sec("waits", &["waiting_session"], vec![vec![json!(2)]]),
        ]);
        assert_eq!((s.sessions, s.active, s.transactions, s.oldest_tx_sec, s.waits), (2, 1, 2, Some(600.0), 1));
        assert_eq!(s.locks, None, "held locks not read");
    }
}
