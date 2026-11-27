//! Monitor against the sample DBs with a real lock wait: session A updates a row without
//! committing, session B waits for it; the monitor must show the wait, then end A.
//!   SAMPLE_PW=... cargo run --example monitor [mysql mariadb postgresql mssql oracle]
use std::path::PathBuf;
use std::sync::Arc;

use serde_json::json;
use sqltree_lib::bridge::Bridge;
use sqltree_lib::db::Db;
use sqltree_lib::history::History;
use sqltree_lib::store::{ConnConfig, Settings};

#[tokio::main]
async fn main() {
    let tmp = std::env::temp_dir().join("sqltree-monitor");
    std::fs::create_dir_all(&tmp).unwrap();
    let jar = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../bridge/dist/jdbc-bridge.jar");
    let drivers = std::env::var("SQLTREE_DRIVERS").map(PathBuf::from).unwrap_or(tmp.join("drivers"));
    let db = Arc::new(Db::new(Bridge::new(jar), History::new(tmp.join("history.jsonl")), vec![drivers]));
    let pw = std::env::var("SAMPLE_PW").unwrap_or_default();
    // LIMITED=1: the sample's ordinary accounts (no monitoring privileges).
    let limited = std::env::var("LIMITED").is_ok();
    let only: Vec<String> = std::env::args().skip(1).collect();
    // (kind, port, database, monitor account, table for the lock test)
    let targets = [
        ("mysql", 23306, "shop", if limited { "shop" } else { "root" }, "customers"),
        ("mariadb", 23307, "shop", if limited { "shop" } else { "root" }, "customers"),
        ("postgresql", 25432, "shop", "shop", "customers"),
        ("mssql", 21433, "shop", "sa", "customers"),
        ("oracle", 21521, "FREEPDB1", if limited { "app" } else { "system" }, "app.customers"),
    ];
    for (kind, port, database, user, table) in targets {
        if !only.is_empty() && !only.iter().any(|o| o == kind) {
            continue;
        }
        let mk = |id: &str, user: &str| ConnConfig {
            id: format!("{kind}-{id}"),
            name: format!("{kind} {id}"),
            kind: kind.into(),
            host: "127.0.0.1".into(),
            port,
            database: database.into(),
            user: user.into(),
            env: "dev".into(),
            auto_commit: false,
            props: if kind == "mssql" { [("trustServerCertificate".to_string(), "true".to_string())].into() } else { Default::default() },
            ..Default::default()
        };
        let mon = mk("mon", user);
        let (a, b) = (mk("a", user), mk("b", user));
        println!("\n===== {kind}");
        for c in [&a, &b] {
            db.open(&c.id, c, Some(pw.clone()), false).await.expect("open");
        }
        db.secrets.remember(&mon.id, &pw);
        let upd = format!("UPDATE {table} SET city = city WHERE id = 1");
        db.call(&a.id, "execute", json!({ "sql": upd, "maxRows": 1, "timeoutSec": 30 })).await.expect("A update");
        let (db2, bid, upd2) = (db.clone(), b.id.clone(), upd.clone());
        let waiter = tokio::spawn(async move { db2.call(&bid, "execute", json!({ "sql": upd2, "maxRows": 1, "timeoutSec": 40 })).await });
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;

        let snap = sqltree_lib::monitor::snapshot(&db, &mon, &Settings::default(), true).await.expect("snapshot");
        if let Ok(dir) = std::env::var("SNAP_DIR") {
            std::fs::write(format!("{dir}/snap-{kind}.json"), serde_json::to_string(&snap).unwrap()).unwrap();
        }
        println!("summary {:?} ({}ms) actions {:?}", snap.summary, snap.elapsed_ms, snap.actions);
        let mut blocker = None;
        for s in &snap.sections {
            println!("  [{}] rows={} cols={}{}", s.id, s.rows.len(), s.columns.join(","), s.error.as_ref().map(|e| format!("\n     ERR {e}")).unwrap_or_default());
            for r in s.rows.iter().take(3) {
                println!("     {}", r.iter().map(|v| v.to_string().chars().take(40).collect::<String>()).collect::<Vec<_>>().join(" | "));
            }
            if s.id == "waits" {
                let i = s.columns.iter().position(|c| c == "blocking_session");
                blocker = i.and_then(|i| s.rows.first().map(|r| r[i].as_str().map(String::from).unwrap_or_else(|| r[i].to_string())));
            }
        }
        match blocker {
            Some(sid) => {
                let r = sqltree_lib::monitor::kill(&db, &mon, &Settings::default(), &sid, "kill", true).await;
                println!("  kill {sid}: {:?}", r.map_err(|e| e.user_message));
                let w = tokio::time::timeout(std::time::Duration::from_secs(20), waiter).await;
                println!("  waiter after kill: {}", match w { Ok(Ok(Ok(_))) => "UPDATE 진행됨".to_string(), Ok(Ok(Err(e))) => format!("error {}", e.user_message), _ => "still waiting".into() });
            }
            None => println!("  !! no blocking session found"),
        }
        for k in [&a.id, &b.id, &format!("mon:{}", mon.id)] {
            let _ = db.call(k, "rollback", json!({})).await;
            db.close(k).await;
        }
    }
    db.bridge.stop().await;
}
