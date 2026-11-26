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

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ConnStat {
    pub conn_id: String,
    pub conn_name: String,
    pub count: usize,
    pub last_ts: i64,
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

    /// Newest first, filtered by connection, source ("ui" | "mcp") and a case-insensitive
    /// text query. Empty / None filters match everything.
    pub fn list(&self, limit: usize, conn_id: Option<&str>, source: Option<&str>, query: Option<&str>) -> Vec<Entry> {
        let _g = self.lock.lock().unwrap();
        let q = query.map(|q| q.to_lowercase()).filter(|q| !q.is_empty());
        self.read_all()
            .into_iter()
            .rev()
            .filter(|e| conn_id.is_none_or(|c| c.is_empty() || e.conn_id == c))
            .filter(|e| source.is_none_or(|s| s.is_empty() || e.source == s))
            .filter(|e| q.as_ref().is_none_or(|q| e.sql.to_lowercase().contains(q) || e.conn_name.to_lowercase().contains(q)))
            .take(limit)
            .collect()
    }

    /// Entry counts per connection (most recent name), busiest first. Includes connections
    /// that were deleted since.
    pub fn stats(&self) -> Vec<ConnStat> {
        let _g = self.lock.lock().unwrap();
        let mut m: std::collections::HashMap<String, ConnStat> = std::collections::HashMap::new();
        for e in self.read_all() {
            let s = m.entry(e.conn_id.clone()).or_insert_with(|| ConnStat { conn_id: e.conn_id.clone(), ..Default::default() });
            s.conn_name = e.conn_name;
            s.count += 1;
            s.last_ts = s.last_ts.max(e.ts);
        }
        let mut v: Vec<ConnStat> = m.into_values().collect();
        v.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.conn_name.cmp(&b.conn_name)));
        v
    }

    /// Clears everything, or only one connection's entries.
    pub fn clear(&self, conn_id: Option<&str>) {
        let mut n = self.lock.lock().unwrap();
        match conn_id.filter(|c| !c.is_empty()) {
            None => {
                let _ = std::fs::remove_file(&self.path);
                *n = 0;
            }
            Some(c) => {
                let keep: Vec<Entry> = self.read_all().into_iter().filter(|e| e.conn_id != c).collect();
                let text: String = keep.iter().filter_map(|e| serde_json::to_string(e).ok()).map(|l| l + "\n").collect();
                if std::fs::write(&self.path, text).is_ok() {
                    *n = keep.len();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_stats_and_clear_by_connection() {
        let dir = std::env::temp_dir().join(format!("sqltree-hist-{}", crate::store::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let h = History::new(dir.join("history.jsonl"));
        let add = |id: &str, name: &str, src: &str, sql: &str| h.add(Entry { conn_id: id.into(), conn_name: name.into(), source: src.into(), sql: sql.into(), ok: true, ..Default::default() });
        add("a", "A", "ui", "select 1");
        add("a", "A", "mcp", "select 2");
        add("b", "B", "ui", "select 3");
        assert_eq!(h.list(10, Some("a"), None, None).len(), 2);
        assert_eq!(h.list(10, Some("a"), Some("mcp"), None).len(), 1);
        assert_eq!(h.list(10, None, Some("ui"), Some("3")).len(), 1);
        assert_eq!(h.list(10, None, None, None)[0].sql, "select 3", "newest first");
        let st = h.stats();
        assert_eq!((st[0].conn_id.as_str(), st[0].count), ("a", 2));
        h.clear(Some("a"));
        assert_eq!(h.list(10, None, None, None).len(), 1);
        assert_eq!(h.stats().len(), 1);
        h.clear(None);
        assert!(h.list(10, None, None, None).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
