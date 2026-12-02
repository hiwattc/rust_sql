//! Tauri commands called by the window.

use std::path::PathBuf;

use serde::Serialize;
use serde_json::{Value, json};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::db::{Db, OpenInfo, Outcome};
use crate::drivers::{self, DriverDef};
use crate::error::AppError;
use crate::guard::{self, Statement};
use crate::history::Entry;
use crate::store::{ConnConfig, Settings, Store};

#[derive(Serialize)]
pub struct AppInfo {
    name: &'static str,
    version: &'static str,
    os: &'static str,
    config_dir: String,
}

#[tauri::command]
pub fn app_info(store: State<'_, Store>) -> AppInfo {
    AppInfo { name: "sqltree", version: env!("CARGO_PKG_VERSION"), os: std::env::consts::OS, config_dir: store.dir().display().to_string() }
}

// ---- settings ----

#[tauri::command]
pub fn settings_get(store: State<'_, Store>) -> Settings {
    store.settings()
}

#[tauri::command]
pub fn settings_save(store: State<'_, Store>, db: State<'_, Db>, settings: Settings) -> Result<(), AppError> {
    db.bridge.set_java(&settings.java_path);
    store.save_settings(&settings)
}

// ---- drivers / bridge ----

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DriverStatus {
    #[serde(flatten)]
    def: DriverDef,
    jars: Vec<String>,
    folder: String,
}

#[tauri::command]
pub fn drivers_list(db: State<'_, Db>) -> Vec<DriverStatus> {
    drivers::DRIVERS
        .iter()
        .map(|d| DriverStatus {
            def: d.clone(),
            jars: drivers::jars(&db.driver_dirs, d.kind).iter().map(|p| p.display().to_string()).collect(),
            folder: db.user_driver_dir().join(d.kind).display().to_string(),
        })
        .collect()
}

#[tauri::command]
pub async fn driver_download(db: State<'_, Db>, kind: String) -> Result<Vec<String>, AppError> {
    let d = drivers::def(&kind).ok_or_else(|| AppError::new("알 수 없는 드라이버입니다.", &kind))?;
    if d.maven.is_empty() {
        return Err(AppError::new(format!("{} 드라이버는 자동 다운로드를 지원하지 않습니다. jar 파일을 직접 추가하세요.", d.label), &kind));
    }
    let dir = db.user_driver_dir().join(d.kind);
    let mut out = Vec::new();
    for m in d.maven {
        let dest = dir.join(drivers::file_name(m));
        db.bridge
            .call("download", json!({ "url": format!("{}{m}", drivers::MAVEN), "dest": dest.display().to_string() }))
            .await
            .map_err(|e| AppError::new(format!("드라이버 다운로드 실패: {e} (폐쇄망이면 jar를 직접 추가하세요)"), m))?;
        out.push(dest.display().to_string());
    }
    Ok(out)
}

#[tauri::command]
pub fn driver_import(db: State<'_, Db>, kind: String, path: String) -> Result<String, AppError> {
    drivers::def(&kind).ok_or_else(|| AppError::new("알 수 없는 드라이버입니다.", &kind))?;
    let p = PathBuf::from(&path);
    if !p.extension().is_some_and(|x| x.eq_ignore_ascii_case("jar")) {
        return Err(AppError::new("jar 파일만 추가할 수 있습니다.", &path));
    }
    drivers::import(&db.user_driver_dir(), &kind, &p)
        .map(|d| d.display().to_string())
        .map_err(|e| AppError::new("jar 파일을 복사하지 못했습니다.", e))
}

#[tauri::command]
pub fn driver_remove(db: State<'_, Db>, path: String) -> Result<(), AppError> {
    let p = PathBuf::from(&path);
    let base = db.user_driver_dir();
    // Only jars inside the user driver folder can be removed (bundled ones stay).
    let ok = p.canonicalize().ok().zip(base.canonicalize().ok()).is_some_and(|(p, b)| p.starts_with(b));
    if !ok {
        return Err(AppError::new("앱에 포함된 드라이버는 지울 수 없습니다.", &path));
    }
    std::fs::remove_file(&p).map_err(|e| AppError::new("파일을 지우지 못했습니다.", e))
}

#[tauri::command]
pub async fn driver_check(db: State<'_, Db>, kind: String) -> Result<String, AppError> {
    let d = drivers::def(&kind).ok_or_else(|| AppError::new("알 수 없는 드라이버입니다.", &kind))?;
    let jars: Vec<String> = drivers::jars(&db.driver_dirs, &kind).iter().map(|p| p.display().to_string()).collect();
    if jars.is_empty() {
        return Err(AppError::new("드라이버 jar가 없습니다.", &kind));
    }
    db.bridge.call("check_driver", json!({ "jars": jars, "className": d.class_name })).await.map(|v| v.as_str().unwrap_or("").to_string()).map_err(|e| AppError::new(e, "check"))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeStatus {
    java: Option<String>,
    version: Option<String>,
    error: Option<String>,
    running: bool,
}

#[tauri::command]
pub async fn bridge_status(db: State<'_, Db>) -> Result<BridgeStatus, AppError> {
    let java = db.bridge.java_path().map(|p| p.display().to_string());
    let (version, error) = match db.bridge.call("ping", json!({})).await {
        Ok(v) => (v.as_str().map(str::to_string), None),
        Err(e) => (None, Some(e)),
    };
    Ok(BridgeStatus { java, version, error, running: db.bridge.running().await })
}

#[tauri::command]
pub async fn bridge_restart(db: State<'_, Db>, app: AppHandle) -> Result<(), AppError> {
    db.bridge.stop().await;
    db.forget_all();
    let _ = app.emit("bridge-exit", ());
    Ok(())
}

// ---- password vault (master password) ----

#[tauri::command]
pub fn vault_status(db: State<'_, Db>) -> crate::secrets::VaultStatus {
    db.secrets.status()
}

/// Runs PBKDF2 (hundreds of ms) off the async workers.
async fn vault_blocking<T: Send + 'static>(app: AppHandle, f: impl FnOnce(&crate::secrets::Secrets) -> Result<T, AppError> + Send + 'static) -> Result<T, AppError> {
    tauri::async_runtime::spawn_blocking(move || f(&app.state::<Db>().secrets))
        .await
        .map_err(|e| AppError::new("비밀번호 저장소 작업이 중단되었습니다.", e))?
}

/// Sets the master password. `import`: also copy passwords saved in the OS credential store by
/// older versions (macOS may ask once per connection). Returns how many were imported.
#[tauri::command]
pub async fn vault_create(app: AppHandle, store: State<'_, Store>, master: String, import: bool) -> Result<usize, AppError> {
    let ids: Vec<String> = if import { store.connections().into_iter().filter(|c| c.save_password).map(|c| c.id).collect() } else { vec![] };
    vault_blocking(app, move |s| {
        s.create(&master)?;
        s.import_keychain(&ids)
    })
    .await
}

#[tauri::command]
pub async fn vault_unlock(app: AppHandle, master: String) -> Result<(), AppError> {
    vault_blocking(app, move |s| s.unlock(&master)).await
}

#[tauri::command]
pub fn vault_lock(db: State<'_, Db>) {
    db.secrets.lock();
}

#[tauri::command]
pub async fn vault_change(app: AppHandle, old: String, new: String) -> Result<(), AppError> {
    vault_blocking(app, move |s| s.change_master(&old, &new)).await
}

/// Forgotten master password: deletes the vault; saved passwords must be entered again.
#[tauri::command]
pub fn vault_reset(db: State<'_, Db>) -> Result<(), AppError> {
    db.secrets.reset()
}

// ---- DBeaver import / export ----

/// The default workspace's `.dbeaver` folder, when DBeaver is installed.
#[tauri::command]
pub fn dbeaver_default_dir() -> Option<String> {
    #[cfg(target_os = "macos")]
    let base = std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Library/DBeaverData"));
    #[cfg(windows)]
    let base = std::env::var_os("APPDATA").map(|h| PathBuf::from(h).join("DBeaverData"));
    #[cfg(not(any(target_os = "macos", windows)))]
    let base = std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share/DBeaverData"));
    let d = base?.join("workspace6").join("General").join(".dbeaver");
    d.is_dir().then(|| d.display().to_string())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DbeaverPreview {
    items: Vec<crate::dbeaver::PreviewItem>,
    /// Connections of DB kinds sqltree does not support.
    skipped: usize,
}

#[tauri::command]
pub fn dbeaver_preview(store: State<'_, Store>, path: String) -> Result<DbeaverPreview, AppError> {
    let (found, skipped) = crate::dbeaver::read(std::path::Path::new(&path))?;
    Ok(DbeaverPreview { items: crate::dbeaver::preview(&found, &store.connections()), skipped })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DbeaverImported {
    imported: usize,
    passwords: usize,
}

/// Adds the chosen connections. `with_passwords`: saved DBeaver passwords go into the vault
/// (must be unlocked); otherwise they are dropped and the connection asks when opened.
#[tauri::command]
pub fn dbeaver_import(store: State<'_, Store>, db: State<'_, Db>, path: String, ids: Vec<String>, with_passwords: bool) -> Result<DbeaverImported, AppError> {
    if with_passwords && !db.secrets.is_unlocked() {
        return Err(AppError::new("비밀번호를 가져오려면 먼저 마스터 비밀번호로 잠금을 해제하세요.", "vault locked"));
    }
    let (found, _) = crate::dbeaver::read(std::path::Path::new(&path))?;
    let mut r = DbeaverImported { imported: 0, passwords: 0 };
    for f in found.into_iter().filter(|f| ids.contains(&f.source_id)) {
        let mut c = f.config;
        let pw = if with_passwords { f.password } else { None };
        c.save_password = pw.is_some();
        let saved = store.save_connection(c)?;
        if let Some(p) = pw {
            db.secrets.save(&saved.id, &p)?;
            r.passwords += 1;
        }
        r.imported += 1;
    }
    tracing::info!(imported = r.imported, passwords = r.passwords, "dbeaver import");
    Ok(r)
}

/// Writes a DBeaver `data-sources*.json` (user names, no passwords) to `path`.
#[tauri::command]
pub fn dbeaver_export(store: State<'_, Store>, path: String, ids: Vec<String>) -> Result<usize, AppError> {
    let conns: Vec<ConnConfig> = store.connections().into_iter().filter(|c| ids.contains(&c.id)).collect();
    if conns.is_empty() {
        return Err(AppError::new("내보낼 연결을 고르세요.", "nothing selected"));
    }
    crate::dbeaver::write_export(std::path::Path::new(&path), &conns)?;
    Ok(conns.len())
}

// ---- connection tree: folders and favorites ----

#[tauri::command]
pub fn folder_list(store: State<'_, Store>) -> Vec<String> {
    store.folders()
}

#[tauri::command]
pub fn folder_create(store: State<'_, Store>, path: String) -> Result<String, AppError> {
    store.create_folder(&path)
}

#[tauri::command]
pub fn folder_rename(store: State<'_, Store>, from: String, to: String) -> Result<String, AppError> {
    store.rename_folder(&from, &to)
}

#[tauri::command]
pub fn folder_delete(store: State<'_, Store>, path: String) -> Result<(), AppError> {
    store.delete_folder(&path)
}

#[tauri::command]
pub fn conn_move(store: State<'_, Store>, ids: Vec<String>, folder: String) -> Result<(), AppError> {
    store.move_connections(&ids, &folder)
}

#[tauri::command]
pub fn conn_favorite(store: State<'_, Store>, id: String, favorite: bool) -> Result<(), AppError> {
    store.set_favorite(&id, favorite)
}

// ---- connections ----

#[tauri::command]
pub fn conn_list(store: State<'_, Store>) -> Vec<ConnConfig> {
    store.connections()
}

#[tauri::command]
pub fn conn_save(store: State<'_, Store>, db: State<'_, Db>, config: ConnConfig, password: Option<String>) -> Result<ConnConfig, AppError> {
    if config.save_password && password.is_some() && !db.secrets.is_unlocked() {
        return Err(AppError::new("비밀번호를 저장하려면 먼저 마스터 비밀번호로 잠금을 해제하세요.", "vault locked"));
    }
    let c = store.save_connection(config)?;
    match (c.save_password, password) {
        (true, Some(p)) => db.secrets.save(&c.id, &p)?,
        (false, _) => db.secrets.delete(&c.id)?,
        _ => {}
    }
    Ok(c)
}

#[tauri::command]
pub async fn conn_delete(store: State<'_, Store>, db: State<'_, Db>, id: String) -> Result<(), AppError> {
    db.close(&id).await;
    db.close(&crate::db::agent_key(&id)).await;
    let _ = db.secrets.delete(&id);
    store.delete_connection(&id)
}

#[tauri::command]
pub fn conn_reorder(store: State<'_, Store>, ids: Vec<String>) -> Result<(), AppError> {
    store.reorder(&ids)
}

#[tauri::command]
pub async fn conn_test(db: State<'_, Db>, config: ConnConfig, password: Option<String>) -> Result<Value, AppError> {
    let key = format!("test:{}", crate::store::new_id());
    let pw = password.or_else(|| (!config.id.is_empty()).then(|| db.secrets.get(&config.id)).flatten());
    let r = db.open(&key, &config, Some(pw.unwrap_or_default()), true).await;
    db.close(&key).await;
    r.map(|o| o.info)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenResult {
    need_password: bool,
    open: Option<OpenInfo>,
}

#[tauri::command]
pub async fn conn_open(store: State<'_, Store>, db: State<'_, Db>, id: String, password: Option<String>, save_password: Option<bool>) -> Result<OpenResult, AppError> {
    let cfg = store.connection(&id).ok_or_else(|| AppError::new("연결 정보를 찾을 수 없습니다.", &id))?;
    if password.is_none() && !cfg.user.is_empty() && db.secrets.get(&id).is_none() {
        return Ok(OpenResult { need_password: true, open: None });
    }
    if save_password == Some(true) && password.is_some() && !db.secrets.is_unlocked() {
        return Err(AppError::new("비밀번호를 저장하려면 먼저 마스터 비밀번호로 잠금을 해제하세요.", "vault locked"));
    }
    let o = db.open(&id, &cfg, password.clone(), cfg.auto_commit || cfg.read_only).await?;
    if save_password == Some(true)
        && let Some(p) = password
    {
        let mut c = cfg.clone();
        c.save_password = true;
        store.save_connection(c)?;
        db.secrets.save(&id, &p)?;
    }
    Ok(OpenResult { need_password: false, open: Some(o) })
}

#[tauri::command]
pub async fn conn_close(db: State<'_, Db>, id: String) -> Result<(), AppError> {
    db.close(&id).await;
    Ok(())
}

#[tauri::command]
pub fn conn_open_list(db: State<'_, Db>) -> Vec<OpenInfo> {
    db.open_list()
}

// ---- SQL ----

fn cfg_of(store: &Store, id: &str) -> Result<ConnConfig, AppError> {
    store.connection(id).ok_or_else(|| AppError::new("연결 정보를 찾을 수 없습니다.", id))
}

#[tauri::command]
pub fn sql_analyze(kind: String, sql: String) -> Vec<Statement> {
    guard::analyze(&sql, guard::Dialect::from_kind(&kind))
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Progress {
    conn_id: String,
    index: usize,
    total: usize,
}

#[tauri::command]
pub async fn sql_execute(
    app: AppHandle,
    store: State<'_, Store>,
    db: State<'_, Db>,
    id: String,
    sql: String,
    confirmed: bool,
    max_rows: Option<u32>,
) -> Result<Outcome, AppError> {
    let cfg = cfg_of(&store, &id)?;
    let st = store.settings();
    let statements = guard::analyze(&sql, crate::db::dialect(&cfg));
    if statements.is_empty() {
        return Err(AppError::new("실행할 SQL이 없습니다.", "empty"));
    }
    if let Some(o) = db.check(&cfg, &st, &statements) {
        // A blocked statement never runs, even when "confirmed".
        if matches!(o, Outcome::Blocked { .. }) || !confirmed {
            return Ok(o);
        }
    }
    let conn_id = id.clone();
    db.run(&id, &cfg, &statements, max_rows.unwrap_or(st.max_rows), st.query_timeout_sec, st.stop_on_error, "ui", |index, total| {
        if total > 1 {
            let _ = app.emit("exec-progress", Progress { conn_id: conn_id.clone(), index, total });
        }
    })
    .await
}

/// Execution plan of one statement (estimate, or `actual`: run and measured — reads only).
#[tauri::command]
pub async fn sql_explain(store: State<'_, Store>, db: State<'_, Db>, id: String, sql: String, actual: bool) -> Result<crate::explain::Plan, AppError> {
    let cfg = cfg_of(&store, &id)?;
    crate::explain::explain(&db, &id, &cfg, &store.settings(), &sql, actual).await
}

/// Sessions, transactions and locks of a connection (on its own monitor connection).
#[tauri::command]
pub async fn monitor_snapshot(store: State<'_, Store>, db: State<'_, Db>, id: String, with_locks: bool) -> Result<crate::monitor::Snapshot, AppError> {
    let cfg = cfg_of(&store, &id)?;
    crate::monitor::snapshot(&db, &cfg, &store.settings(), with_locks).await
}

/// Ends a session ("kill") or its running statement ("cancel"); `confirmed` after the user's OK.
#[tauri::command]
pub async fn monitor_kill(store: State<'_, Store>, db: State<'_, Db>, id: String, session: String, mode: String, confirmed: bool) -> Result<String, AppError> {
    let cfg = cfg_of(&store, &id)?;
    crate::monitor::kill(&db, &cfg, &store.settings(), &session, &mode, confirmed).await
}

#[tauri::command]
pub async fn monitor_close(db: State<'_, Db>, id: String) -> Result<(), AppError> {
    db.close(&crate::monitor::monitor_key(&id)).await;
    Ok(())
}

#[tauri::command]
pub async fn sql_cancel(db: State<'_, Db>, id: String) -> Result<bool, AppError> {
    Ok(db.cancel(&id).await)
}

#[tauri::command]
pub async fn sql_fetch(db: State<'_, Db>, id: String, max_rows: u32) -> Result<Value, AppError> {
    db.call(&id, "fetch", json!({ "maxRows": max_rows })).await
}

#[tauri::command]
pub async fn tx_set_autocommit(db: State<'_, Db>, id: String, value: bool) -> Result<bool, AppError> {
    db.set_auto_commit(&id, value).await
}

#[tauri::command]
pub async fn tx_end(db: State<'_, Db>, id: String, commit: bool) -> Result<(), AppError> {
    db.end_tx(&id, commit).await
}

#[tauri::command]
pub async fn meta(db: State<'_, Db>, id: String, op: String, params: Value) -> Result<Value, AppError> {
    let params = if params.is_object() { params } else { json!({}) };
    db.meta(&id, &op, params).await
}

#[tauri::command]
pub async fn meta_ddl(store: State<'_, Store>, db: State<'_, Db>, id: String, catalog: String, schema: String, table: String, view: bool) -> Result<String, AppError> {
    let cfg = cfg_of(&store, &id)?;
    db.ddl(&id, &cfg.kind, &catalog, &schema, &table, view).await
}

// ---- history & files ----

#[tauri::command]
pub fn history_list(db: State<'_, Db>, limit: Option<usize>, conn_id: Option<String>, source: Option<String>, query: Option<String>) -> Vec<Entry> {
    db.history.list(limit.unwrap_or(300).min(5000), conn_id.as_deref(), source.as_deref(), query.as_deref())
}

#[tauri::command]
pub fn history_stats(db: State<'_, Db>) -> Vec<crate::history::ConnStat> {
    db.history.stats()
}

/// `conn_id`: only that connection's entries; None: everything.
#[tauri::command]
pub fn history_clear(db: State<'_, Db>, conn_id: Option<String>) {
    db.history.clear(conn_id.as_deref());
}

#[tauri::command]
pub fn file_write(path: String, content: String, bom: Option<bool>) -> Result<(), AppError> {
    let mut bytes = Vec::with_capacity(content.len() + 3);
    if bom == Some(true) {
        bytes.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
    }
    bytes.extend_from_slice(content.as_bytes());
    std::fs::write(&path, bytes).map_err(|e| AppError::new("파일을 저장하지 못했습니다.", e))
}

#[tauri::command]
pub fn file_read(path: String) -> Result<String, AppError> {
    let b = std::fs::read(&path).map_err(|e| AppError::new("파일을 읽지 못했습니다.", e))?;
    if b.len() > 20 * 1024 * 1024 {
        return Err(AppError::new("20MB보다 큰 파일은 열 수 없습니다.", path));
    }
    let b = b.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&b);
    Ok(String::from_utf8_lossy(b).into_owned())
}

// ---- reports ----

use crate::report::{self, Report, ReportStore};

fn conn_lookup(store: &Store) -> impl Fn(&str) -> Result<ConnConfig, String> + '_ {
    move |id: &str| {
        if id.is_empty() {
            return Err("연결이 지정되지 않았습니다. 리포트(또는 데이터셋)의 연결을 고르세요.".into());
        }
        store.connection(id).ok_or_else(|| format!("연결 '{id}'을(를) 찾을 수 없습니다."))
    }
}

#[tauri::command]
pub fn report_list(reports: State<'_, ReportStore>) -> Vec<report::Summary> {
    reports.list()
}

#[tauri::command]
pub fn report_get(reports: State<'_, ReportStore>, id: String) -> Result<Report, AppError> {
    reports.get(&id)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Saved {
    report: Report,
    /// Problems found without running (template syntax, undefined parameters).
    warnings: Vec<String>,
}

#[tauri::command]
pub fn report_save(app: AppHandle, store: State<'_, Store>, reports: State<'_, ReportStore>, report: Report) -> Result<Saved, AppError> {
    let r = reports.save(report, "ui")?;
    let warnings = report::lint(&r, |id| store.connection(id).map(|c| crate::db::dialect(&c)).unwrap_or(guard::Dialect::Generic));
    let _ = app.emit("report-changed", json!({ "id": r.id, "by": "ui" }));
    Ok(Saved { report: r, warnings })
}

#[tauri::command]
pub fn report_delete(app: AppHandle, reports: State<'_, ReportStore>, id: String) -> Result<(), AppError> {
    reports.delete(&id)?;
    let _ = app.emit("report-changed", json!({ "id": id, "by": "ui", "deleted": true }));
    Ok(())
}

#[tauri::command]
pub fn report_versions(reports: State<'_, ReportStore>, id: String) -> Result<Vec<report::Version>, AppError> {
    reports.versions(&id)
}

#[tauri::command]
pub fn report_version(reports: State<'_, ReportStore>, id: String, ts: i64) -> Result<Report, AppError> {
    reports.version(&id, ts)
}

#[tauri::command]
pub fn report_deleted(reports: State<'_, ReportStore>) -> Vec<report::Version> {
    reports.deleted()
}

/// Runs `report` as given (the editor's copy, saved or not) with `values`; `only`: those datasets.
#[tauri::command]
pub async fn report_run(
    store: State<'_, Store>,
    db: State<'_, Db>,
    report: Report,
    values: serde_json::Map<String, Value>,
    only: Option<Vec<String>>,
    max_rows: Option<u32>,
    fresh: Option<bool>,
) -> Result<report::RunOutput, AppError> {
    let st = store.settings();
    Ok(report::run(&db, &st, &report, &values, only.as_deref(), max_rows, "report", fresh.unwrap_or(false), conn_lookup(&store)).await)
}

/// Forgets the cached dataset results; returns how many there were.
#[tauri::command]
pub fn report_cache_clear() -> usize {
    let n = report::cache_size().0;
    report::cache_clear();
    n
}

/// Renders again with the datasets the window already has (no queries).
#[tauri::command]
pub fn report_render(report: Report, datasets: Vec<report::DatasetResult>, values: serde_json::Map<String, Value>) -> report::RunOutput {
    let mut out = report::rerender(&report, &datasets, &values);
    out.datasets = datasets;
    out
}

#[tauri::command]
pub async fn report_options(
    store: State<'_, Store>,
    db: State<'_, Db>,
    report: Report,
) -> Result<std::collections::BTreeMap<String, Result<Vec<report::ParamOption>, String>>, AppError> {
    let cfg = conn_lookup(&store)(&report.conn_id).map_err(|e| AppError::new(e.clone(), e))?;
    Ok(report::param_options(&db, &cfg, &store.settings(), &report.params, "report").await)
}

#[tauri::command]
pub fn report_xlsx(path: String, sheets: Vec<report::Sheet>) -> Result<(), AppError> {
    report::write_xlsx(std::path::Path::new(&path), &sheets)
}

/// Writes the page to `<config>/reports/out/` and opens it in the default browser (print / PDF).
#[tauri::command]
pub fn report_open_browser(reports: State<'_, ReportStore>, html: String, name: String) -> Result<String, AppError> {
    let dir = reports.dir().join("out");
    std::fs::create_dir_all(&dir).map_err(|e| AppError::new("임시 폴더를 만들지 못했습니다.", e))?;
    let safe: String = name.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).take(60).collect();
    let path = dir.join(format!("{}-{}.html", if safe.is_empty() { "report".into() } else { safe }, crate::history::now_ms()));
    std::fs::write(&path, html).map_err(|e| AppError::new("파일을 저장하지 못했습니다.", e))?;
    // Old pages are cleaned up (keep the last 20).
    let mut old: Vec<PathBuf> = std::fs::read_dir(&dir).into_iter().flatten().filter_map(|e| e.ok().map(|e| e.path())).collect();
    old.sort_by_key(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok());
    while old.len() > 20 {
        let _ = std::fs::remove_file(old.remove(0));
    }
    report::open_external(&path)?;
    Ok(path.display().to_string())
}

// ---- artifacts ----

use crate::artifact::{self, Artifact, ArtifactStore};

#[tauri::command]
pub fn artifact_list(artifacts: State<'_, ArtifactStore>) -> Vec<artifact::Summary> {
    artifacts.list()
}

#[tauri::command]
pub fn artifact_get(artifacts: State<'_, ArtifactStore>, id: String) -> Result<Artifact, AppError> {
    artifacts.get(&id)
}

#[tauri::command]
pub fn artifact_save(app: AppHandle, artifacts: State<'_, ArtifactStore>, artifact: Artifact, by: Option<String>) -> Result<Artifact, AppError> {
    let by = match by.as_deref() {
        Some("import") => "import",
        _ => "ui",
    };
    let a = artifacts.save(artifact, by)?;
    let _ = app.emit("artifact-changed", json!({ "id": a.id, "by": by }));
    Ok(a)
}

#[tauri::command]
pub fn artifact_delete(app: AppHandle, artifacts: State<'_, ArtifactStore>, id: String) -> Result<(), AppError> {
    artifacts.delete(&id)?;
    let _ = app.emit("artifact-changed", json!({ "id": id, "by": "ui", "deleted": true }));
    Ok(())
}

#[tauri::command]
pub fn artifact_versions(artifacts: State<'_, ArtifactStore>, id: String) -> Result<Vec<artifact::Version>, AppError> {
    artifacts.versions(&id)
}

#[tauri::command]
pub fn artifact_version(artifacts: State<'_, ArtifactStore>, id: String, ts: i64) -> Result<Artifact, AppError> {
    artifacts.version(&id, ts)
}

#[tauri::command]
pub fn artifact_deleted(artifacts: State<'_, ArtifactStore>) -> Vec<artifact::Version> {
    artifacts.deleted()
}

// ---- report / artifact folder trees ----

fn tree_store<'a>(kind: &str, reports: &'a ReportStore, artifacts: &'a ArtifactStore) -> Result<&'a dyn crate::tree::FolderItems, AppError> {
    match kind {
        "report" => Ok(reports),
        "artifact" => Ok(artifacts),
        _ => Err(AppError::new("알 수 없는 트리입니다.", kind.to_string())),
    }
}

fn tree_changed(app: &AppHandle, kind: &str) {
    let _ = app.emit(if kind == "report" { "report-changed" } else { "artifact-changed" }, json!({ "id": "", "by": "ui", "tree": true }));
}

#[tauri::command]
pub fn tree_get(reports: State<'_, ReportStore>, artifacts: State<'_, ArtifactStore>, kind: String) -> Result<crate::tree::TreeMeta, AppError> {
    Ok(crate::tree::get(tree_store(&kind, &reports, &artifacts)?))
}

#[tauri::command]
pub fn tree_folder_create(app: AppHandle, reports: State<'_, ReportStore>, artifacts: State<'_, ArtifactStore>, kind: String, path: String) -> Result<String, AppError> {
    let r = crate::tree::create_folder(tree_store(&kind, &reports, &artifacts)?, &path)?;
    tree_changed(&app, &kind);
    Ok(r)
}

#[tauri::command]
pub fn tree_folder_rename(app: AppHandle, reports: State<'_, ReportStore>, artifacts: State<'_, ArtifactStore>, kind: String, path: String, name: String) -> Result<String, AppError> {
    let r = crate::tree::rename_folder(tree_store(&kind, &reports, &artifacts)?, &path, &name)?;
    tree_changed(&app, &kind);
    Ok(r)
}

#[tauri::command]
pub fn tree_folder_delete(app: AppHandle, reports: State<'_, ReportStore>, artifacts: State<'_, ArtifactStore>, kind: String, path: String) -> Result<(), AppError> {
    crate::tree::delete_folder(tree_store(&kind, &reports, &artifacts)?, &path)?;
    tree_changed(&app, &kind);
    Ok(())
}

#[tauri::command]
pub fn tree_move_items(
    app: AppHandle,
    reports: State<'_, ReportStore>,
    artifacts: State<'_, ArtifactStore>,
    kind: String,
    ids: Vec<String>,
    folder: String,
    before: Option<String>,
) -> Result<(), AppError> {
    crate::tree::move_items(tree_store(&kind, &reports, &artifacts)?, &ids, &folder, before.as_deref())?;
    tree_changed(&app, &kind);
    Ok(())
}

#[tauri::command]
pub fn tree_move_folder(
    app: AppHandle,
    reports: State<'_, ReportStore>,
    artifacts: State<'_, ArtifactStore>,
    kind: String,
    path: String,
    parent: String,
    before: Option<String>,
) -> Result<String, AppError> {
    let r = crate::tree::move_folder(tree_store(&kind, &reports, &artifacts)?, &path, &parent, before.as_deref())?;
    tree_changed(&app, &kind);
    Ok(r)
}

/// Puts back the bundled samples that are missing (deleted ones too).
#[tauri::command]
pub fn samples_install(
    app: AppHandle,
    dir: State<'_, crate::SamplesDir>,
    store: State<'_, Store>,
    reports: State<'_, ReportStore>,
    artifacts: State<'_, ArtifactStore>,
) -> crate::samples::Outcome {
    let o = crate::samples::install(&dir.0, store.dir(), &store, &reports, &artifacts, true);
    tree_changed(&app, "report");
    tree_changed(&app, "artifact");
    o
}
