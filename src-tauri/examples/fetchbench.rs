//! Large-result timing: SAMPLE_PW=... cargo run --release --example fetchbench [kind] [rows] [maxRows]
use std::path::PathBuf;
use std::time::Instant;

use serde_json::json;
use sqltree_lib::bridge::Bridge;
use sqltree_lib::db::Db;
use sqltree_lib::history::History;
use sqltree_lib::store::ConnConfig;

#[tokio::main]
async fn main() {
    let tmp = std::env::temp_dir().join("sqltree-bench");
    std::fs::create_dir_all(&tmp).unwrap();
    let jar = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../bridge/dist/jdbc-bridge.jar");
    let drivers = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../bridge/dist/drivers");
    let db = Db::new(Bridge::new(jar), History::new(tmp.join("h.jsonl")), vec![drivers]);
    let a: Vec<String> = std::env::args().skip(1).collect();
    let kind = a.first().cloned().unwrap_or("mssql".into());
    let n: u32 = a.get(1).and_then(|x| x.parse().ok()).unwrap_or(30000);
    let page: u32 = a.get(2).and_then(|x| x.parse().ok()).unwrap_or(n);
    let (port, user, sql) = match kind.as_str() {
        "mssql" => (21433, "sa", format!("SELECT TOP {n} * FROM big_orders ORDER BY id")),
        "postgresql" => (25432, "shop", format!("SELECT * FROM big_orders ORDER BY id LIMIT {n}")),
        "mysql" => (23306, "shop", format!("SELECT * FROM big_orders ORDER BY id LIMIT {n}")),
        _ => panic!("kind"),
    };
    let c = ConnConfig {
        id: "b".into(), name: "b".into(), kind: kind.clone(), host: "127.0.0.1".into(), port,
        database: "shop".into(), user: user.into(), env: "dev".into(), auto_commit: true,
        props: if kind == "mssql" { [("trustServerCertificate".to_string(), "true".to_string())].into() } else { Default::default() },
        ..Default::default()
    };
    db.open(&c.id, &c, Some(std::env::var("SAMPLE_PW").unwrap()), false).await.expect("open");
    for round in 0..3 {
        let t = Instant::now();
        let r = db.call(&c.id, "execute", json!({ "sql": sql, "maxRows": page })).await.expect("exec");
        let first = t.elapsed();
        let mut rows = r["results"][0]["rows"].as_array().map_or(0, |v| v.len());
        let mut more = r["results"][0]["hasMore"].as_bool().unwrap_or(false);
        let java_ms = r["elapsedMs"].as_u64().unwrap_or(0); let read_ms = r["readMs"].as_u64().unwrap_or(0);
        while more {
            let f = db.call(&c.id, "fetch", json!({ "maxRows": page })).await.expect("fetch");
            rows += f["rows"].as_array().map_or(0, |v| v.len());
            more = f["hasMore"].as_bool().unwrap_or(false);
        }
        let total = t.elapsed();
        let t2 = Instant::now();
        let bytes = serde_json::to_vec(&r).unwrap().len();
        println!("{kind} round{round}: rows={rows} page={page} first-call={first:?} (java {java_ms}ms, read {read_ms}ms) total={total:?} json={}KB reser={:?}", bytes / 1024, t2.elapsed());
    }
}
