//! Runs a sample report against the OrbStack sample DBs: SAMPLE_PW=... cargo run --example report [kinds]
use std::path::PathBuf;

use serde_json::{Map, json};
use sqltree_lib::bridge::Bridge;
use sqltree_lib::db::Db;
use sqltree_lib::history::History;
use sqltree_lib::report::{self, Dataset, Param, Report};
use sqltree_lib::store::{ConnConfig, Settings};

#[tokio::main]
async fn main() {
    let tmp = std::env::temp_dir().join("sqltree-report-ex");
    std::fs::create_dir_all(&tmp).unwrap();
    let jar = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../bridge/dist/jdbc-bridge.jar");
    let drivers = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../bridge/dist/drivers");
    let db = Db::new(Bridge::new(jar), History::new(tmp.join("h.jsonl")), vec![drivers]);
    let pw = std::env::var("SAMPLE_PW").unwrap();
    let only: Vec<String> = std::env::args().skip(1).collect();
    // (kind, port, db, user, month expr, date filter column)
    let targets = [
        ("mssql", 21433, "shop", "sa", "FORMAT(created_at, 'yyyy-MM')"),
        ("postgresql", 25432, "shop", "shop", "to_char(created_at, 'YYYY-MM')"),
        ("mysql", 23306, "shop", "shop", "DATE_FORMAT(created_at, '%Y-%m')"),
        ("oracle", 21521, "FREEPDB1", "app", "TO_CHAR(created_at, 'YYYY-MM')"),
    ];
    // REPORT_DUMP=dir: a showcase report on PostgreSQL, written as {report, run} JSON for a page test.
    if let Ok(dir) = std::env::var("REPORT_DUMP") {
        let cfg = ConnConfig {
            id: "pg1".into(), name: "pg".into(), kind: "postgresql".into(), host: "127.0.0.1".into(), port: 25432, database: "shop".into(), user: "shop".into(),
            env: "dev".into(), auto_commit: true, ..Default::default()
        };
        db.secrets.remember(&cfg.id, &pw);
        let r = Report {
            name: "월간 매출 리포트".into(),
            description: "big_orders 기준".into(),
            conn_id: cfg.id.clone(),
            params: vec![
                Param { name: "시작일".into(), kind: "date".into(), default: "2024-01-01".into(), required: true, ..Default::default() },
                Param { name: "끝일".into(), kind: "date".into(), default: "2024-07-01".into(), ..Default::default() },
            ],
            datasets: vec![
                Dataset { name: "요약".into(), sql: "SELECT COUNT(*) AS 주문수, SUM(amount) AS 매출, AVG(amount) AS 평균, SUM(CASE WHEN status='CANCELLED' THEN 1 ELSE 0 END)::numeric / COUNT(*) AS 취소율 FROM big_orders WHERE created_at >= :시작일 AND created_at < :끝일".into(), ..Default::default() },
                Dataset { name: "월별".into(), sql: "SELECT to_char(created_at,'YYYY-MM') AS 월, SUM(amount) FILTER (WHERE status<>'CANCELLED') AS 매출, SUM(amount) FILTER (WHERE status='CANCELLED') AS 취소 FROM big_orders WHERE created_at >= :시작일 AND created_at < :끝일 GROUP BY 1 ORDER BY 1".into(), ..Default::default() },
                Dataset { name: "분류별".into(), sql: "SELECT category AS 분류, SUM(amount) AS 매출 FROM big_orders WHERE created_at >= :시작일 AND created_at < :끝일 GROUP BY 1 ORDER BY 2 DESC".into(), ..Default::default() },
                Dataset { name: "상태별".into(), sql: "SELECT category AS 분류, status AS 상태, COUNT(*) AS 건수, SUM(amount) AS 금액 FROM big_orders WHERE created_at >= :시작일 AND created_at < :끝일 GROUP BY 1,2 ORDER BY 1,2".into(), ..Default::default() },
            ],
            template: r#"<h1>{{ report.name }}</h1>
<p class="muted">{{ params.시작일 }} ~ {{ params.끝일 }} · {{ report.description }} · 생성 {{ now() }}</p>
<div class="kpis">
  <div class="kpi"><span>주문 수</span><b>{{ 요약.first.주문수 | number }}</b></div>
  <div class="kpi"><span>매출</span><b>{{ 요약.first.매출 | number }}</b><small>원</small></div>
  <div class="kpi"><span>평균 주문액</span><b>{{ 요약.first.평균 | number(1) }}</b></div>
  <div class="kpi"><span>취소율</span><b>{{ 요약.first.취소율 | pct }}</b></div>
</div>
<h2>월별 추이</h2>
<div class="grid-2">
  <div data-chart="stacked" data-ds="월별" data-x="월" data-y="매출,취소" data-title="월별 매출·취소 (누적)"></div>
  <div data-chart="line" data-ds="월별" data-x="월" data-y="매출" data-title="월별 매출"></div>
</div>
<div class="grid-3">
  <div data-chart="donut" data-ds="분류별" data-label="분류" data-value="매출" data-title="분류별 비중"></div>
  <div data-chart="hbar" data-ds="분류별" data-x="분류" data-y="매출" data-title="분류별 매출"></div>
  <div data-chart="area" data-ds="월별" data-x="월" data-y="취소" data-title="취소 금액"></div>
</div>
<h2>분류·상태별</h2>
<div data-table data-ds="상태별" data-cols="분류,상태,건수,금액:금액(원)" data-total="건수,금액" data-group="분류" data-sort></div>
<table class="rp"><thead><tr><th>월</th><th class="num">매출</th></tr></thead><tbody>
{% for r in 월별.rows %}<tr><td>{{ r.월 }}</td><td class="num">{{ r.매출 | number }}</td></tr>{% endfor %}
</tbody></table>
<script>document.body.innerHTML='HACKED'</script><img src="http://example.com/x.png"><a href="http://example.com">외부 링크</a>"#.into(),
            ..Default::default()
        };
        let look = |_: &str| Ok(cfg.clone());
        let out = report::run(&db, &Settings::default(), &r, &Map::new(), None, None, "test", false, look).await;
        std::fs::write(format!("{dir}/showcase.json"), serde_json::to_string(&json!({ "report": r, "run": out })).unwrap()).unwrap();
        println!("dumped: warnings={:?} err={:?}", out.warnings, out.error);
        return;
    }
    for (kind, port, database, user, month) in targets {
        if !only.is_empty() && !only.iter().any(|o| o == kind) {
            continue;
        }
        let cfg = ConnConfig {
            id: format!("{kind}1"), name: kind.into(), kind: kind.into(), host: "127.0.0.1".into(), port, database: database.into(), user: user.into(),
            env: "dev".into(), auto_commit: true,
            props: if kind == "mssql" { [("trustServerCertificate".to_string(), "true".to_string())].into() } else { Default::default() },
            ..Default::default()
        };
        db.secrets.remember(&cfg.id, &pw);
        let q = |s: &str| if kind == "oracle" { format!("\"{s}\"") } else { s.to_string() };
        let r = Report {
            name: format!("{kind} 월별 매출"),
            conn_id: cfg.id.clone(),
            params: vec![
                Param { name: "시작일".into(), kind: "date".into(), default: "2024-01-01".into(), required: true, ..Default::default() },
                Param { name: "끝일".into(), kind: "date".into(), default: "2024-03-31".into(), ..Default::default() },
                Param { name: "분류".into(), kind: "multi".into(), ..Default::default() },
                Param { name: "상태".into(), kind: "select".into(), ..Default::default() },
            ],
            datasets: vec![
                Dataset {
                    name: "월별".into(),
                    sql: format!(
                        "SELECT {month} AS {m}, COUNT(*) AS {c}, SUM(amount) AS {a} FROM big_orders WHERE created_at >= :시작일 AND created_at < :끝일 [[ AND category IN (:분류) ]] [[ AND status = :상태 ]] GROUP BY {month} ORDER BY 1",
                        m = q("월"), c = q("주문수"), a = q("매출")
                    ),
                    ..Default::default()
                },
                Dataset { name: "분류별".into(), sql: format!("SELECT category AS {}, SUM(amount) AS {} FROM big_orders WHERE created_at >= :시작일 GROUP BY category ORDER BY 2 DESC", q("분류"), q("매출")), ..Default::default() },
            ],
            template: "<h1>{{ report.name }}</h1><p>{{ params.시작일 }}~{{ params.끝일 }} {{ params.분류|join(',') }}</p>{% for r in 월별.rows %}<p>{{ r.월 }} {{ r.주문수|number }} {{ r.매출|number(2) }}</p>{% endfor %}<b>{{ 월별.rows|sum(attribute='매출')|number }}</b><div data-chart=\"bar\" data-ds=\"월별\" data-x=\"월\" data-y=\"매출\"></div><div data-chart=\"pie\" data-ds=\"분류별\" data-label=\"분류\" data-value=\"매출\"></div>".into(),
            ..Default::default()
        };
        let st = Settings::default();
        let look = |_: &str| Ok(cfg.clone());
        for given in [json!({}), json!({ "분류": ["도서", "식품"], "상태": "PAID" })] {
            let out = report::run(&db, &st, &r, given.as_object().unwrap(), None, None, "test", false, look).await;
            println!("== {kind} params={given}");
            for d in &out.datasets {
                println!("  {} rows={} cols={:?} exec={}ms read={}ms err={:?}", d.name, d.rows.len(), d.columns, d.exec_ms, d.read_ms, d.error);
            }
            println!("  used={:?} warnings={:?} renderErr={:?} renderMs={}", out.used, out.warnings, out.error, out.render_ms);
            println!("  html: {}", out.html.chars().take(260).collect::<String>());
        }
        let opts = report::param_options(&db, &cfg, &st, &[Param { name: "분류".into(), kind: "multi".into(), options_sql: "SELECT DISTINCT category FROM big_orders ORDER BY 1".into(), ..Default::default() }], "test").await;
        println!("  options={opts:?}");
        // A write is refused.
        let bad = Report { datasets: vec![Dataset { name: "x".into(), sql: "DELETE FROM big_orders WHERE id = :id".into(), ..Default::default() }], params: vec![Param { name: "id".into(), kind: "number".into(), default: "1".into(), ..Default::default() }], ..r.clone() };
        let out = report::run(&db, &st, &bad, &Map::new(), None, None, "test", false, look).await;
        println!("  delete -> {:?}", out.datasets[0].error);
    }
}
