//! Artifacts: self-contained HTML pages (games, tools, demos) kept in the app and run in a
//! sandboxed iframe. Saved as `<config>/artifacts/<id>.json`; each save keeps the previous version
//! in `artifacts/.history/<id>/` (last [`HISTORY_KEEP`]).

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::error::AppError;
use crate::history::now_ms;
use crate::store::{new_id, norm_folder};

pub const HISTORY_KEEP: usize = 20;
/// Largest page kept (images go in as data: URLs, so allow some room).
pub const MAX_HTML: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Artifact {
    pub id: String,
    pub name: String,
    pub folder: String,
    pub description: String,
    /// The whole page (a full document or a fragment).
    pub html: String,
    pub updated_at: i64,
    /// "ui", "import" or "mcp:<client>".
    pub updated_by: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub id: String,
    pub name: String,
    pub folder: String,
    pub description: String,
    pub size: usize,
    pub updated_at: i64,
    pub updated_by: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Version {
    pub ts: i64,
    pub name: String,
    pub updated_by: String,
    pub deleted: bool,
    pub size: usize,
}

pub struct ArtifactStore {
    dir: PathBuf,
    lock: Mutex<()>,
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn read_file(path: &Path) -> Option<Artifact> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

impl ArtifactStore {
    pub fn new(config_dir: &Path) -> Self {
        Self { dir: config_dir.join("artifacts"), lock: Mutex::new(()) }
    }

    fn path(&self, id: &str) -> Result<PathBuf, AppError> {
        if !valid_id(id) {
            return Err(AppError::new("아티팩트 id가 올바르지 않습니다.", id.to_string()));
        }
        Ok(self.dir.join(format!("{id}.json")))
    }

    fn hist_dir(&self, id: &str) -> PathBuf {
        self.dir.join(".history").join(id)
    }

    pub fn list(&self) -> Vec<Summary> {
        let _g = self.lock.lock().unwrap();
        let mut out: Vec<Summary> = std::fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok())
            .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
            .filter_map(|e| read_file(&e.path()))
            .map(|a| Summary { size: a.html.len(), id: a.id, name: a.name, folder: a.folder, description: a.description, updated_at: a.updated_at, updated_by: a.updated_by })
            .collect();
        out.sort_by(|a, b| a.folder.cmp(&b.folder).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
        out
    }

    pub fn get(&self, id: &str) -> Result<Artifact, AppError> {
        let p = self.path(id)?;
        let _g = self.lock.lock().unwrap();
        read_file(&p).ok_or_else(|| AppError::new("아티팩트를 찾을 수 없습니다.", id.to_string()))
    }

    pub fn save(&self, mut a: Artifact, by: &str) -> Result<Artifact, AppError> {
        a.name = a.name.trim().to_string();
        if a.name.is_empty() {
            return Err(AppError::new("아티팩트 이름을 입력하세요.", "empty name"));
        }
        if a.html.len() > MAX_HTML {
            return Err(AppError::new(format!("페이지가 너무 큽니다 ({}MB 이하).", MAX_HTML / 1024 / 1024), a.html.len().to_string()));
        }
        a.folder = norm_folder(&a.folder);
        if a.id.is_empty() {
            a.id = new_id();
        }
        let p = self.path(&a.id)?;
        let _g = self.lock.lock().unwrap();
        std::fs::create_dir_all(&self.dir).map_err(|e| AppError::new("아티팩트 폴더를 만들지 못했습니다.", e))?;
        if let Some(prev) = read_file(&p) {
            self.keep_version(&prev, false);
        }
        a.updated_at = now_ms().max(a.updated_at + 1);
        a.updated_by = by.to_string();
        let text = serde_json::to_string_pretty(&a).map_err(|e| AppError::new("아티팩트를 저장하지 못했습니다.", e))?;
        let tmp = p.with_extension("tmp");
        std::fs::write(&tmp, text).and_then(|_| std::fs::rename(&tmp, &p)).map_err(|e| AppError::new("아티팩트 파일을 쓰지 못했습니다.", e))?;
        Ok(a)
    }

    fn keep_version(&self, prev: &Artifact, deleted: bool) {
        let d = self.hist_dir(&prev.id);
        if std::fs::create_dir_all(&d).is_err() {
            return;
        }
        if let Ok(text) = serde_json::to_string(prev) {
            let _ = std::fs::write(d.join(format!("{}{}.json", prev.updated_at, if deleted { "-deleted" } else { "" })), text);
        }
        let mut files: Vec<PathBuf> = std::fs::read_dir(&d).into_iter().flatten().filter_map(|e| e.ok().map(|e| e.path())).collect();
        files.sort();
        while files.len() > HISTORY_KEEP {
            let _ = std::fs::remove_file(files.remove(0));
        }
    }

    pub fn delete(&self, id: &str) -> Result<(), AppError> {
        let p = self.path(id)?;
        let _g = self.lock.lock().unwrap();
        if let Some(prev) = read_file(&p) {
            self.keep_version(&prev, true);
        }
        std::fs::remove_file(&p).map_err(|e| AppError::new("아티팩트를 삭제하지 못했습니다.", e))
    }

    pub fn versions(&self, id: &str) -> Result<Vec<Version>, AppError> {
        self.path(id)?;
        let mut out: Vec<Version> = std::fs::read_dir(self.hist_dir(id))
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter_map(|p| {
                let stem = p.file_stem()?.to_string_lossy().to_string();
                let ts: i64 = stem.trim_end_matches("-deleted").parse().ok()?;
                let a = read_file(&p)?;
                Some(Version { ts, name: a.name, updated_by: a.updated_by, deleted: stem.ends_with("-deleted"), size: a.html.len() })
            })
            .collect();
        out.sort_by_key(|v| std::cmp::Reverse(v.ts));
        Ok(out)
    }

    pub fn version(&self, id: &str, ts: i64) -> Result<Artifact, AppError> {
        self.path(id)?;
        let d = self.hist_dir(id);
        [format!("{ts}.json"), format!("{ts}-deleted.json")]
            .iter()
            .find_map(|n| read_file(&d.join(n)))
            .ok_or_else(|| AppError::new("그 버전을 찾을 수 없습니다.", format!("{id}@{ts}")))
    }

    /// Artifacts deleted earlier (newest version of each), as "id|name" in `name`.
    pub fn deleted(&self) -> Vec<Version> {
        let mut out = Vec::new();
        for e in std::fs::read_dir(self.dir.join(".history")).into_iter().flatten().filter_map(|e| e.ok()) {
            let id = e.file_name().to_string_lossy().to_string();
            if !valid_id(&id) || self.dir.join(format!("{id}.json")).exists() {
                continue;
            }
            if let Ok(v) = self.versions(&id)
                && let Some(first) = v.into_iter().next()
            {
                out.push(Version { name: format!("{}|{}", id, first.name), ..first });
            }
        }
        out
    }
}


impl crate::tree::FolderItems for ArtifactStore {
    fn dir(&self) -> &Path {
        &self.dir
    }
    fn items(&self) -> Vec<(String, String)> {
        self.list().into_iter().map(|x| (x.id, x.folder)).collect()
    }
    fn set_folder(&self, id: &str, folder: &str) -> Result<(), AppError> {
        let p = self.path(id)?;
        let _g = self.lock.lock().unwrap();
        let mut x: Artifact = serde_json::from_str(&std::fs::read_to_string(&p).map_err(|e| AppError::new("파일을 읽지 못했습니다.", e))?)
            .map_err(|e| AppError::new("파일 형식이 올바르지 않습니다.", e))?;
        x.folder = norm_folder(folder);
        let text = serde_json::to_string_pretty(&x).map_err(|e| AppError::new("저장하지 못했습니다.", e))?;
        let tmp = p.with_extension("tmp");
        std::fs::write(&tmp, text).and_then(|_| std::fs::rename(&tmp, &p)).map_err(|e| AppError::new("파일을 쓰지 못했습니다.", e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn store_roundtrip() {
        let dir = std::env::temp_dir().join(format!("sqltree-artifacts-{}", new_id()));
        let s = ArtifactStore::new(&dir);
        assert!(s.save(Artifact { name: " ".into(), ..Default::default() }, "ui").is_err());
        let a = s.save(Artifact { name: "게임".into(), folder: " 게임 / 퍼즐 ".into(), html: "<p>1</p>".into(), ..Default::default() }, "ui").unwrap();
        assert_eq!(a.folder, "게임/퍼즐");
        let a2 = s.save(Artifact { html: "<p>2</p>".into(), ..a.clone() }, "ui").unwrap();
        assert_eq!(s.list().len(), 1);
        assert_eq!(s.get(&a.id).unwrap().html, "<p>2</p>");
        let v = s.versions(&a.id).unwrap();
        assert_eq!(s.version(&a.id, v[0].ts).unwrap().html, "<p>1</p>");
        s.delete(&a2.id).unwrap();
        assert!(s.list().is_empty());
        assert_eq!(s.deleted().len(), 1);
        assert!(s.get("../x").is_err());
        assert!(s.save(Artifact { name: "big".into(), html: "x".repeat(MAX_HTML + 1), ..Default::default() }, "ui").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
