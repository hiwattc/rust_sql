//! Saved connections (`connections.json`) and settings (`settings.json`) in the app config
//! folder. Passwords are never stored here (see [`crate::secrets`]).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::error::AppError;
use crate::guard::ConfirmWrite;

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct ConnConfig {
    pub id: String,
    pub name: String,
    /// mysql | mariadb | postgresql | mssql | oracle | tibero
    pub kind: String,
    pub host: String,
    pub port: u16,
    pub database: String,
    pub user: String,
    /// Full JDBC URL; overrides host/port/database when not empty.
    pub url: String,
    /// Oracle: `database` is a SID instead of a service name.
    pub oracle_sid: bool,
    /// Extra JDBC properties.
    pub props: BTreeMap<String, String>,
    /// local | dev | qa | prd — prd turns on the stricter confirmations.
    pub env: String,
    pub read_only: bool,
    pub auto_commit: bool,
    pub folder: String,
    pub color: String,
    pub save_password: bool,
    /// Run after connecting (e.g. `ALTER SESSION SET CURRENT_SCHEMA = APP`).
    pub init_sql: String,
    /// Whether AI agents (MCP) may use this connection.
    pub mcp_allowed: bool,
}

impl ConnConfig {
    pub fn is_prod(&self) -> bool {
        self.env == "prd"
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub theme: String,
    pub ui_font_size: u32,
    pub editor_font_size: u32,
    pub max_rows: u32,
    pub query_timeout_sec: u32,
    pub confirm_write: ConfirmWrite,
    pub confirm_ddl: bool,
    pub stop_on_error: bool,
    pub java_path: String,
    pub mcp_enabled: bool,
    pub mcp_port: u16,
    /// Agent SELECTs run without asking.
    pub mcp_auto_read: bool,
    /// Agents may not run DANGER statements on production connections at all.
    pub mcp_block_danger_prod: bool,
    pub mcp_max_rows: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: "midnight".into(),
            ui_font_size: 13,
            editor_font_size: 14,
            max_rows: 500,
            query_timeout_sec: 0,
            confirm_write: ConfirmWrite::Prod,
            confirm_ddl: true,
            stop_on_error: true,
            java_path: String::new(),
            mcp_enabled: false,
            mcp_port: 47321,
            mcp_auto_read: true,
            mcp_block_danger_prod: true,
            mcp_max_rows: 200,
        }
    }
}

pub struct Store {
    dir: PathBuf,
    lock: Mutex<()>,
}

fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)
}

impl Store {
    pub fn new(dir: &Path) -> Self {
        Self { dir: dir.to_path_buf(), lock: Mutex::new(()) }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn read<T: for<'de> Deserialize<'de> + Default>(&self, name: &str) -> T {
        match std::fs::read_to_string(self.dir.join(name)) {
            Ok(s) => serde_json::from_str(&s).unwrap_or_else(|e| {
                tracing::warn!(file = name, error = %e, "config file unreadable, using defaults");
                let _ = std::fs::copy(self.dir.join(name), self.dir.join(format!("{name}.broken")));
                T::default()
            }),
            Err(_) => T::default(),
        }
    }

    fn write<T: Serialize>(&self, name: &str, v: &T) -> Result<(), AppError> {
        let s = serde_json::to_string_pretty(v).map_err(|e| AppError::new("설정을 저장하지 못했습니다.", e))?;
        write_atomic(&self.dir.join(name), &s).map_err(|e| AppError::new("설정 파일을 쓰지 못했습니다.", e))
    }

    pub fn connections(&self) -> Vec<ConnConfig> {
        let _g = self.lock.lock().unwrap();
        self.read::<Vec<ConnConfig>>("connections.json")
    }

    pub fn connection(&self, id: &str) -> Option<ConnConfig> {
        self.connections().into_iter().find(|c| c.id == id)
    }

    pub fn save_connection(&self, c: ConnConfig) -> Result<ConnConfig, AppError> {
        let _g = self.lock.lock().unwrap();
        let mut all = self.read::<Vec<ConnConfig>>("connections.json");
        let mut c = c;
        if c.id.is_empty() {
            c.id = new_id();
        }
        if c.name.trim().is_empty() {
            c.name = format!("{}@{}", c.user, c.host);
        }
        match all.iter_mut().find(|x| x.id == c.id) {
            Some(x) => *x = c.clone(),
            None => all.push(c.clone()),
        }
        self.write("connections.json", &all)?;
        Ok(c)
    }

    pub fn delete_connection(&self, id: &str) -> Result<(), AppError> {
        let _g = self.lock.lock().unwrap();
        let mut all = self.read::<Vec<ConnConfig>>("connections.json");
        all.retain(|c| c.id != id);
        self.write("connections.json", &all)
    }

    pub fn reorder(&self, ids: &[String]) -> Result<(), AppError> {
        let _g = self.lock.lock().unwrap();
        let mut all = self.read::<Vec<ConnConfig>>("connections.json");
        all.sort_by_key(|c| ids.iter().position(|i| *i == c.id).unwrap_or(usize::MAX));
        self.write("connections.json", &all)
    }

    pub fn settings(&self) -> Settings {
        let _g = self.lock.lock().unwrap();
        self.read::<Settings>("settings.json")
    }

    pub fn save_settings(&self, s: &Settings) -> Result<(), AppError> {
        let _g = self.lock.lock().unwrap();
        self.write("settings.json", s)
    }
}

pub fn new_id() -> String {
    use ring::rand::SecureRandom;
    let mut b = [0u8; 8];
    let _ = ring::rand::SystemRandom::new().fill(&mut b);
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let dir = std::env::temp_dir().join(format!("sqltree-store-{}", new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let s = Store::new(&dir);
        let c = s.save_connection(ConnConfig { name: "a".into(), kind: "mysql".into(), ..Default::default() }).unwrap();
        assert_eq!(c.id.len(), 16);
        assert_eq!(s.connections().len(), 1);
        s.delete_connection(&c.id).unwrap();
        assert!(s.connections().is_empty());
        let st = Settings { theme: "forest".into(), ..Default::default() };
        s.save_settings(&st).unwrap();
        assert_eq!(s.settings().theme, "forest");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_tolerate_missing_fields() {
        let s: Settings = serde_json::from_str(r#"{"theme":"ocean"}"#).unwrap();
        assert_eq!(s.theme, "ocean");
        assert_eq!(s.max_rows, 500);
    }
}
