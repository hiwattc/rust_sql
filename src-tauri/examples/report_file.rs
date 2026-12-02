//! Runs a report definition file against the sample PostgreSQL and prints problems; with DUMP=dir also
//! writes {report, run} JSON for a page test.
//!   SAMPLE_PW=... cargo run --example report_file -- report.json '{"param":"value"}'
use std::path::PathBuf;
use sqltree_lib::{bridge::Bridge, db::Db, history::History, report::{self, Report}, store::{ConnConfig, Settings}};
#[tokio::main]
async fn main() {
    let mut args = std::env::args().skip(1);
    let r: Report = serde_json::from_str(&std::fs::read_to_string(args.next().unwrap()).unwrap()).unwrap();
    let values: serde_json::Map<String, serde_json::Value> = args.next().map(|v| serde_json::from_str(&v).unwrap()).unwrap_or_default();
    let tmp = std::env::temp_dir().join("sqltree-report-file");
    std::fs::create_dir_all(&tmp).unwrap();
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let db = Db::new(Bridge::new(base.join("../bridge/dist/jdbc-bridge.jar")), History::new(tmp.join("h")), vec![base.join("../bridge/dist/drivers")]);
    let cfg = ConnConfig { id: r.conn_id.clone(), name: "pg".into(), kind: "postgresql".into(), host: "127.0.0.1".into(), port: 25432, database: "shop".into(), user: "shop".into(), env: "dev".into(), auto_commit: true, ..Default::default() };
    db.secrets.remember(&cfg.id, &std::env::var("SAMPLE_PW").unwrap());
    let opts = report::param_options(&db, &cfg, &Settings::default(), &r.params, "test").await;
    for (k, v) in &opts {
        println!("options {k}: {}", match v { Ok(o) => format!("{} items", o.len()), Err(e) => e.clone() });
    }
    let out = report::run(&db, &Settings::default(), &r, &values, None, None, "test", true, |_| Ok(cfg.clone())).await;
    println!("values={:?}\nerror={:?}\nwarnings={:?}", out.values, out.error, out.warnings);
    for d in &out.datasets {
        println!("  {} rows={} {}ms {}", d.name, d.rows.len(), d.elapsed_ms, d.error.clone().unwrap_or_default());
    }
    if let Ok(dir) = std::env::var("DUMP") {
        std::fs::write(format!("{dir}/showcase.json"), serde_json::to_string(&serde_json::json!({ "report": r, "run": out })).unwrap()).unwrap();
    }
}
