//! Execution plans: EXPLAIN for each database, normalized into one tree, plus rule-based tuning
//! advice (full scans, sorts that spill, lookups, implicit conversions, stale statistics, …).
//!
//! - estimate: the optimizer's plan only — the statement does not run (any statement kind).
//! - actual: the statement runs and is measured (rows thrown away). Only for reads (SELECT).
//!   Oracle/Tibero: estimate only.
//!
//! Every SQL text sent here goes through `guard::analyze` → `Db::check` like the editor's.
//! The one exception is the statement under SQL Server's `SET SHOWPLAN_ALL ON`, which the
//! server only compiles; it is still analyzed, and refused when the policy would block it.

use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;
use serde_json::{Value, json};

use crate::db::{Db, Outcome};
use crate::error::AppError;
use crate::guard::{self, Risk};
use crate::store::{ConnConfig, Settings};

/// Rows at which a scan is "big".
const BIG: f64 = 10_000.0;
/// Rows at which a scan is worth a mention.
const MID: f64 = 1_000.0;

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanNode {
    pub depth: usize,
    pub op: String,
    pub object: String,
    pub detail: String,
    /// Estimated rows (per execution).
    pub rows: Option<f64>,
    pub cost: Option<f64>,
    /// Measured rows (per execution) and executions, time in ms (all executions, inclusive).
    pub actual_rows: Option<f64>,
    pub loops: Option<f64>,
    pub actual_ms: Option<f64>,
    /// "high" | "mid" | "low" when an advice points at this node.
    pub flag: String,
    #[serde(skip)]
    facts: Facts,
}

/// What the rules look at, filled by each database's parser.
#[derive(Debug, Clone, Default)]
struct Facts {
    full_scan: bool,
    index_full_scan: bool,
    /// Table name (and schema/owner when known) and the alias the query uses for it.
    table: String,
    schema: String,
    /// Rows the scan reads (not what it returns), when known.
    scanned: Option<f64>,
    alias: String,
    filter: String,
    removed: Option<f64>,
    lookup: bool,
    sort_spill: bool,
    hash_spill: bool,
    filesort: bool,
    temporary: bool,
    join_buffer: bool,
    dependent: bool,
    cartesian: bool,
    implicit_conv: bool,
    possible_keys: Option<String>,
    warnings: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Advice {
    /// "high" | "mid" | "low"
    pub level: &'static str,
    pub title: String,
    pub detail: String,
    /// Suggested SQL (an index, statistics refresh, rewrite hint).
    pub fix: Option<String>,
    pub node: Option<usize>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    pub kind: String,
    pub actual: bool,
    pub sql: String,
    pub nodes: Vec<PlanNode>,
    /// The database's own text form (or one built from the nodes).
    pub raw: String,
    pub advice: Vec<Advice>,
    pub notes: Vec<String>,
    pub total_cost: Option<f64>,
    pub total_ms: Option<f64>,
    pub elapsed_ms: i64,
}

struct Step {
    sql: String,
    /// A failure here is not an error (an older server without that EXPLAIN form).
    optional: bool,
    /// Runs even after an earlier step failed (turning a session option back off).
    cleanup: bool,
    /// Read past maxRows and keep going to later result sets.
    drain: bool,
    /// Only compiled by the server (SQL Server SHOWPLAN): checked as a read.
    compile_only: bool,
}

fn step(sql: impl Into<String>) -> Step {
    Step { sql: sql.into(), optional: false, cleanup: false, drain: false, compile_only: false }
}

const EXPLAINABLE: [&str; 9] = ["SELECT", "WITH", "INSERT", "UPDATE", "DELETE", "MERGE", "REPLACE", "UPSERT", "VALUES"];

fn steps(kind: &str, sql: &str, actual: bool, tag: &str) -> Result<Vec<Step>, AppError> {
    Ok(match kind {
        "mysql" if actual => vec![step(format!("EXPLAIN {sql}")), step(format!("EXPLAIN ANALYZE {sql}"))],
        "mysql" => vec![step(format!("EXPLAIN {sql}")), Step { optional: true, ..step(format!("EXPLAIN FORMAT=TREE {sql}")) }],
        "mariadb" if actual => vec![step(format!("ANALYZE {sql}"))],
        "mariadb" => vec![step(format!("EXPLAIN {sql}"))],
        "postgresql" if actual => vec![step(format!("EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) {sql}"))],
        "postgresql" => vec![step(format!("EXPLAIN (FORMAT JSON) {sql}"))],
        "mssql" if actual => vec![
            step("SET STATISTICS PROFILE ON"),
            Step { drain: true, ..step(sql) },
            Step { cleanup: true, ..step("SET STATISTICS PROFILE OFF") },
        ],
        "mssql" => vec![
            step("SET SHOWPLAN_ALL ON"),
            Step { compile_only: true, ..step(sql) },
            Step { cleanup: true, ..step("SET SHOWPLAN_ALL OFF") },
        ],
        "oracle" | "tibero" if actual => {
            return Err(AppError::new("Oracle/Tibero는 예상 실행 계획만 볼 수 있습니다.", "actual plan unsupported"));
        }
        "oracle" | "tibero" => vec![
            step(format!("EXPLAIN PLAN SET STATEMENT_ID = '{tag}' FOR {sql}")),
            step(format!(
                "SELECT id, parent_id, depth, operation, options, object_owner, object_name, cost, cardinality, bytes, access_predicates, filter_predicates \
                 FROM plan_table WHERE statement_id = '{tag}' ORDER BY id"
            )),
            Step { optional: true, ..step(format!("SELECT plan_table_output FROM TABLE(DBMS_XPLAN.DISPLAY('PLAN_TABLE', '{tag}', 'TYPICAL'))")) },
        ],
        k => return Err(AppError::new(format!("이 DB 종류({k})는 실행 계획을 지원하지 않습니다."), k.to_string())),
    })
}

/// Explains the one statement in `sql` on the open connection `key`.
pub async fn explain(db: &Db, key: &str, cfg: &ConnConfig, st: &Settings, sql: &str, actual: bool) -> Result<Plan, AppError> {
    let dialect = crate::db::dialect(cfg);
    let list = guard::analyze(sql, dialect);
    let stmt = match list.as_slice() {
        [] => return Err(AppError::new("실행 계획을 볼 SQL이 없습니다.", "empty")),
        [s] => s.clone(),
        _ => return Err(AppError::new("실행 계획은 한 문장씩 볼 수 있습니다. 문장 하나에 커서를 두거나 선택하세요.", "many statements")),
    };
    let verb = stmt.verb.split_whitespace().next().unwrap_or("").to_uppercase();
    if !EXPLAINABLE.contains(&verb.as_str()) {
        return Err(AppError::new("실행 계획은 SELECT · INSERT · UPDATE · DELETE · MERGE 문장만 볼 수 있습니다.", verb));
    }
    if actual && stmt.risk > Risk::Read {
        return Err(AppError::new(
            "실제 실행 계획은 조회(SELECT) 문장만 볼 수 있습니다 (문장이 실제로 실행되기 때문). 변경 문장은 예상 계획으로 보세요.",
            format!("{:?}", stmt.risk),
        ));
    }
    let tag = format!("sqltree_{}", crate::store::new_id().chars().filter(char::is_ascii_alphanumeric).take(12).collect::<String>());
    let plan_steps = steps(&cfg.kind, &stmt.sql, actual, &tag)?;
    // The policy applies to every text sent, the explained statement included.
    for s in &plan_steps {
        let parsed = guard::analyze(&s.sql, dialect);
        if parsed.len() != 1 {
            return Err(AppError::new("실행 계획 문장을 만들지 못했습니다.", s.sql.clone()));
        }
        let mut checked = parsed;
        if s.compile_only {
            checked[0].risk = Risk::Read;
        }
        match db.check(cfg, st, &checked) {
            None => {}
            Some(Outcome::Blocked { reason, .. }) => return Err(AppError::new(reason, "blocked")),
            Some(_) => return Err(AppError::new("확인이 필요한 문장이라 실행 계획을 자동으로 볼 수 없습니다.", "needs confirm")),
        }
    }
    let t0 = std::time::Instant::now();
    let mut outs: Vec<Option<Value>> = Vec::new();
    let mut failure: Option<AppError> = None;
    for s in &plan_steps {
        if failure.is_some() && !s.cleanup {
            outs.push(None);
            continue;
        }
        let r = db
            .call(key, "execute", json!({ "sql": s.sql, "maxRows": 5000, "timeoutSec": st.query_timeout_sec, "drainRows": s.drain }))
            .await;
        match r {
            Ok(v) => outs.push(Some(v)),
            Err(e) => {
                outs.push(None);
                if !s.optional && !s.cleanup && failure.is_none() {
                    failure = Some(AppError::new(format!("실행 계획을 가져오지 못했습니다: {}", e.user_message), e.detail));
                }
            }
        }
    }
    if let Some(e) = failure {
        return Err(e);
    }
    let mut plan = parse(&cfg.kind, actual, &outs)?;
    table_sizes(db, key, cfg, st, &mut plan.nodes).await;
    plan.sql = stmt.sql.clone();
    plan.elapsed_ms = t0.elapsed().as_millis() as i64;
    if actual {
        plan.notes.push("문장을 실제로 실행해 측정했습니다 (결과 행은 버렸습니다).".into());
    }
    plan.advice = advise(&cfg.kind, &stmt.sql, &mut plan.nodes, actual);
    if plan.raw.trim().is_empty() {
        plan.raw = render(&plan.nodes);
    }
    Ok(plan)
}

/// Full scans whose read count the plan does not tell (SQL Server, Oracle, PostgreSQL
/// estimates): the table's row count from the catalog, best effort.
async fn table_sizes(db: &Db, key: &str, cfg: &ConnConfig, st: &Settings, nodes: &mut [PlanNode]) {
    let q = |s: &str| s.replace('\'', "''");
    let mut done: Vec<(String, String, Option<f64>)> = Vec::new();
    for n in nodes.iter_mut().filter(|n| n.facts.full_scan && n.facts.scanned.is_none() && !n.facts.table.is_empty()).take(8) {
        let (schema, table) = (n.facts.schema.clone(), n.facts.table.clone());
        if let Some((_, _, v)) = done.iter().find(|(s, t, _)| *s == schema && *t == table) {
            n.facts.scanned = *v;
            continue;
        }
        let full = if schema.is_empty() { table.clone() } else { format!("{schema}.{table}") };
        let sql = match cfg.kind.as_str() {
            "postgresql" => format!("SELECT reltuples::bigint FROM pg_class WHERE oid = to_regclass('{}')", q(&full)),
            "mssql" => format!("SELECT SUM(p.rows) FROM sys.partitions p WHERE p.object_id = OBJECT_ID(N'{}') AND p.index_id IN (0, 1)", q(&full)),
            "oracle" | "tibero" => format!(
                "SELECT num_rows FROM all_tables WHERE owner = {} AND table_name = '{}'",
                if schema.is_empty() { "USER".to_string() } else { format!("'{}'", q(&schema)) },
                q(&table)
            ),
            _ => continue,
        };
        let stmts = guard::analyze(&sql, crate::db::dialect(cfg));
        if stmts.len() != 1 || db.check(cfg, st, &stmts).is_some() {
            continue;
        }
        let v = match db.call(key, "execute", json!({ "sql": sql, "maxRows": 1, "timeoutSec": 10 })).await {
            Ok(v) => tables(&Some(v)).first().and_then(|t| t.rows.first().and_then(|r| r.first()).and_then(num)).filter(|x| *x >= 0.0),
            Err(_) => None,
        };
        n.facts.scanned = v;
        done.push((schema, table, v));
    }
}

// ---------- result sets ----------

struct Table {
    cols: Vec<String>,
    rows: Vec<Vec<Value>>,
}

impl Table {
    fn idx(&self, name: &str) -> Option<usize> {
        self.cols.iter().position(|c| c.eq_ignore_ascii_case(name))
    }
    fn s(&self, row: &[Value], name: &str) -> String {
        self.idx(name).and_then(|i| row.get(i)).map(cell).unwrap_or_default()
    }
    fn n(&self, row: &[Value], name: &str) -> Option<f64> {
        self.idx(name).and_then(|i| row.get(i)).and_then(num)
    }
}

fn cell(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        v => v.to_string(),
    }
}

fn num(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// Row result sets of one bridge `execute` answer.
fn tables(v: &Option<Value>) -> Vec<Table> {
    let Some(v) = v else { return vec![] };
    v["results"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter(|r| r["type"] == "rows")
                .map(|r| Table {
                    cols: r["columns"].as_array().map(|c| c.iter().map(|x| cell(&x["name"])).collect()).unwrap_or_default(),
                    rows: r["rows"].as_array().map(|rs| rs.iter().map(|row| row.as_array().cloned().unwrap_or_default()).collect()).unwrap_or_default(),
                })
                .collect()
        })
        .unwrap_or_default()
}

fn first_table(v: &Option<Value>) -> Result<Table, AppError> {
    tables(v).into_iter().next().ok_or_else(|| AppError::new("DB가 실행 계획을 돌려주지 않았습니다.", "no rows"))
}

/// All cells of a one-column result, as lines.
fn text_of(t: &Table) -> String {
    t.rows.iter().map(|r| r.iter().map(cell).collect::<Vec<_>>().join(" ")).collect::<Vec<_>>().join("\n")
}

fn parse(kind: &str, actual: bool, outs: &[Option<Value>]) -> Result<Plan, AppError> {
    let mut plan = Plan { kind: kind.to_string(), actual, ..Default::default() };
    match kind {
        "mysql" | "mariadb" => {
            let classic = first_table(&outs[0])?;
            let mut nodes = mysql_table(&classic);
            plan.raw = grid_text(&classic);
            if let Some(tree) = outs.get(1).map(tables).and_then(|t| t.into_iter().next()) {
                let text = text_of(&tree);
                let tree_nodes = mysql_tree(&text);
                if !tree_nodes.is_empty() {
                    // The tree has costs, filters and (actual) timings; keep the classic facts too.
                    plan.raw = format!("{text}\n\n{}", plan.raw);
                    let classic_nodes = std::mem::take(&mut nodes);
                    nodes = merge_mysql(classic_nodes, tree_nodes);
                }
            }
            plan.total_cost = nodes.iter().find_map(|n| n.cost);
            plan.total_ms = nodes.iter().find(|n| n.depth == 0).and_then(|n| n.actual_ms);
            plan.nodes = nodes;
        }
        "postgresql" => {
            let t = first_table(&outs[0])?;
            let text = text_of(&t);
            let v: Value = serde_json::from_str(&text).map_err(|e| AppError::new("PostgreSQL 실행 계획을 해석하지 못했습니다.", e))?;
            let top = &v[0];
            let mut nodes = Vec::new();
            pg_node(&top["Plan"], 0, &mut nodes);
            plan.total_cost = nodes.first().and_then(|n| n.cost);
            if let Some(p) = num(&top["Planning Time"]) {
                plan.notes.push(format!("계획 수립 {p:.2}ms"));
            }
            if let Some(e) = num(&top["Execution Time"]) {
                plan.notes.push(format!("실행 {e:.1}ms"));
                plan.total_ms = Some(e);
            }
            plan.raw = pg_text(&nodes);
            plan.nodes = nodes;
        }
        "mssql" => {
            let all = tables(&outs[1]);
            let t = all
                .into_iter()
                .rev()
                .find(|t| t.idx("PhysicalOp").is_some() && t.idx("NodeId").is_some())
                .ok_or_else(|| AppError::new("SQL Server가 실행 계획을 돌려주지 않았습니다.", "no showplan rows"))?;
            plan.raw = t.rows.iter().map(|r| t.s(r, "StmtText")).collect::<Vec<_>>().join("\n");
            plan.nodes = mssql_nodes(&t);
            plan.total_cost = t.rows.first().and_then(|r| t.n(r, "TotalSubtreeCost"));
        }
        "oracle" | "tibero" => {
            let t = first_table(&outs[1])?;
            plan.nodes = oracle_nodes(&t);
            plan.total_cost = plan.nodes.first().and_then(|n| n.cost);
            if let Some(x) = outs.get(2).map(tables).and_then(|t| t.into_iter().next()) {
                plan.raw = text_of(&x);
            }
        }
        _ => {}
    }
    if plan.nodes.is_empty() {
        return Err(AppError::new("실행 계획이 비어 있습니다.", "no nodes"));
    }
    Ok(plan)
}

/// Aligned text of a result grid (MySQL/MariaDB classic EXPLAIN).
fn grid_text(t: &Table) -> String {
    let cells: Vec<Vec<String>> = t.rows.iter().map(|r| r.iter().map(|v| if v.is_null() { "NULL".into() } else { cell(v) }).collect()).collect();
    let w: Vec<usize> = (0..t.cols.len())
        .map(|i| cells.iter().map(|r| r.get(i).map(|s| s.chars().count()).unwrap_or(0)).chain([t.cols[i].chars().count()]).max().unwrap_or(0).min(60))
        .collect();
    let line = |vals: &[String]| {
        vals.iter()
            .enumerate()
            .map(|(i, s)| {
                let s: String = s.chars().take(60).collect();
                format!("{s:<width$}", width = w.get(i).copied().unwrap_or(0))
            })
            .collect::<Vec<_>>()
            .join(" | ")
            .trim_end()
            .to_string()
    };
    let mut out = vec![line(&t.cols)];
    out.push(w.iter().map(|n| "-".repeat(*n)).collect::<Vec<_>>().join("-+-"));
    out.extend(cells.iter().map(|r| line(r)));
    out.join("\n")
}

// ---------- MySQL / MariaDB ----------

fn mysql_table(t: &Table) -> Vec<PlanNode> {
    t.rows
        .iter()
        .map(|r| {
            let typ = t.s(r, "type");
            let extra = t.s(r, "Extra");
            let key = t.s(r, "key");
            let pk = t.s(r, "possible_keys");
            let select_type = t.s(r, "select_type");
            let table = t.s(r, "table");
            let mut detail = Vec::new();
            if !key.is_empty() {
                detail.push(format!("key={key}"));
            }
            if !pk.is_empty() && pk != key {
                detail.push(format!("possible_keys={pk}"));
            }
            let rf = t.s(r, "ref");
            if !rf.is_empty() {
                detail.push(format!("ref={rf}"));
            }
            if let Some(f) = t.n(r, "filtered") {
                detail.push(format!("filtered={f}%"));
            }
            if !extra.is_empty() {
                detail.push(extra.clone());
            }
            let e = extra.to_lowercase();
            PlanNode {
                depth: 0,
                op: format!("{} {}", t.s(r, "id"), [select_type.as_str(), typ.as_str()].iter().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>().join(" · ")),
                object: table.clone(),
                detail: detail.join("; "),
                rows: t.n(r, "rows"),
                actual_rows: t.n(r, "r_rows"),
                facts: Facts {
                    full_scan: typ.eq_ignore_ascii_case("ALL"),
                    index_full_scan: typ.eq_ignore_ascii_case("index"),
                    scanned: t.n(r, "r_rows").or(t.n(r, "rows")),
                    alias: table,
                    filesort: e.contains("filesort"),
                    temporary: e.contains("using temporary"),
                    join_buffer: e.contains("join buffer"),
                    dependent: select_type.to_uppercase().starts_with("DEPENDENT"),
                    possible_keys: Some(pk),
                    ..Default::default()
                },
                ..Default::default()
            }
        })
        .collect()
}

static TREE_COST: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\(cost=([0-9.e+-]+)(?:\.\.([0-9.e+-]+))?\s+rows=([0-9.e+-]+)\)").unwrap());
static TREE_ACT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\(actual time=([0-9.e+-]+)\.\.([0-9.e+-]+)\s+rows=([0-9.e+-]+)\s+loops=([0-9]+)\)").unwrap());
static TREE_ON: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bon ([A-Za-z0-9_$#`.\x22]+)").unwrap());

/// MySQL 8 `EXPLAIN FORMAT=TREE` / `EXPLAIN ANALYZE` text.
fn mysql_tree(text: &str) -> Vec<PlanNode> {
    let mut nodes: Vec<PlanNode> = Vec::new();
    for line in text.lines() {
        let indent = line.len() - line.trim_start().len();
        let body = line.trim();
        let Some(rest) = body.strip_prefix("-> ") else {
            if let Some(last) = nodes.last_mut()
                && !body.is_empty()
            {
                if !last.detail.is_empty() {
                    last.detail.push(' ');
                }
                last.detail.push_str(body);
            }
            continue;
        };
        let mut n = PlanNode { depth: indent / 4, ..Default::default() };
        if let Some(c) = TREE_COST.captures(rest) {
            n.cost = c.get(2).or(c.get(1)).and_then(|m| m.as_str().parse().ok());
            n.rows = c[3].parse().ok();
        }
        if let Some(c) = TREE_ACT.captures(rest) {
            let loops: f64 = c[4].parse().unwrap_or(1.0);
            n.actual_rows = c[3].parse().ok();
            n.loops = Some(loops);
            n.actual_ms = c[2].parse::<f64>().ok().map(|t| t * loops);
        } else if rest.contains("(never executed)") {
            n.actual_rows = Some(0.0);
            n.loops = Some(0.0);
        }
        let mut op = TREE_ACT.replace(&TREE_COST.replace(rest, ""), "").replace("(never executed)", "");
        op = op.trim().to_string();
        let lower = op.to_lowercase();
        if let Some((head, cond)) = op.split_once(": ") {
            n.facts.filter = cond.to_string();
            n.detail = cond.to_string();
            op = head.to_string();
        }
        if let Some(c) = TREE_ON.captures(&op) {
            n.facts.alias = c[1].trim_matches(['`', '"']).to_string();
            n.object = n.facts.alias.clone();
        }
        n.facts.full_scan = lower.starts_with("table scan on") && !lower.contains("<temporary>");
        if n.facts.full_scan {
            n.facts.scanned = n.actual_rows.zip(n.loops).map(|(r, l)| r * l.max(1.0)).or(n.rows);
        }
        n.facts.index_full_scan = lower.starts_with("index scan on");
        n.op = op;
        nodes.push(n);
    }
    nodes
}

/// The tree view with the classic EXPLAIN's facts (filesort, temporary, join buffer,
/// dependent subquery, possible keys) attached to the scan of the same table.
fn merge_mysql(classic: Vec<PlanNode>, mut tree: Vec<PlanNode>) -> Vec<PlanNode> {
    for c in &classic {
        let target = tree.iter_mut().find(|t| !c.facts.alias.is_empty() && t.facts.alias.eq_ignore_ascii_case(&c.facts.alias) && (t.facts.full_scan || t.facts.index_full_scan || t.op.to_lowercase().contains(" on ")));
        if let Some(t) = target {
            t.facts.possible_keys = c.facts.possible_keys.clone();
            t.facts.scanned = t.facts.scanned.or(c.facts.scanned);
            t.facts.join_buffer |= c.facts.join_buffer;
            t.facts.dependent |= c.facts.dependent;
            t.facts.filesort |= c.facts.filesort;
            t.facts.temporary |= c.facts.temporary;
            // The tree says which scans are full; the classic row knows the rows of tables it reads.
            if t.rows.is_none() {
                t.rows = c.rows;
            }
        } else if let Some(root) = tree.first_mut() {
            root.facts.filesort |= c.facts.filesort;
            root.facts.temporary |= c.facts.temporary;
            root.facts.dependent |= c.facts.dependent;
        }
    }
    tree
}

// ---------- PostgreSQL ----------

fn pg_node(p: &Value, depth: usize, out: &mut Vec<PlanNode>) {
    if !p.is_object() {
        return;
    }
    let s = |k: &str| cell(&p[k]);
    let typ = s("Node Type");
    let mut op = typ.clone();
    let join = s("Join Type");
    if !join.is_empty() && join != "Inner" {
        op = format!("{op} ({join})");
    }
    let strategy = s("Strategy");
    if typ == "Aggregate" && !strategy.is_empty() && strategy != "Plain" {
        op = format!("{op} ({strategy})");
    }
    let rel = s("Relation Name");
    let alias = s("Alias");
    let index = s("Index Name");
    let mut object = rel.clone();
    if !alias.is_empty() && alias != rel {
        object = format!("{rel} {alias}");
    }
    if !index.is_empty() {
        object = if object.is_empty() { index.clone() } else { format!("{object} · {index}") };
    }
    let mut detail = Vec::new();
    for k in ["Index Cond", "Hash Cond", "Merge Cond", "Join Filter", "Recheck Cond", "Filter"] {
        let v = s(k);
        if !v.is_empty() {
            detail.push(format!("{k}: {v}"));
        }
    }
    for k in ["Sort Key", "Group Key"] {
        if let Some(a) = p[k].as_array() {
            detail.push(format!("{k}: {}", a.iter().map(cell).collect::<Vec<_>>().join(", ")));
        }
    }
    let removed = num(&p["Rows Removed by Filter"]).or(num(&p["Rows Removed by Join Filter"]));
    if let Some(r) = removed {
        detail.push(format!("필터로 버린 행: {r}"));
    }
    let sort_method = s("Sort Method");
    let space = s("Sort Space Type");
    if !sort_method.is_empty() {
        detail.push(format!("Sort: {sort_method} ({space} {}kB)", s("Sort Space Used")));
    }
    let batches = num(&p["Hash Batches"]).unwrap_or(1.0);
    if batches > 1.0 {
        detail.push(format!("Hash Batches: {batches}"));
    }
    let loops = num(&p["Actual Loops"]);
    let filter = [s("Filter"), s("Index Cond"), s("Recheck Cond")].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" AND ");
    out.push(PlanNode {
        depth,
        op,
        object,
        detail: detail.join("\n"),
        rows: num(&p["Plan Rows"]),
        cost: num(&p["Total Cost"]),
        actual_rows: num(&p["Actual Rows"]),
        loops,
        actual_ms: num(&p["Actual Total Time"]).map(|t| t * loops.unwrap_or(1.0).max(1.0)),
        facts: Facts {
            full_scan: typ == "Seq Scan",
            index_full_scan: false,
            scanned: (typ == "Seq Scan").then(|| num(&p["Actual Rows"]).map(|r| (r + removed.unwrap_or(0.0)) * loops.unwrap_or(1.0).max(1.0))).flatten(),
            schema: s("Schema"),
            table: rel,
            alias,
            filter,
            removed,
            sort_spill: space.eq_ignore_ascii_case("Disk") || sort_method.to_lowercase().contains("external"),
            hash_spill: batches > 1.0,
            ..Default::default()
        },
        ..Default::default()
    });
    if let Some(kids) = p["Plans"].as_array() {
        for k in kids {
            pg_node(k, depth + 1, out);
        }
    }
}

fn fmt_n(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e15 { format!("{}", v as i64) } else { format!("{v:.2}") }
}

/// A text plan in PostgreSQL's usual shape, from the nodes.
fn pg_text(nodes: &[PlanNode]) -> String {
    let mut out = Vec::new();
    for n in nodes {
        let pad = if n.depth == 0 { String::new() } else { format!("{}->  ", "      ".repeat(n.depth - 1) + "  ") };
        let mut line = format!("{pad}{}{}", n.op, if n.object.is_empty() { String::new() } else { format!(" on {}", n.object) });
        if let (Some(c), Some(r)) = (n.cost, n.rows) {
            line.push_str(&format!("  (cost={} rows={})", fmt_n(c), fmt_n(r)));
        }
        if let (Some(r), Some(l)) = (n.actual_rows, n.loops) {
            line.push_str(&format!(" (actual time={:.3}ms rows={} loops={})", n.actual_ms.unwrap_or(0.0), fmt_n(r), fmt_n(l)));
        }
        out.push(line);
        let ind = " ".repeat(pad.len() + 4);
        for d in n.detail.lines() {
            out.push(format!("{ind}{d}"));
        }
    }
    out.join("\n")
}

/// Generic text plan from the nodes (when the database gave none).
fn render(nodes: &[PlanNode]) -> String {
    let mut out = Vec::new();
    for n in nodes {
        let pad = "  ".repeat(n.depth);
        let mut line = format!("{pad}{}{}", n.op, if n.object.is_empty() { String::new() } else { format!("  [{}]", n.object) });
        if let Some(c) = n.cost {
            line.push_str(&format!("  cost={}", fmt_n(c)));
        }
        if let Some(r) = n.rows {
            line.push_str(&format!("  rows={}", fmt_n(r)));
        }
        if let Some(r) = n.actual_rows {
            line.push_str(&format!("  actual rows={}", fmt_n(r)));
        }
        out.push(line);
        for d in n.detail.lines().filter(|d| !d.trim().is_empty()) {
            out.push(format!("{pad}    {d}"));
        }
    }
    out.join("\n")
}

// ---------- SQL Server ----------

/// A column (not a parameter or expression) converted in a predicate: the index on it is lost.
static MS_CONVERT_COL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)CONVERT_IMPLICIT\([a-z ]+(?:\(\s*(?:\d+|max)(?:\s*,\s*\d+)?\s*\))?\s*,\s*\[[^\]@]+\]\.\[").unwrap());
static MS_OBJECT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"OBJECT:\(([^)]*)\)").unwrap());

fn mssql_nodes(t: &Table) -> Vec<PlanNode> {
    use std::collections::HashMap;
    let mut depth: HashMap<(String, String), usize> = HashMap::new();
    let mut out = Vec::new();
    for r in &t.rows {
        let phys = t.s(r, "PhysicalOp");
        let stmt = t.s(r, "StmtId");
        let id = t.s(r, "NodeId");
        let parent = t.s(r, "Parent");
        if phys.is_empty() {
            // The statement row itself.
            continue;
        }
        let d = depth.get(&(stmt.clone(), parent.clone())).map(|x| x + 1).unwrap_or(0);
        depth.insert((stmt, id), d);
        let logical = t.s(r, "LogicalOp");
        let arg = t.s(r, "Argument");
        let warnings = t.s(r, "Warnings");
        let (mut table, mut schema, mut alias, mut object) = (String::new(), String::new(), String::new(), String::new());
        if let Some(c) = MS_OBJECT.captures(&arg) {
            let raw = c[1].to_string();
            let (name, al) = match raw.split_once(" AS ") {
                Some((a, b)) => (a.to_string(), b.trim_matches(['[', ']']).to_string()),
                None => (raw.clone(), String::new()),
            };
            let parts: Vec<String> = name.split("].[").map(|p| p.trim_matches(['[', ']']).to_string()).collect();
            // [db].[schema].[table].[index] or [db].[schema].[table]
            let (sch, tb, ix) = match parts.len() {
                4 => (parts[1].clone(), parts[2].clone(), parts[3].clone()),
                3 => (parts[1].clone(), parts[2].clone(), String::new()),
                _ => (String::new(), parts.last().cloned().unwrap_or_default(), String::new()),
            };
            table = tb.clone();
            schema = sch.clone();
            alias = al;
            let shown = if sch.is_empty() || sch == "dbo" { tb.clone() } else { format!("{sch}.{tb}") };
            object = if ix.is_empty() { shown } else { format!("{shown} · {ix}") };
        }
        let mut filter = String::new();
        for key in ["WHERE:(", "SEEK:("] {
            if let Some(p) = arg.find(key) {
                filter.push_str(&arg[p + key.len()..]);
                filter.push(' ');
            }
        }
        let p_low = phys.to_lowercase();
        let op = if logical.is_empty() || logical == phys { phys.clone() } else { format!("{phys} ({logical})") };
        let mut detail = arg.clone();
        if !warnings.is_empty() {
            detail = format!("{detail}\n경고: {warnings}");
        }
        out.push(PlanNode {
            depth: d,
            op,
            object,
            detail,
            rows: t.n(r, "EstimateRows"),
            cost: t.n(r, "TotalSubtreeCost"),
            actual_rows: t.n(r, "Rows").zip(t.n(r, "Executes")).map(|(rows, ex)| if ex > 0.0 { rows / ex } else { rows }),
            loops: t.n(r, "Executes"),
            facts: Facts {
                full_scan: p_low == "table scan" || p_low == "clustered index scan",
                index_full_scan: p_low == "index scan",
                lookup: p_low == "key lookup" || p_low == "rid lookup" || (p_low == "clustered index seek" && arg.contains("LOOKUP")),
                cartesian: warnings.to_uppercase().contains("NO JOIN PREDICATE"),
                implicit_conv: MS_CONVERT_COL.is_match(&filter),
                sort_spill: warnings.to_lowercase().contains("spill"),
                table,
                schema,
                alias,
                filter,
                warnings,
                ..Default::default()
            },
            ..Default::default()
        });
    }
    out
}

// ---------- Oracle / Tibero ----------

fn oracle_nodes(t: &Table) -> Vec<PlanNode> {
    t.rows
        .iter()
        .map(|r| {
            let operation = t.s(r, "OPERATION");
            let options = t.s(r, "OPTIONS");
            let owner = t.s(r, "OBJECT_OWNER");
            let name = t.s(r, "OBJECT_NAME");
            let access = t.s(r, "ACCESS_PREDICATES");
            let filter = t.s(r, "FILTER_PREDICATES");
            let mut detail = Vec::new();
            if !access.is_empty() {
                detail.push(format!("access: {access}"));
            }
            if !filter.is_empty() {
                detail.push(format!("filter: {filter}"));
            }
            let op = format!("{operation} {options}").trim().to_string();
            let up = op.to_uppercase();
            let preds = format!("{access} {filter}");
            PlanNode {
                depth: t.n(r, "DEPTH").unwrap_or(0.0) as usize,
                op,
                object: if name.is_empty() { String::new() } else if owner.is_empty() { name.clone() } else { format!("{owner}.{name}") },
                detail: detail.join("\n"),
                rows: t.n(r, "CARDINALITY"),
                cost: t.n(r, "COST"),
                facts: Facts {
                    full_scan: up == "TABLE ACCESS FULL" || up == "TABLE ACCESS STORAGE FULL",
                    index_full_scan: up.starts_with("INDEX FULL SCAN") || up.starts_with("INDEX FAST FULL SCAN") || up.starts_with("INDEX SKIP SCAN"),
                    cartesian: up.contains("CARTESIAN"),
                    implicit_conv: preds.contains("INTERNAL_FUNCTION(") || preds.contains("TO_NUMBER(\"") || preds.contains("TO_CHAR(\"") || preds.contains("SYS_OP_C2C("),
                    sort_spill: false,
                    table: if up.starts_with("TABLE ACCESS") { name.clone() } else { String::new() },
                    schema: owner.clone(),
                    filter: preds.trim().to_string(),
                    ..Default::default()
                },
                ..Default::default()
            }
        })
        .collect()
}

// ---------- advice ----------

static PRED_COL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)(?:^|[^\w.\x22\]`'])((?:[\x22\[`]?[A-Za-z_][\w$#]*[\x22\]`]?\.){0,3})[\x22\[`]?([A-Za-z_][\w$#]*)[\x22\]`]?\s*(=|<>|!=|<=|>=|<|>|\bnot\s+like\b|\blike\b|\bnot\s+in\b|\bin\b|\bbetween\b|\bis\b)"#,
    )
    .unwrap()
});
static LITERAL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"'(?:[^']|'')*'").unwrap());
static PG_CAST: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"::[A-Za-z_][\w]*(?:\s+varying)?(?:\[\])?").unwrap());
static LONE_PAREN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(^|[^\w$#])\(\s*([\w.\x22\[\]`$#]+)\s*\)"#).unwrap());
static FROM_KW: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bfrom\b").unwrap());
static FROM_ALIAS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)\b(?:from|join|update|into)\s+((?:[\x22\[`]?[\w$#]+[\x22\]`]?\.){0,2}[\x22\[`]?[\w$#]+[\x22\]`]?)(?:\s+(?:as\s+)?([A-Za-z_][\w$#]*))?"#).unwrap()
});
static WHERE_FN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(upper|lower|trim|ltrim|rtrim|substr|substring|left|right|date|year|month|day|to_char|to_date|date_format|convert|cast|nvl|ifnull|isnull|coalesce|trunc|round|abs|concat)\s*\(\s*((?:[A-Za-z_]\w*\.)?[A-Za-z_]\w*)\s*(?:,[^()]*|\s+as\s+\w+(?:\([^()]*\))?)?\)\s*(=|<>|!=|<=|>=|<|>|\blike\b|\bin\b|\bbetween\b)").unwrap()
});
static LIKE_LEADING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\blike\s+N?'%").unwrap());
static SELECT_STAR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bselect\s+(?:distinct\s+|top\s+\d+\s+)?(?:[A-Za-z_]\w*\.)?\*").unwrap());
static NOT_IN_SUB: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bnot\s+in\s*\(\s*select\b").unwrap());
static RANDOM_ORDER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)order\s+by\s+(?:rand|random|newid|dbms_random\.value)\s*\(").unwrap());
static OFFSET: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\boffset\s+(\d+)|\blimit\s+(\d+)\s*,").unwrap());
static UNION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bunion\b(\s+all\b)?").unwrap());
/// A quoted literal with non-ASCII text and no N prefix (SQL Server).
static MS_NO_N: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?:^|[^Nn\w'])'[^']*[^\x00-\x7F][^']*'").unwrap());
static LINE_COMMENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"--[^\n]*").unwrap());
static HAS_WHERE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bwhere\b").unwrap());

const NOT_COLUMNS: [&str; 22] = [
    "AND", "OR", "NOT", "NULL", "WHERE", "ON", "IS", "IN", "LIKE", "BETWEEN", "CASE", "WHEN", "THEN", "ELSE", "END", "SELECT", "EXISTS", "TRUE", "FALSE", "ANY", "ALL", "INTERNAL_FUNCTION",
];

fn unquote(s: &str) -> String {
    s.trim_matches(['"', '[', ']', '`']).to_string()
}

/// (qualifier, column, equality?) of comparisons in a predicate text.
fn pred_columns(text: &str) -> Vec<(String, String, bool)> {
    // Drop string literals (their content is not columns), PostgreSQL casts and the
    // parentheses around a lone column: ((status)::text = 'x') → status = ''.
    let mut cleaned = LITERAL.replace_all(text, "''").to_string();
    cleaned = PG_CAST.replace_all(&cleaned, "").to_string();
    for _ in 0..3 {
        cleaned = LONE_PAREN.replace_all(&cleaned, "$1$2").to_string();
    }
    let mut out: Vec<(String, String, bool)> = Vec::new();
    for c in PRED_COL.captures_iter(&cleaned) {
        // Only the last qualifier part counts: [db].[dbo].[t].[col] → t.
        let q = unquote(c[1].trim_end_matches('.').rsplit('.').next().unwrap_or(""));
        let col = unquote(&c[2]);
        if NOT_COLUMNS.contains(&col.to_uppercase().as_str()) || col.chars().all(|x| x.is_ascii_digit()) {
            continue;
        }
        let op = c[3].to_lowercase();
        let eq = op == "=" || op == "in" || op == "is";
        if !out.iter().any(|(q2, c2, _)| q2.eq_ignore_ascii_case(&q) && c2.eq_ignore_ascii_case(&col)) {
            out.push((q, col, eq));
        }
    }
    out
}

/// table → alias pairs from the statement's FROM/JOIN clauses.
fn from_tables(sql: &str) -> Vec<(String, String)> {
    const KW: [&str; 16] = ["WHERE", "JOIN", "ON", "LEFT", "RIGHT", "INNER", "OUTER", "FULL", "CROSS", "GROUP", "ORDER", "LIMIT", "SET", "UNION", "HAVING", "USING"];
    FROM_ALIAS
        .captures_iter(sql)
        .filter_map(|c| {
            let t = c[1].split('.').map(unquote).collect::<Vec<_>>().join(".");
            if t.eq_ignore_ascii_case("select") || t.starts_with('(') {
                return None;
            }
            let a = c.get(2).map(|m| m.as_str().to_string()).filter(|a| !KW.contains(&a.to_uppercase().as_str())).unwrap_or_default();
            Some((t, a))
        })
        .collect()
}

/// Columns of `table`/`alias` compared in `pred` (or, when empty, anywhere in the statement).
fn index_columns(f: &Facts, sql: &str, tables: &[(String, String)]) -> (String, Vec<String>) {
    let short = |t: &str| t.rsplit('.').next().unwrap_or(t).to_string();
    // The real table name: the parser's, or looked up by the alias the plan shows.
    let table = if !f.table.is_empty() {
        f.table.clone()
    } else {
        tables
            .iter()
            .find(|(t, a)| a.eq_ignore_ascii_case(&f.alias) || short(t).eq_ignore_ascii_case(&f.alias))
            .map(|(t, _)| t.clone())
            .unwrap_or_else(|| f.alias.clone())
    };
    let names: Vec<String> = [table.clone(), short(&table), f.alias.clone()]
        .into_iter()
        .chain(tables.iter().filter(|(t, _)| short(t).eq_ignore_ascii_case(&short(&table))).map(|(_, a)| a.clone()))
        .filter(|s| !s.is_empty())
        .collect();
    let single = tables.len() <= 1;
    let mine = |q: &str| (q.is_empty() && single) || names.iter().any(|n| n.eq_ignore_ascii_case(q));
    let from_filter: Vec<(String, String, bool)> = pred_columns(&f.filter).into_iter().filter(|(q, _, _)| q.is_empty() || mine(q)).collect();
    let mut cols = if from_filter.is_empty() {
        // ON and WHERE conditions (everything after the first FROM).
        let body = FROM_KW.find(sql).map(|m| &sql[m.end()..]).unwrap_or("");
        pred_columns(body).into_iter().filter(|(q, _, _)| mine(q)).collect()
    } else {
        from_filter
    };
    // Equality columns first, then one range column — the usual composite index order.
    cols.sort_by_key(|(_, _, eq)| !eq);
    let mut out: Vec<String> = Vec::new();
    for (_, c, eq) in cols {
        if out.len() >= 3 {
            break;
        }
        out.push(c);
        if !eq {
            break;
        }
    }
    (table, out)
}

fn index_sql(kind: &str, table: &str, cols: &[String]) -> String {
    let base: String = table.rsplit('.').next().unwrap_or(table).chars().filter(|c| c.is_alphanumeric() || *c == '_').collect();
    let mut name = format!("ix_{}_{}", base, cols.join("_")).to_lowercase();
    name.truncate(if matches!(kind, "oracle" | "tibero") { 30 } else { 60 });
    format!("CREATE INDEX {name} ON {table} ({});", cols.join(", "))
}

fn stats_sql(kind: &str, table: &str) -> String {
    match kind {
        "mysql" | "mariadb" => format!("ANALYZE TABLE {table};"),
        "postgresql" => format!("ANALYZE {table};"),
        "mssql" => format!("UPDATE STATISTICS {table};"),
        _ => format!("EXEC DBMS_STATS.GATHER_TABLE_STATS(USER, '{}');", table.to_uppercase()),
    }
}

fn rows_txt(v: f64) -> String {
    let n = v.round() as i64;
    let s = n.abs().to_string();
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    if n < 0 { format!("-{out}") } else { out }
}

fn advise(kind: &str, sql: &str, nodes: &mut [PlanNode], actual: bool) -> Vec<Advice> {
    let tables = from_tables(sql);
    let has_where = HAS_WHERE.is_match(sql);
    let mut out: Vec<Advice> = Vec::new();
    let push = |out: &mut Vec<Advice>, level: &'static str, node: Option<usize>, title: String, detail: String, fix: Option<String>| {
        if !out.iter().any(|a| a.title == title) {
            out.push(Advice { level, title, detail, fix, node });
        }
    };
    for (i, n) in nodes.iter().enumerate() {
        let f = &n.facts;
        let loops = n.loops.unwrap_or(1.0).max(1.0);
        // Rows the step touched: estimated, measured, or measured + thrown away by its filter.
        let size = [n.rows, n.actual_rows.map(|r| r * loops), n.removed_total(loops), f.scanned].into_iter().flatten().fold(0.0, f64::max);
        let name = if f.table.is_empty() { if f.alias.is_empty() { n.object.clone() } else { f.alias.clone() } } else { f.table.clone() };
        if f.full_scan && (size >= MID || loops >= 100.0) {
            let (table, cols) = index_columns(f, sql, &tables);
            let fix = (!cols.is_empty()).then(|| index_sql(kind, &table, &cols));
            let has_filter = !f.filter.is_empty() || !cols.is_empty();
            let level = if loops >= 100.0 || (has_filter && size >= BIG) || size >= 100.0 * BIG { "high" } else { "mid" };
            let mut detail = match f.scanned {
                Some(t) => format!("테이블 {}행을 처음부터 끝까지 읽습니다", rows_txt(t)),
                None => format!("테이블을 처음부터 끝까지 읽습니다 (나오는 행 약 {})", rows_txt(size)),
            };
            if loops >= 100.0 {
                detail.push_str(&format!(" — 그것도 {}번 반복합니다 (조인 안쪽)", rows_txt(loops)));
            }
            detail.push('.');
            if let Some(pk) = &f.possible_keys {
                if pk.is_empty() {
                    detail.push_str(" 조건에 쓸 수 있는 인덱스가 없습니다.");
                } else {
                    detail.push_str(&format!(" 인덱스 후보({pk})가 있지만 옵티마이저가 쓰지 않았습니다 (선택도가 낮거나 통계가 오래됨)."));
                }
            }
            if fix.is_some() {
                detail.push_str(" 조건 컬럼에 인덱스를 만들면 필요한 행만 읽을 수 있습니다.");
            } else if !has_where {
                detail.push_str(" WHERE 조건이 없어 전체를 읽는 것이 정상일 수 있습니다. 필요한 행만 조회하거나 행 수를 제한하세요.");
            }
            push(&mut out, level, Some(i), format!("전체 테이블 스캔: {name}"), detail, fix);
        }
        if f.index_full_scan && size >= BIG {
            push(&mut out, "mid", Some(i), format!("인덱스 전체 스캔: {name}"), format!("인덱스를 처음부터 끝까지 읽습니다 ({}행). 조건의 앞쪽 컬럼으로 시작하는 인덱스가 있으면 범위만 읽습니다.", rows_txt(size)), None);
        }
        if f.lookup && size >= MID {
            push(
                &mut out,
                "mid",
                Some(i),
                format!("키 조회(Key Lookup) 반복: {name}"),
                format!("인덱스로 찾은 {}행마다 테이블에서 나머지 컬럼을 다시 읽습니다. 조회하는 컬럼을 인덱스의 INCLUDE에 넣으면(커버링 인덱스) 없앨 수 있습니다.", rows_txt(size)),
                None,
            );
        }
        if f.sort_spill {
            let tip = match kind {
                "postgresql" => " work_mem을 늘리거나(세션: SET work_mem = '64MB') ORDER BY 컬럼 인덱스로 정렬을 없애세요.",
                "mssql" => " 메모리 부여가 부족합니다. 통계를 갱신하거나 ORDER BY 컬럼 인덱스로 정렬을 없애세요.",
                _ => " ORDER BY 컬럼 인덱스로 정렬을 없애거나 정렬할 행을 줄이세요.",
            };
            push(&mut out, "high", Some(i), "정렬이 디스크를 씀".into(), format!("메모리에 다 들어가지 않아 임시 파일로 정렬했습니다.{tip}"), None);
        }
        if f.hash_spill {
            push(&mut out, "mid", Some(i), "해시가 여러 배치로 나뉨".into(), "해시 조인/집계가 메모리에 다 들어가지 않았습니다. work_mem을 늘리거나 조인 전에 행을 줄이세요.".into(), None);
        }
        if f.filesort && size >= MID {
            push(&mut out, "mid", Some(i), "정렬에 인덱스를 쓰지 못함 (filesort)".into(), "ORDER BY를 위해 따로 정렬합니다. WHERE의 = 조건 컬럼 + ORDER BY 컬럼 순서의 복합 인덱스가 있으면 정렬 없이 읽습니다.".into(), None);
        }
        if f.temporary {
            push(&mut out, "mid", Some(i), "임시 테이블 사용 (Using temporary)".into(), "GROUP BY/DISTINCT/UNION을 위해 임시 테이블을 만듭니다. GROUP BY 컬럼 인덱스나 집계 전 행 줄이기를 검토하세요.".into(), None);
        }
        if f.join_buffer {
            let (table, cols) = index_columns(f, sql, &tables);
            let fix = (!cols.is_empty()).then(|| index_sql(kind, &table, &cols));
            push(&mut out, "high", Some(i), format!("조인 컬럼에 인덱스 없음: {name}"), "조인할 때 인덱스 없이 버퍼로 비교합니다(join buffer). 조인 조건(ON) 컬럼에 인덱스를 만드세요.".into(), fix);
        }
        if f.dependent {
            push(&mut out, "high", Some(i), "상관 서브쿼리: 바깥 행마다 다시 실행".into(), "바깥 쿼리의 행마다 서브쿼리를 다시 실행합니다. JOIN이나 EXISTS로 바꾸거나, 서브쿼리의 조건 컬럼에 인덱스를 만드세요.".into(), None);
        }
        if f.cartesian {
            push(&mut out, "high", Some(i), "카티션 곱 (조인 조건 없음)".into(), "두 테이블의 모든 행 조합을 만듭니다. 조인 조건(ON/WHERE)이 빠지지 않았는지 확인하세요.".into(), None);
        }
        if f.implicit_conv {
            push(&mut out, "high", Some(i), "암묵적 형 변환".into(), "컬럼과 비교 값의 타입이 달라 DB가 컬럼을 변환합니다. 이러면 그 컬럼의 인덱스를 쓰지 못합니다. 비교 값을 컬럼 타입에 맞추세요 (예: 문자 컬럼에 숫자 대신 '123').".into(), None);
        }
        if !f.warnings.is_empty() && !f.cartesian {
            push(&mut out, "mid", Some(i), "옵티마이저 경고".into(), f.warnings.clone(), None);
        }
        let op_l = n.op.to_lowercase();
        let scan_or_join = !f.table.is_empty() || !f.alias.is_empty() || ["join", "loop", "hash match", "merge"].iter().any(|k| op_l.contains(k));
        if let (Some(est), Some(act)) = (n.rows, n.actual_rows)
            && n.loops != Some(0.0)
            && scan_or_join
        {
            let (lo, hi) = if est < act { (est, act) } else { (act, est) };
            if hi >= MID && hi / lo.max(1.0) >= 10.0 {
                let fix = (!name.is_empty() && f.full_scan || !f.table.is_empty()).then(|| stats_sql(kind, &if f.table.is_empty() { name.clone() } else { f.table.clone() }));
                push(
                    &mut out,
                    "mid",
                    Some(i),
                    format!("예상 행 수가 실제와 크게 다름: {}", if name.is_empty() { n.op.clone() } else { name.clone() }),
                    format!("예상 {}행 · 실제 {}행. 통계가 오래되었거나 조건 컬럼 사이에 상관관계가 있습니다. 잘못된 예상은 조인 순서·방식을 그르칩니다.", rows_txt(est), rows_txt(act)),
                    fix,
                );
            }
        }
        if let Some(removed) = n.removed_total(loops)
            && !f.full_scan
            && removed >= BIG
            && removed >= 10.0 * (n.actual_rows.unwrap_or(0.0) * loops + 1.0)
        {
            let (table, cols) = index_columns(f, sql, &tables);
            let fix = (cols.len() > 1).then(|| index_sql(kind, &table, &cols));
            push(&mut out, "mid", Some(i), format!("인덱스로 찾은 뒤 많은 행을 버림: {name}"), format!("{}행을 읽고 필터로 버렸습니다. 필터 컬럼까지 포함한 복합 인덱스를 검토하세요.", rows_txt(removed)), fix);
        }
    }
    // Where the time went (measured plans).
    if actual {
        let excl: Vec<f64> = (0..nodes.len())
            .map(|i| {
                let own = nodes[i].actual_ms.unwrap_or(0.0);
                let d = nodes[i].depth;
                let kids: f64 = nodes[i + 1..].iter().take_while(|k| k.depth > d).filter(|k| k.depth == d + 1).filter_map(|k| k.actual_ms).sum();
                (own - kids).max(0.0)
            })
            .collect();
        let total: f64 = excl.iter().sum();
        if let Some((i, ms)) = excl.iter().copied().enumerate().max_by(|a, b| a.1.total_cmp(&b.1))
            && total > 1.0
            && ms / total >= 0.5
        {
            let n = &nodes[i];
            push(
                &mut out,
                "low",
                Some(i),
                format!("가장 오래 걸린 단계: {}", n.op),
                format!("{:.1}ms · 전체의 {:.0}%{}", ms, ms / total * 100.0, if n.object.is_empty() { String::new() } else { format!(" ({})", n.object) }),
                None,
            );
        }
    }
    // The statement text.
    let body = HAS_WHERE.find(sql).map(|m| &sql[m.start()..]).unwrap_or("");
    if let Some(c) = WHERE_FN.captures(body) {
        push(
            &mut out,
            "mid",
            None,
            format!("조건에서 컬럼에 함수를 씀: {}({})", c[1].to_uppercase(), &c[2]),
            "컬럼을 함수로 가공하면 그 컬럼의 인덱스를 쓰지 못합니다. 값을 가공하는 범위 조건으로 바꾸세요 (예: YEAR(d) = 2024 → d >= '2024-01-01' AND d < '2025-01-01'). 꼭 필요하면 함수 기반 인덱스.".into(),
            None,
        );
    }
    if kind == "mssql" && MS_NO_N.is_match(&LINE_COMMENT.replace_all(sql, "")) {
        push(
            &mut out,
            "high",
            None,
            "한글 문자열에 N 접두사 없음".into(),
            "SQL Server에서 N 없이 쓴 한글 문자열('도서')은 DB 기본 코드 페이지로 바뀌어 '??'가 될 수 있고, 그러면 조건이 아무 행과도 맞지 않습니다. N'도서'처럼 쓰세요 (nvarchar 컬럼과 타입도 맞습니다).".into(),
            None,
        );
    }
    if LIKE_LEADING.is_match(sql) {
        push(&mut out, "mid", None, "LIKE '%…' 앞쪽 와일드카드".into(), "앞이 %로 시작하는 LIKE는 B-tree 인덱스를 쓰지 못해 전체를 훑습니다. 앞부분 일치('abc%')로 바꾸거나 전문 검색(Full-text) 인덱스를 검토하세요.".into(), None);
    }
    if NOT_IN_SUB.is_match(sql) {
        push(&mut out, "mid", None, "NOT IN (서브쿼리)".into(), "서브쿼리 결과에 NULL이 하나라도 있으면 결과가 비고, 최적화도 잘 안 됩니다. NOT EXISTS로 바꾸세요.".into(), None);
    }
    if RANDOM_ORDER.is_match(sql) {
        push(&mut out, "mid", None, "무작위 정렬".into(), "모든 행에 난수를 매겨 정렬합니다. 행이 많으면 매우 느립니다. 무작위 id 범위로 고르는 방식을 검토하세요.".into(), None);
    }
    if let Some(c) = OFFSET.captures(sql) {
        let n: u64 = c.get(1).or(c.get(2)).and_then(|m| m.as_str().parse().ok()).unwrap_or(0);
        if n >= 10_000 {
            push(&mut out, "mid", None, format!("큰 OFFSET ({})", rows_txt(n as f64)), "앞의 행을 모두 읽고 버립니다. 마지막으로 본 키 다음부터 읽는 방식(WHERE id > :last ORDER BY id LIMIT n)으로 바꾸세요.".into(), None);
        }
    }
    if UNION.captures_iter(sql).any(|c| c.get(1).is_none()) {
        push(&mut out, "low", None, "UNION (중복 제거)".into(), "UNION은 중복을 없애려고 정렬/해시를 합니다. 중복이 없거나 상관없으면 UNION ALL이 빠릅니다.".into(), None);
    }
    if SELECT_STAR.is_match(sql) {
        push(&mut out, "low", None, "SELECT *".into(), "필요한 컬럼만 적으면 읽고 보내는 데이터가 줄고, 인덱스만으로 답하는(커버링) 계획이 가능해집니다.".into(), None);
    }
    // Flag the nodes the advice points at (worst level wins).
    let rank = |l: &str| match l {
        "high" => 3,
        "mid" => 2,
        "low" => 1,
        _ => 0,
    };
    for a in &out {
        if let Some(i) = a.node
            && rank(a.level) > rank(&nodes[i].flag)
        {
            nodes[i].flag = a.level.to_string();
        }
    }
    out.sort_by_key(|a| std::cmp::Reverse(rank(a.level)));
    if out.is_empty() {
        out.push(Advice { level: "ok", title: "눈에 띄는 문제가 없습니다".into(), detail: "자동 진단 규칙에 걸린 항목이 없습니다. 더 깊은 분석은 'AI에게 묻기'로 테이블 구조와 함께 검토해 보세요.".into(), fix: None, node: None });
    }
    out
}

impl PlanNode {
    fn removed_total(&self, loops: f64) -> Option<f64> {
        self.facts.removed.map(|r| r * loops)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(cols: &[&str], rows: Vec<Vec<Value>>) -> Option<Value> {
        Some(json!({ "results": [{ "type": "rows", "columns": cols.iter().map(|c| json!({ "name": c })).collect::<Vec<_>>(), "rows": rows, "hasMore": false }] }))
    }

    #[test]
    fn mysql_classic_full_scan_and_index_hint() {
        let cols = ["id", "select_type", "table", "partitions", "type", "possible_keys", "key", "key_len", "ref", "rows", "filtered", "Extra"];
        let outs = vec![table(
            &cols,
            vec![
                vec![json!("1"), json!("SIMPLE"), json!("o"), Value::Null, json!("ALL"), Value::Null, Value::Null, Value::Null, Value::Null, json!("998000"), json!("10.00"), json!("Using where; Using filesort")],
                vec![json!("1"), json!("SIMPLE"), json!("c"), Value::Null, json!("eq_ref"), json!("PRIMARY"), json!("PRIMARY"), json!("4"), json!("shop.o.customer_id"), json!("1"), json!("100.00"), Value::Null],
            ],
        )];
        let sql = "SELECT o.*, c.name FROM big_orders o JOIN customers c ON c.id = o.customer_id WHERE o.status = 'PAID' AND o.created_at >= '2024-01-01' ORDER BY o.created_at";
        let mut plan = parse("mysql", false, &outs).unwrap();
        plan.advice = advise("mysql", sql, &mut plan.nodes, false);
        let full = plan.advice.iter().find(|a| a.title.contains("전체 테이블 스캔")).unwrap();
        assert_eq!(full.level, "high");
        assert_eq!(full.fix.as_deref(), Some("CREATE INDEX ix_big_orders_status_created_at ON big_orders (status, created_at);"));
        assert!(plan.advice.iter().any(|a| a.title.contains("filesort")));
        assert!(plan.advice.iter().any(|a| a.title == "SELECT *"));
        assert_eq!(plan.nodes[0].flag, "high");
        assert!(plan.raw.contains("Using filesort"));
    }

    #[test]
    fn mysql_tree_actual() {
        let text = "-> Sort: o.created_at  (cost=100 rows=1000) (actual time=50.1..52.3 rows=2000 loops=1)\n    -> Filter: (o.`status` = 'PAID')  (cost=90 rows=1000) (actual time=0.1..45.0 rows=2000 loops=1)\n        -> Table scan on o  (cost=90 rows=100000) (actual time=0.05..30.0 rows=100000 loops=1)";
        let nodes = mysql_tree(text);
        assert_eq!(nodes.len(), 3);
        assert_eq!((nodes[1].depth, nodes[2].depth), (1, 2));
        assert_eq!(nodes[1].facts.filter, "(o.`status` = 'PAID')");
        assert!(nodes[2].facts.full_scan);
        assert_eq!(nodes[2].object, "o");
        assert_eq!(nodes[0].actual_ms, Some(52.3));
        assert_eq!(nodes[2].rows, Some(100000.0));
    }

    #[test]
    fn postgres_json() {
        let plan_json = json!([{ "Plan": {
            "Node Type": "Sort", "Total Cost": 1500.5, "Plan Rows": 10, "Actual Rows": 50000, "Actual Loops": 1, "Actual Total Time": 120.0,
            "Sort Key": ["o.created_at"], "Sort Method": "external merge", "Sort Space Type": "Disk", "Sort Space Used": 9000,
            "Plans": [{ "Node Type": "Seq Scan", "Relation Name": "big_orders", "Alias": "o", "Total Cost": 1200.0, "Plan Rows": 10, "Actual Rows": 50000,
                "Actual Loops": 1, "Actual Total Time": 80.0, "Filter": "((status)::text = 'PAID'::text)", "Rows Removed by Filter": 950000 }]
        }, "Planning Time": 0.2, "Execution Time": 121.0 }]);
        let outs = vec![table(&["QUERY PLAN"], vec![vec![json!(plan_json.to_string())]])];
        let mut plan = parse("postgresql", true, &outs).unwrap();
        plan.advice = advise("postgresql", "select * from big_orders o where status = 'PAID' order by created_at", &mut plan.nodes, true);
        assert_eq!(plan.nodes.len(), 2);
        assert_eq!(plan.total_ms, Some(121.0));
        let titles: Vec<&str> = plan.advice.iter().map(|a| a.title.as_str()).collect();
        assert!(titles.contains(&"전체 테이블 스캔: big_orders"), "{titles:?}");
        assert!(titles.contains(&"정렬이 디스크를 씀"));
        assert!(titles.iter().any(|t| t.starts_with("예상 행 수가 실제와 크게 다름")));
        let full = plan.advice.iter().find(|a| a.title.starts_with("전체 테이블 스캔")).unwrap();
        assert_eq!(full.fix.as_deref(), Some("CREATE INDEX ix_big_orders_status ON big_orders (status);"));
        assert!(plan.raw.contains("Seq Scan on big_orders o"));
    }

    #[test]
    fn mssql_showplan() {
        let cols = ["StmtText", "StmtId", "NodeId", "Parent", "PhysicalOp", "LogicalOp", "Argument", "EstimateRows", "TotalSubtreeCost", "Warnings", "Type"];
        let outs = vec![
            None,
            table(
                &cols,
                vec![
                    vec![json!("select * from big_orders where customer = 'a'"), json!("1"), json!("1"), json!("0"), Value::Null, Value::Null, Value::Null, json!("50"), json!("12.5"), Value::Null, json!("SELECT")],
                    vec![
                        json!("  |--Clustered Index Scan(OBJECT:([shop].[dbo].[big_orders].[PK_big_orders]), WHERE:(CONVERT_IMPLICIT(nvarchar(50),[shop].[dbo].[big_orders].[customer],0)=[@1]))"),
                        json!("1"),
                        json!("2"),
                        json!("1"),
                        json!("Clustered Index Scan"),
                        json!("Clustered Index Scan"),
                        json!("OBJECT:([shop].[dbo].[big_orders].[PK_big_orders]), WHERE:(CONVERT_IMPLICIT(nvarchar(50),[shop].[dbo].[big_orders].[customer],0)=[@1])"),
                        json!("50000"),
                        json!("12.5"),
                        Value::Null,
                        json!("PLAN_ROW"),
                    ],
                ],
            ),
            None,
        ];
        let mut plan = parse("mssql", false, &outs).unwrap();
        plan.advice = advise("mssql", "select * from big_orders where customer = 'a'", &mut plan.nodes, false);
        assert_eq!(plan.nodes.len(), 1);
        assert_eq!(plan.nodes[0].object, "big_orders · PK_big_orders");
        assert!(plan.advice.iter().any(|a| a.title == "암묵적 형 변환"));
        let full = plan.advice.iter().find(|a| a.title.starts_with("전체 테이블 스캔")).unwrap();
        assert_eq!(full.fix.as_deref(), Some("CREATE INDEX ix_big_orders_customer ON big_orders (customer);"));
        assert!(plan.raw.contains("|--Clustered Index Scan"));
    }

    #[test]
    fn oracle_plan_table() {
        let cols = ["ID", "PARENT_ID", "DEPTH", "OPERATION", "OPTIONS", "OBJECT_OWNER", "OBJECT_NAME", "COST", "CARDINALITY", "BYTES", "ACCESS_PREDICATES", "FILTER_PREDICATES"];
        let outs = vec![
            None,
            table(
                &cols,
                vec![
                    vec![json!("0"), Value::Null, json!("0"), json!("SELECT STATEMENT"), Value::Null, Value::Null, Value::Null, json!("900"), json!("20000"), Value::Null, Value::Null, Value::Null],
                    vec![json!("1"), json!("0"), json!("1"), json!("TABLE ACCESS"), json!("FULL"), json!("SHOP"), json!("BIG_ORDERS"), json!("900"), json!("20000"), Value::Null, Value::Null, json!("\"STATUS\"='PAID'")],
                ],
            ),
            None,
        ];
        let mut plan = parse("oracle", false, &outs).unwrap();
        plan.advice = advise("oracle", "SELECT id FROM big_orders WHERE status = 'PAID'", &mut plan.nodes, false);
        let full = plan.advice.iter().find(|a| a.title.starts_with("전체 테이블 스캔")).unwrap();
        assert_eq!(full.fix.as_deref(), Some("CREATE INDEX ix_big_orders_status ON BIG_ORDERS (STATUS);"));
        assert_eq!(plan.nodes[1].depth, 1);
        assert!(render(&plan.nodes).contains("TABLE ACCESS FULL"));
    }

    #[test]
    fn statement_text_rules() {
        let mut nodes = vec![PlanNode { op: "x".into(), ..Default::default() }];
        let a = advise("mysql", "select id from t where year(created_at) = 2024 and name like '%kim' and id not in (select x from y) limit 50000, 10", &mut nodes, false);
        let titles: Vec<&str> = a.iter().map(|x| x.title.as_str()).collect();
        assert!(titles.iter().any(|t| t.starts_with("조건에서 컬럼에 함수를 씀: YEAR(created_at)")), "{titles:?}");
        assert!(titles.contains(&"LIKE '%…' 앞쪽 와일드카드"));
        assert!(titles.contains(&"NOT IN (서브쿼리)"));
        assert!(titles.iter().any(|t| t.starts_with("큰 OFFSET")));
        let ms = advise("mssql", "select id from t where name = '도서' and memo = N'메모' -- '주석'", &mut nodes, false);
        assert!(ms.iter().any(|x| x.title == "한글 문자열에 N 접두사 없음"));
        let ms = advise("mssql", "select id from t where name = N'도서'", &mut nodes, false);
        assert!(!ms.iter().any(|x| x.title == "한글 문자열에 N 접두사 없음"));
        // CONVERT_IMPLICIT of an expression or parameter keeps the index; of a column it does not.
        assert!(!MS_CONVERT_COL.is_match("[Expr1001]=CONVERT_IMPLICIT(int,[Expr1006],0)"));
        assert!(!MS_CONVERT_COL.is_match("[t].[c]=CONVERT_IMPLICIT(nvarchar(4000),[@1],0)"));
        assert!(MS_CONVERT_COL.is_match("CONVERT_IMPLICIT(nvarchar(50),[shop].[dbo].[t].[code],0)=[@1]"));
        let clean = advise("mysql", "select id from t where id = 1", &mut nodes, false);
        assert_eq!(clean[0].level, "ok");
    }

    #[test]
    fn steps_per_kind() {
        assert!(steps("oracle", "select 1 from dual", true, "t").is_err());
        let s = steps("mssql", "select 1", false, "t").unwrap();
        assert!(s[1].compile_only && s[2].cleanup);
        assert!(steps("postgresql", "select 1", true, "t").unwrap()[0].sql.starts_with("EXPLAIN (ANALYZE"));
    }
}
