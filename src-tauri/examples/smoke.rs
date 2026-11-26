//! Backend smoke test without the window: downloads drivers, connects, runs scripts through
//! the danger guard. Read-only against the target DBs (temporary tables only).
//!
//!   SMOKE_PG="host:port/db user" SMOKE_PG_PW=... SMOKE_MY="host:port/db user" SMOKE_MY_PW=... \
//!     cargo run --example smoke
use std::path::PathBuf;

use serde_json::json;
use sqltree_lib::bridge::Bridge;
use sqltree_lib::db::{Db, Outcome};
use sqltree_lib::guard;
use sqltree_lib::history::History;
use sqltree_lib::store::{ConnConfig, Settings};

fn cfg(kind: &str, spec: &str) -> ConnConfig {
    let (addr, user) = spec.split_once(' ').expect("host:port/db user");
    let (hp, db) = addr.split_once('/').unwrap();
    let (host, port) = hp.split_once(':').unwrap();
    ConnConfig {
        id: format!("smoke-{kind}"),
        name: format!("smoke {kind}"),
        kind: kind.into(),
        host: host.into(),
        port: port.parse().unwrap(),
        database: db.into(),
        user: user.into(),
        env: "prd".into(),
        auto_commit: true,
        mcp_allowed: true,
        ..Default::default()
    }
}

#[tokio::main]
async fn main() {
    let tmp = std::env::temp_dir().join("sqltree-smoke");
    std::fs::create_dir_all(&tmp).unwrap();
    let jar = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../bridge/dist/jdbc-bridge.jar");
    let bridge = Bridge::new(jar);
    println!("java: {:?}", bridge.java_path());
    let db = Db::new(bridge, History::new(tmp.join("history.jsonl")), vec![tmp.join("drivers")]);
    println!("ping: {:?}", db.bridge.call("ping", json!({})).await);

    for (kind, var) in [("postgresql", "SMOKE_PG"), ("mysql", "SMOKE_MY"), ("mariadb", "SMOKE_MARIA"), ("oracle", "SMOKE_ORA"), ("mssql", "SMOKE_MS")] {
        let Ok(spec) = std::env::var(var) else { continue };
        let pw = std::env::var(format!("{var}_PW")).unwrap_or_default();
        let def = sqltree_lib::drivers::def(kind).unwrap();
        if sqltree_lib::drivers::jars(&db.driver_dirs, kind).is_empty() {
            for m in def.maven {
                let dest = tmp.join("drivers").join(kind).join(sqltree_lib::drivers::file_name(m));
                let r = db.bridge.call("download", json!({"url": format!("{}{m}", sqltree_lib::drivers::MAVEN), "dest": dest.display().to_string()})).await;
                println!("download {m}: {r:?}");
            }
        }
        let c = cfg(kind, &spec);
        let o = db.open(&c.id, &c, Some(pw), true).await.expect("open");
        println!("\n== {kind}: {}", o.info);
        let st = Settings::default();
        let script = match kind {
            "oracle" => "select 1 as a, 'x;y' as b, sysdate, systimestamp from dual;\nbegin\n  null; -- inner ;\nend;\n/\nselect count(*) from user_tables;\ncreate table smoke_t (id number, name varchar2(20), created date default sysdate);\ninsert into smoke_t (id, name) values (1, '한글');\ndelete from smoke_t where id = 1;\ndrop table smoke_t",
            "mssql" => "select 1 as a, 'x;y' as b, getdate() as now_;\nGO\ncreate table #smoke_t (id int, name nvarchar(20)); insert into #smoke_t values (1, N'한글'); select * from #smoke_t; delete from #smoke_t;",
            _ => "select 1 as a, 'x;y' as b; -- comment\nselect count(*) from information_schema.tables;\ncreate temporary table smoke_t (id int); insert into smoke_t values (1),(2); delete from smoke_t;",
        };
        let stmts = guard::analyze(script, guard::Dialect::from_kind(kind));
        for s in &stmts {
            println!("  [{:?}] {} :: {}", s.risk, s.verb, s.sql.replace('\n', " "));
        }
        match db.check(&c, &st, &stmts) {
            Some(Outcome::NeedsConfirm { strong, checked, .. }) => println!("  -> needs confirm (strong={strong}, {} stmts)", checked.len()),
            other => println!("  -> check: {other:?}"),
        }
        let out = db.run(&c.id, &c, &stmts, 100, 0, true, "smoke", |i, n| println!("  progress {i}/{n}")).await.unwrap();
        if let Outcome::Done { items, .. } = out {
            for it in items {
                println!("  ok={} {} {}ms {}", it.ok, it.verb, it.elapsed_ms, it.error.unwrap_or_else(|| it.results.to_string().chars().take(160).collect()));
            }
        }
        let cat_mode = kind == "mysql" || kind == "mariadb";
        let schema = match kind { "oracle" => c.user.to_uppercase(), "mssql" => "dbo".into(), _ => "public".into() };
        let (cat, sch) = if cat_mode { (c.database.clone(), String::new()) } else { (String::new(), schema) };
        let sch_list = db.meta(&c.id, if cat_mode { "meta_catalogs" } else { "meta_schemas" }, json!({})).await;
        println!("  schemas: {}", sch_list.map(|v| v.to_string().chars().take(200).collect::<String>()).unwrap_or_else(|e| e.user_message));
        let tables = db.meta(&c.id, "meta_tables", json!({"catalog": cat, "schema": sch, "types": ["TABLE"]})).await.unwrap();
        println!("  tables: {tables}");
        if let Some(t) = tables[0]["name"].as_str() {
            let ddl = db.ddl(&c.id, kind, &cat, &sch, t, false).await;
            println!("  ddl: {ddl:?}");
        }
        // Cursor paging.
        let r = db.call(&c.id, "execute", json!({"sql": if kind=="oracle" {"select * from all_objects"} else {"select * from information_schema.columns"}, "maxRows": 5})).await.unwrap();
        println!("  page1 rows={} hasMore={}", r["results"][0]["rows"].as_array().unwrap().len(), r["results"][0]["hasMore"]);
        let f = db.call(&c.id, "fetch", json!({"maxRows": 7})).await.unwrap();
        println!("  page2 rows={} hasMore={}", f["rows"].as_array().unwrap().len(), f["hasMore"]);
        db.close(&c.id).await;
    }
    println!("history: {}", db.history.list(5, None, None, None).len());
}
