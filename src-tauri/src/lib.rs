//! sqltree backend.
//!
//! - `bridge`  : the Java JDBC bridge child process (all database access goes through it)
//! - `drivers` : JDBC driver catalog, URLs, jar folders
//! - `guard`   : SQL statement splitter and danger classifier
//! - `db`      : open connections, execution, metadata (shared by the UI and MCP)
//! - `mcp`     : MCP server for AI agents (Claude Code)
//! - `store` / `secrets` / `history` : settings, passwords, query history

mod commands;
pub mod artifact;
pub mod bridge;
pub mod db;
pub mod dbeaver;
pub mod drivers;
pub mod error;
pub mod explain;
pub mod guard;
pub mod history;
pub mod mcp;
pub mod monitor;
pub mod report;
pub mod samples;
pub mod secrets;
pub mod store;
pub mod tree;

use std::path::PathBuf;

use tauri::{Listener, Manager};

fn init_logging() {
    use tracing_subscriber::EnvFilter;
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt().with_env_filter(filter).try_init();
}

/// The bridge jar: bundled resource, or the dev build output.
pub struct SamplesDir(pub PathBuf);

/// Sample reports / artifacts: bundled resource, or the repository's copy in dev.
pub fn samples_dir(resources: Option<&PathBuf>) -> PathBuf {
    if let Some(r) = resources {
        let p = r.join("samples");
        if p.join("reports").is_dir() {
            return p;
        }
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../samples/app")
}

fn bridge_jar(resources: Option<&PathBuf>) -> PathBuf {
    if let Some(r) = resources {
        let p = r.join("bridge").join("jdbc-bridge.jar");
        if p.is_file() {
            return p;
        }
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../bridge/dist/jdbc-bridge.jar")
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    init_logging();
    tracing::info!("sqltree starting");
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .setup(|app| {
            let dir = bridge::plain_path(&app.path().app_config_dir()?);
            // Debug builds only: another config folder (tests without touching the real one).
            #[cfg(debug_assertions)]
            let dir = std::env::var_os("SQLTREE_CONFIG_DIR").map(PathBuf::from).unwrap_or(dir);
            std::fs::create_dir_all(&dir)?;
            tracing::info!(dir = %dir.display(), "config directory");
            // Windows gives `\\?\C:\...` paths, which Java cannot open: plain form for everything passed to it.
            let resources = app.path().resource_dir().ok().map(|p| bridge::plain_path(&p));
            // A JRE bundled next to the app (resources/jre) is preferred when no path is set.
            if let Some(r) = &resources {
                let jre = r.join("jre");
                if jre.is_dir() && std::env::var_os("SQLTREE_JRE").is_none() {
                    // SAFETY: set once during setup, before any thread reads the environment.
                    unsafe { std::env::set_var("SQLTREE_JRE", &jre) };
                }
            }
            let store = store::Store::new(&dir);
            let bridge = bridge::Bridge::new(bridge_jar(resources.as_ref()));
            bridge.set_app(app.handle().clone());
            bridge.set_java(&store.settings().java_path);
            let mut driver_dirs = vec![dir.join("drivers")];
            if let Some(r) = &resources {
                driver_dirs.push(r.join("drivers"));
            }
            driver_dirs.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../drivers"));
            let history = history::History::new(dir.join("history.jsonl"));
            let db = db::Db::new(bridge, history, driver_dirs);
            db.secrets.set_vault_path(dir.join("vault.json"));
            app.manage(db);
            let reports = report::ReportStore::new(&dir);
            let artifacts = artifact::ArtifactStore::new(&dir);
            samples::install(&samples_dir(resources.as_ref()), &dir, &store, &reports, &artifacts, false);
            app.manage(reports);
            app.manage(artifacts);
            app.manage(SamplesDir(samples_dir(resources.as_ref())));
            app.manage(store);
            let hub = mcp::McpHub::default();
            hub.set_app(app.handle().clone());
            app.manage(hub);
            let handle = app.handle().clone();
            app.listen_any("bridge-exit", move |_| {
                handle.state::<db::Db>().forget_all();
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::app_info,
            commands::settings_get,
            commands::settings_save,
            commands::drivers_list,
            commands::driver_download,
            commands::driver_import,
            commands::driver_remove,
            commands::driver_check,
            commands::bridge_status,
            commands::bridge_restart,
            commands::vault_status,
            commands::vault_create,
            commands::vault_unlock,
            commands::vault_lock,
            commands::vault_change,
            commands::vault_reset,
            commands::dbeaver_default_dir,
            commands::dbeaver_preview,
            commands::dbeaver_import,
            commands::dbeaver_export,
            commands::folder_list,
            commands::folder_create,
            commands::folder_rename,
            commands::folder_delete,
            commands::conn_move,
            commands::conn_favorite,
            commands::conn_list,
            commands::conn_save,
            commands::conn_delete,
            commands::conn_reorder,
            commands::conn_test,
            commands::conn_open,
            commands::conn_close,
            commands::conn_open_list,
            commands::sql_analyze,
            commands::sql_execute,
            commands::sql_explain,
            commands::monitor_snapshot,
            commands::monitor_kill,
            commands::monitor_close,
            commands::sql_cancel,
            commands::sql_fetch,
            commands::tx_set_autocommit,
            commands::tx_end,
            commands::meta,
            commands::meta_ddl,
            commands::history_list,
            commands::history_clear,
            commands::history_stats,
            commands::file_write,
            commands::file_read,
            commands::report_list,
            commands::report_get,
            commands::report_save,
            commands::report_delete,
            commands::report_versions,
            commands::report_version,
            commands::report_deleted,
            commands::report_run,
            commands::report_render,
            commands::report_cache_clear,
            commands::report_options,
            commands::report_xlsx,
            commands::report_open_browser,
            commands::artifact_list,
            commands::artifact_get,
            commands::artifact_save,
            commands::artifact_delete,
            commands::artifact_versions,
            commands::artifact_version,
            commands::artifact_deleted,
            commands::samples_install,
            commands::tree_get,
            commands::tree_folder_create,
            commands::tree_folder_rename,
            commands::tree_folder_delete,
            commands::tree_move_items,
            commands::tree_move_folder,
            mcp::mcp_apply,
            mcp::mcp_status,
            mcp::mcp_token,
            mcp::mcp_tools,
            mcp::mcp_reply,
            mcp::mcp_cancel,
        ])
        .run(tauri::generate_context!())
        .expect("error while running sqltree");
}
