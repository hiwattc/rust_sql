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
    /// Starred in the connection tree (the ☆ filter shows only these, keeping their folders).
    pub favorite: bool,
}

/// `" a / b//c "` → `"a/b/c"` (folder paths are `/`-separated).
pub fn norm_folder(p: &str) -> String {
    p.split('/').map(str::trim).filter(|s| !s.is_empty()).collect::<Vec<_>>().join("/")
}

/// `path` is `folder` itself or inside it.
fn under(path: &str, folder: &str) -> bool {
    path == folder || path.strip_prefix(folder).is_some_and(|r| r.starts_with('/'))
}

/// Moves `path` from under `from` to under `to` (`to` empty = top level).
fn rebase(path: &str, from: &str, to: &str) -> String {
    let rest = &path[from.len()..];
    norm_folder(&format!("{to}{rest}"))
}

fn parent_of(p: &str) -> &str {
    p.rfind('/').map_or("", |i| &p[..i])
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
            max_rows: 10_000,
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

    /// Every folder: the saved (possibly empty) ones plus those connections use, with all
    /// their parents, sorted.
    pub fn folders(&self) -> Vec<String> {
        let _g = self.lock.lock().unwrap();
        self.folders_locked()
    }

    fn folders_locked(&self) -> Vec<String> {
        let saved = self.read::<Vec<String>>("folders.json");
        let conns = self.read::<Vec<ConnConfig>>("connections.json");
        let mut set = std::collections::BTreeSet::new();
        for f in saved.iter().map(|s| norm_folder(s)).chain(conns.iter().map(|c| norm_folder(&c.folder))) {
            let mut p = f.as_str();
            while !p.is_empty() {
                set.insert(p.to_string());
                p = parent_of(p);
            }
        }
        set.into_iter().collect()
    }

    pub fn create_folder(&self, path: &str) -> Result<String, AppError> {
        let p = norm_folder(path);
        if p.is_empty() {
            return Err(AppError::new("폴더 이름을 입력하세요.", "empty folder"));
        }
        let _g = self.lock.lock().unwrap();
        let mut all = self.folders_locked();
        if !all.contains(&p) {
            all.push(p.clone());
        }
        self.write("folders.json", &all)?;
        Ok(p)
    }

    /// Renames or moves a folder (with its subfolders and connections). `to` may be in
    /// another folder ("a/b" → "c/b"); moving into itself is refused.
    pub fn rename_folder(&self, from: &str, to: &str) -> Result<String, AppError> {
        let (from, to) = (norm_folder(from), norm_folder(to));
        if from.is_empty() || to.is_empty() {
            return Err(AppError::new("폴더 이름을 입력하세요.", "empty folder"));
        }
        if under(&to, &from) && to != from {
            return Err(AppError::new("폴더를 자기 안으로 옮길 수 없습니다.", format!("{from} -> {to}")));
        }
        let _g = self.lock.lock().unwrap();
        let folders: Vec<String> = self.folders_locked().into_iter().map(|f| if under(&f, &from) { rebase(&f, &from, &to) } else { f }).collect();
        let mut conns = self.read::<Vec<ConnConfig>>("connections.json");
        for c in conns.iter_mut() {
            let f = norm_folder(&c.folder);
            if under(&f, &from) {
                c.folder = rebase(&f, &from, &to);
            }
        }
        self.write("connections.json", &conns)?;
        self.write("folders.json", &folders)?;
        Ok(to)
    }

    /// Deletes a folder; its subfolders and connections move up to its parent.
    pub fn delete_folder(&self, path: &str) -> Result<(), AppError> {
        let p = norm_folder(path);
        let parent = parent_of(&p).to_string();
        let _g = self.lock.lock().unwrap();
        let folders: Vec<String> = self.folders_locked().into_iter().filter(|f| *f != p).map(|f| if under(&f, &p) { rebase(&f, &p, &parent) } else { f }).collect();
        let mut conns = self.read::<Vec<ConnConfig>>("connections.json");
        for c in conns.iter_mut() {
            let f = norm_folder(&c.folder);
            if under(&f, &p) {
                c.folder = rebase(&f, &p, &parent);
            }
        }
        self.write("connections.json", &conns)?;
        self.write("folders.json", &folders)
    }

    /// Puts connections into `folder` ("" = top level).
    pub fn move_connections(&self, ids: &[String], folder: &str) -> Result<(), AppError> {
        let f = norm_folder(folder);
        let _g = self.lock.lock().unwrap();
        let mut conns = self.read::<Vec<ConnConfig>>("connections.json");
        for c in conns.iter_mut().filter(|c| ids.contains(&c.id)) {
            c.folder = f.clone();
        }
        self.write("connections.json", &conns)
    }

    pub fn set_favorite(&self, id: &str, on: bool) -> Result<(), AppError> {
        let _g = self.lock.lock().unwrap();
        let mut conns = self.read::<Vec<ConnConfig>>("connections.json");
        let c = conns.iter_mut().find(|c| c.id == id).ok_or_else(|| AppError::new("연결 정보를 찾을 수 없습니다.", id))?;
        c.favorite = on;
        self.write("connections.json", &conns)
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
    fn folders_tree_ops() {
        let dir = std::env::temp_dir().join(format!("sqltree-folders-{}", new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let s = Store::new(&dir);
        let a = s.save_connection(ConnConfig { name: "a".into(), folder: "운영/주문".into(), ..Default::default() }).unwrap();
        let b = s.save_connection(ConnConfig { name: "b".into(), folder: "운영".into(), ..Default::default() }).unwrap();
        s.create_folder(" 개발 / 빈 폴더 ").unwrap();
        assert_eq!(s.folders(), vec!["개발", "개발/빈 폴더", "운영", "운영/주문"]);

        // Rename moves subfolders and connections; a folder cannot go into itself.
        s.rename_folder("운영", "PRD").unwrap();
        assert_eq!(s.connection(&a.id).unwrap().folder, "PRD/주문");
        assert_eq!(s.connection(&b.id).unwrap().folder, "PRD");
        assert!(s.rename_folder("PRD", "PRD/x").is_err());
        // Move into another folder.
        s.rename_folder("PRD/주문", "개발/주문").unwrap();
        assert_eq!(s.connection(&a.id).unwrap().folder, "개발/주문");
        assert_eq!(s.folders(), vec!["PRD", "개발", "개발/빈 폴더", "개발/주문"]);

        // Delete: contents go up one level.
        s.delete_folder("개발").unwrap();
        assert_eq!(s.connection(&a.id).unwrap().folder, "주문");
        assert_eq!(s.folders(), vec!["PRD", "빈 폴더", "주문"]);

        s.move_connections(&[a.id.clone(), b.id.clone()], "").unwrap();
        assert_eq!(s.connection(&a.id).unwrap().folder, "");
        s.set_favorite(&b.id, true).unwrap();
        assert!(s.connection(&b.id).unwrap().favorite);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_tolerate_missing_fields() {
        let s: Settings = serde_json::from_str(r#"{"theme":"ocean"}"#).unwrap();
        assert_eq!(s.theme, "ocean");
        assert_eq!(s.max_rows, 10_000);
    }
}
