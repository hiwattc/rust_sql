//! Execution plans against the sample DBs (samples/docker-compose.yml + samples/bigdata.sh):
//!   cargo run --example explain [mysql mariadb postgresql mssql oracle]
use std::path::PathBuf;

use sqltree_lib::bridge::Bridge;
use sqltree_lib::db::Db;
use sqltree_lib::history::History;
use sqltree_lib::store::{ConnConfig, Settings};

#[tokio::main]
async fn main() {
    let tmp = std::env::temp_dir().join("sqltree-explain");
    std::fs::create_dir_all(&tmp).unwrap();
    let jar = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../bridge/dist/jdbc-bridge.jar");
    let drivers = std::env::var("SQLTREE_DRIVERS").map(PathBuf::from).unwrap_or(tmp.join("drivers"));
    let db = Db::new(Bridge::new(jar), History::new(tmp.join("history.jsonl")), vec![drivers]);
    let pw = std::env::var("SAMPLE_PW").unwrap_or_default();
    let only: Vec<String> = std::env::args().skip(1).collect();
    let targets = [
        ("mysql", 23306, "shop", "shop"),
        ("mariadb", 23307, "shop", "shop"),
        ("postgresql", 25432, "shop", "shop"),
        ("mssql", 21433, "shop", "sa"),
        ("oracle", 21521, "FREEPDB1", "app"),
    ];
    let sql = "SELECT b.customer, COUNT(*) AS cnt, SUM(b.amount) AS total FROM big_orders b WHERE b.status = 'PAID' AND b.category = '도서' GROUP BY b.customer ORDER BY total DESC";
    for (kind, port, database, user) in targets {
        if !only.is_empty() && !only.iter().any(|o| o == kind) {
            continue;
        }
        let c = ConnConfig {
            id: format!("ex-{kind}"),
            name: kind.into(),
            kind: kind.into(),
            host: "127.0.0.1".into(),
            port,
            database: database.into(),
            user: user.into(),
            env: "dev".into(),
            auto_commit: true,
            props: if kind == "mssql" { [("trustServerCertificate".to_string(), "true".to_string())].into() } else { Default::default() },
            ..Default::default()
        };
        if let Err(e) = db.open(&c.id, &c, Some(pw.clone()), true).await {
            println!("== {kind}: open failed: {}", e.user_message);
            continue;
        }
        for actual in [false, true] {
            println!("\n===== {kind} actual={actual}");
            match sqltree_lib::explain::explain(&db, &c.id, &c, &Settings::default(), sql, actual).await {
                Ok(p) => {
                    if let Ok(dir) = std::env::var("PLAN_JSON_DIR") {
                        std::fs::write(format!("{dir}/plan-{kind}-{actual}.json"), serde_json::to_string(&p).unwrap()).unwrap();
                    }
                    println!("{}", p.raw.lines().take(30).collect::<Vec<_>>().join("\n"));
                    for n in &p.nodes { println!("   node d={} op={} obj={} rows={:?} act={:?}", n.depth, n.op, n.object, n.rows, n.actual_rows); }
                    println!("-- nodes {} cost {:?} ms {:?} notes {:?}", p.nodes.len(), p.total_cost, p.total_ms, p.notes);
                    for a in &p.advice {
                        println!("  [{}] {} :: {}{}", a.level, a.title, a.detail.chars().take(90).collect::<String>(), a.fix.as_ref().map(|f| format!("\n        fix: {f}")).unwrap_or_default());
                    }
                }
                Err(e) => println!("ERR {} ({})", e.user_message, e.detail),
            }
        }
        // A change statement: estimate only (never runs).
        let p = sqltree_lib::explain::explain(&db, &c.id, &c, &Settings::default(), "DELETE FROM big_orders WHERE memo = 'x'", false).await;
        println!("-- delete estimate: {}", p.map(|p| format!("{} nodes, {} advice", p.nodes.len(), p.advice.len())).unwrap_or_else(|e| e.user_message));
        let p = sqltree_lib::explain::explain(&db, &c.id, &c, &Settings::default(), "DELETE FROM big_orders WHERE memo = 'x'", true).await;
        println!("-- delete actual: {}", p.map(|_| "RAN?!".to_string()).unwrap_or_else(|e| e.user_message));
        db.close(&c.id).await;
    }
    db.bridge.stop().await;
}
