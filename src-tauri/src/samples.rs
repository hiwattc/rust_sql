//! Sample reports and artifacts shipped with the app (`resources/samples/{reports,artifacts}`).
//! Each sample is installed once: the ids put in are remembered in `<config>/samples.json`, so a
//! sample the user deleted does not come back on the next start (only through 샘플 다시 설치).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::artifact::{Artifact, ArtifactStore};
use crate::report::{Report, ReportStore};
use crate::store::Store;

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Installed {
    ids: Vec<String>,
}

#[derive(Debug, Default, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Outcome {
    pub reports: usize,
    pub artifacts: usize,
}

fn files(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.extension().is_some_and(|x| x == "json")).collect();
    v.sort();
    v
}

/// The connection sample reports should use: one named "샘플 PostgreSQL", else a PostgreSQL
/// connection to a `shop` database. None: the user picks one in the report.
fn sample_conn(store: &Store) -> String {
    let all = store.connections();
    all.iter()
        .find(|c| c.name == "샘플 PostgreSQL")
        .or_else(|| all.iter().find(|c| c.kind == "postgresql" && c.database == "shop"))
        .map(|c| c.id.clone())
        .unwrap_or_default()
}

/// Installs the samples not installed yet (`force`: also those installed before and deleted since).
/// A sample is skipped when the same id, or the same name in the same folder, already exists.
pub fn install(src: &Path, config_dir: &Path, store: &Store, reports: &ReportStore, artifacts: &ArtifactStore, force: bool) -> Outcome {
    let mark = config_dir.join("samples.json");
    let mut done: Installed = std::fs::read_to_string(&mark).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    let mut out = Outcome::default();
    let conn = sample_conn(store);
    let have_reports = reports.list();
    for p in files(&src.join("reports")) {
        let Some(mut r) = std::fs::read_to_string(&p).ok().and_then(|t| serde_json::from_str::<Report>(&t).ok()) else { continue };
        if r.id.is_empty() || (!force && done.ids.contains(&r.id)) {
            continue;
        }
        let exists = have_reports.iter().any(|x| x.id == r.id || (x.name == r.name && x.folder == r.folder));
        if !exists {
            if r.conn_id.is_empty() {
                r.conn_id = conn.clone();
            }
            match reports.save(r.clone(), "sample") {
                Ok(_) => out.reports += 1,
                Err(e) => tracing::warn!(id = %r.id, error = %e.detail, "sample report not installed"),
            }
        }
        if !done.ids.contains(&r.id) {
            done.ids.push(r.id);
        }
    }
    let have_artifacts = artifacts.list();
    for p in files(&src.join("artifacts")) {
        let Some(a) = std::fs::read_to_string(&p).ok().and_then(|t| serde_json::from_str::<Artifact>(&t).ok()) else { continue };
        if a.id.is_empty() || (!force && done.ids.contains(&a.id)) {
            continue;
        }
        let exists = have_artifacts.iter().any(|x| x.id == a.id || (x.name == a.name && x.folder == a.folder));
        if !exists {
            match artifacts.save(a.clone(), "sample") {
                Ok(_) => out.artifacts += 1,
                Err(e) => tracing::warn!(id = %a.id, error = %e.detail, "sample artifact not installed"),
            }
        }
        if !done.ids.contains(&a.id) {
            done.ids.push(a.id);
        }
    }
    if let Ok(t) = serde_json::to_string_pretty(&done) {
        let _ = std::fs::write(&mark, t);
    }
    if out.reports + out.artifacts > 0 {
        tracing::info!(reports = out.reports, artifacts = out.artifacts, "samples installed");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{ConnConfig, new_id};

    #[test]
    fn installs_once() {
        let base = std::env::temp_dir().join(format!("sqltree-samples-{}", new_id()));
        let src = base.join("src");
        let cfg = base.join("cfg");
        std::fs::create_dir_all(src.join("reports")).unwrap();
        std::fs::create_dir_all(src.join("artifacts")).unwrap();
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::write(src.join("reports/r.json"), r#"{"id":"sample-r","name":"샘플 리포트","folder":"샘플","template":"<p>x</p>"}"#).unwrap();
        std::fs::write(src.join("artifacts/a.json"), r#"{"id":"sample-a","name":"게임","folder":"게임","html":"<p>g</p>"}"#).unwrap();
        let store = Store::new(&cfg);
        store.save_connection(ConnConfig { id: "pg".into(), name: "샘플 PostgreSQL".into(), kind: "postgresql".into(), ..Default::default() }).unwrap();
        let (reports, artifacts) = (ReportStore::new(&cfg), ArtifactStore::new(&cfg));
        let pg = store.connections()[0].id.clone();
        let o = install(&src, &cfg, &store, &reports, &artifacts, false);
        assert_eq!((o.reports, o.artifacts), (1, 1));
        assert_eq!(reports.get("sample-r").unwrap().conn_id, pg);
        // Deleted by the user: not back on the next start, back with force.
        artifacts.delete("sample-a").unwrap();
        let o = install(&src, &cfg, &store, &reports, &artifacts, false);
        assert_eq!((o.reports, o.artifacts), (0, 0));
        let o = install(&src, &cfg, &store, &reports, &artifacts, true);
        assert_eq!((o.reports, o.artifacts), (0, 1));
        let _ = std::fs::remove_dir_all(&base);
    }
}
