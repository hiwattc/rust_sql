//! Query history: one JSON object per line in `history.jsonl` (newest last). Kept to the last
//! [`KEEP`] entries. Statements from the editor and from AI agents (`source = "mcp"`).

use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

const KEEP: usize = 5000;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Entry {
    pub ts: i64,
    pub conn_id: String,
    pub conn_name: String,
    pub sql: String,
    pub ok: bool,
    pub rows: i64,
    pub ms: i64,
    pub source: String,
    pub error: Option<String>,
    pub risk: String,
}

pub struct History {
    path: PathBuf,
    lock: Mutex<usize>,
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

impl History {
    pub fn new(path: PathBuf) -> Self {
        let n = std::fs::read_to_string(&path).map(|s| s.lines().count()).unwrap_or(0);
        Self { path, lock: Mutex::new(n) }
    }

    pub fn add(&self, mut e: Entry) {
        if e.ts == 0 {
            e.ts = now_ms();
        }
        if e.sql.len() > 20_000 {
            let mut cut = 20_000;
            while !e.sql.is_char_boundary(cut) {
                cut -= 1;
            }
            e.sql.truncate(cut);
        }
        let mut n = self.lock.lock().unwrap();
        let Ok(line) = serde_json::to_string(&e) else { return };
        let r = std::fs::OpenOptions::new().create(true).append(true).open(&self.path).and_then(|mut f| writeln!(f, "{line}"));
        if let Err(err) = r {
            tracing::warn!(error = %err, "history write failed");
            return;
        }
        *n += 1;
        if *n > KEEP + 500 {
            let all = self.read_all();
            let keep = &all[all.len().saturating_sub(KEEP)..];
            let text: String = keep.iter().filter_map(|e| serde_json::to_string(e).ok()).map(|l| l + "\n").collect();
            if std::fs::write(&self.path, text).is_ok() {
                *n = keep.len();
            }
        }
    }

    fn read_all(&self) -> Vec<Entry> {
        std::fs::read_to_string(&self.path)
            .map(|s| s.lines().filter_map(|l| serde_json::from_str(l).ok()).collect())
            .unwrap_or_default()
    }

    /// Newest first, filtered by connection and a case-insensitive text query.
    pub fn list(&self, limit: usize, conn_id: Option<&str>, query: Option<&str>) -> Vec<Entry> {
        let _g = self.lock.lock().unwrap();
        let q = query.map(|q| q.to_lowercase()).filter(|q| !q.is_empty());
        self.read_all()
            .into_iter()
            .rev()
            .filter(|e| conn_id.is_none_or(|c| c.is_empty() || e.conn_id == c))
            .filter(|e| q.as_ref().is_none_or(|q| e.sql.to_lowercase().contains(q) || e.conn_name.to_lowercase().contains(q)))
            .take(limit)
            .collect()
    }

    pub fn clear(&self) {
        let mut n = self.lock.lock().unwrap();
        let _ = std::fs::remove_file(&self.path);
        *n = 0;
    }
}
