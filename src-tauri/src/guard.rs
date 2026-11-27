//! SQL statement splitter and risk classifier (the "danger guard").
//!
//! Every statement — typed in the editor or sent by an AI agent over MCP — goes through
//! [`analyze`] before it reaches the database. The UI and MCP use the same rules, so what the
//! user is asked to confirm is exactly what runs.
//!
//! Splitting understands quotes ('..', "..", `..`, [..] on SQL Server), comments (--, /* */,
//! # on MySQL/MariaDB), PostgreSQL dollar quotes and Oracle q'[..]' literals. PL/SQL blocks
//! (BEGIN/DECLARE/CREATE PROCEDURE …) are kept whole until a line holding only `/` (or `GO`),
//! like SQL*Plus. A `GO` or `/` line ends any statement.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Risk {
    /// Reads only (SELECT, SHOW, EXPLAIN …).
    Read,
    /// Changes rows (INSERT, UPDATE … WHERE, CALL …).
    Write,
    /// Changes structure or permissions (CREATE, ALTER, GRANT …).
    Ddl,
    /// Destroys data or affects every row (DROP, TRUNCATE, UPDATE/DELETE without WHERE …).
    Danger,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Statement {
    /// Position in the original text, in UTF-16 code units (what the editor uses).
    pub from: usize,
    pub to: usize,
    /// The statement as sent to the driver (no trailing `;` unless it is a PL/SQL block).
    pub sql: String,
    pub risk: Risk,
    /// Main keyword, e.g. `SELECT`, `DELETE`, `ALTER TABLE`.
    pub verb: String,
    /// Why the statement got its risk level (Korean, shown in the confirm dialog).
    pub reasons: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    MySql,
    Postgres,
    SqlServer,
    Oracle,
    Generic,
}

impl Dialect {
    pub fn from_kind(kind: &str) -> Self {
        match kind {
            "mysql" | "mariadb" => Dialect::MySql,
            "postgresql" => Dialect::Postgres,
            "mssql" => Dialect::SqlServer,
            "oracle" | "tibero" => Dialect::Oracle,
            _ => Dialect::Generic,
        }
    }
}

/// Splits `text` into statements and classifies each.
pub fn analyze(text: &str, dialect: Dialect) -> Vec<Statement> {
    let utf16 = Utf16Map::new(text);
    split(text, dialect)
        .into_iter()
        .filter_map(|(s, e)| {
            let raw = &text[s..e];
            let lead = raw.len() - raw.trim_start().len();
            let body = raw.trim();
            if is_blank_sql(body, dialect) {
                return None;
            }
            let (from, to) = (s + lead, s + lead + body.len());
            let sql = strip_terminator(body);
            let (risk, verb, reasons) = classify(&sql, dialect);
            Some(Statement { from: utf16.at(from), to: utf16.at(to), sql, risk, verb, reasons })
        })
        .collect()
}

/// Byte offset → UTF-16 offset.
struct Utf16Map<'a> {
    text: &'a str,
}

impl<'a> Utf16Map<'a> {
    fn new(text: &'a str) -> Self {
        Self { text }
    }
    fn at(&self, byte: usize) -> usize {
        self.text[..byte].encode_utf16().count()
    }
}

/// Removes a trailing `;` from plain statements; PL/SQL blocks keep their final `END;`.
fn strip_terminator(body: &str) -> String {
    let words = words(body, Dialect::Generic);
    let block = is_block_start(&words);
    let mut s = body.trim_end().to_string();
    if !block {
        while s.ends_with(';') {
            s.pop();
            s = s.trim_end().to_string();
        }
    }
    s
}

fn is_blank_sql(body: &str, dialect: Dialect) -> bool {
    body.trim_matches(|c: char| c == ';' || c.is_whitespace()).is_empty() || !words(body, dialect).iter().any(|w| w.text != ";" && w.text != "=")
}

/// A word at paren depth `depth` (uppercased). Strings and comments are skipped.
#[derive(Debug, Clone)]
struct Word {
    text: String,
    depth: i32,
}

/// Scans quoted / commented regions. Returns the index just after the region starting at `i`,
/// or None when `i` does not start one.
fn skip_region(b: &[u8], i: usize, dialect: Dialect) -> Option<usize> {
    let n = b.len();
    let c = b[i];
    let next = if i + 1 < n { b[i + 1] } else { 0 };
    let word_before = i > 0 && (b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_');
    // -- comment
    if c == b'-' && next == b'-' {
        let mut j = i + 2;
        while j < n && b[j] != b'\n' {
            j += 1;
        }
        return Some(j);
    }
    if c == b'#' && dialect == Dialect::MySql {
        let mut j = i + 1;
        while j < n && b[j] != b'\n' {
            j += 1;
        }
        return Some(j);
    }
    if c == b'/' && next == b'*' {
        let mut j = i + 2;
        while j + 1 < n && !(b[j] == b'*' && b[j + 1] == b'/') {
            j += 1;
        }
        return Some((j + 2).min(n));
    }
    // Oracle q'[ ... ]' literal
    if (c == b'q' || c == b'Q') && next == b'\'' && dialect == Dialect::Oracle && i + 2 < n && !word_before {
        let open = b[i + 2];
        let close = match open {
            b'[' => b']',
            b'(' => b')',
            b'{' => b'}',
            b'<' => b'>',
            o => o,
        };
        let mut j = i + 3;
        while j + 1 < n && !(b[j] == close && b[j + 1] == b'\'') {
            j += 1;
        }
        return Some((j + 2).min(n));
    }
    if c == b'\'' || c == b'"' || c == b'`' || (c == b'[' && dialect == Dialect::SqlServer) {
        let close = if c == b'[' { b']' } else { c };
        let backslash = dialect == Dialect::MySql && c != b'`';
        let mut j = i + 1;
        while j < n {
            if backslash && b[j] == b'\\' {
                j += 2;
                continue;
            }
            if b[j] == close {
                if j + 1 < n && b[j + 1] == close {
                    j += 2;
                    continue;
                }
                return Some(j + 1);
            }
            j += 1;
        }
        return Some(n);
    }
    // PostgreSQL $tag$ ... $tag$
    if c == b'$' && dialect == Dialect::Postgres && !word_before {
        let mut j = i + 1;
        while j < n && (b[j].is_ascii_alphanumeric() || b[j] == b'_') {
            j += 1;
        }
        if j < n && b[j] == b'$' && !(j > i + 1 && b[i + 1].is_ascii_digit()) {
            let tag = &b[i..=j];
            let mut k = j + 1;
            while k + tag.len() <= n {
                if &b[k..k + tag.len()] == tag {
                    return Some(k + tag.len());
                }
                k += 1;
            }
            return Some(n);
        }
    }
    None
}

fn words(sql: &str, dialect: Dialect) -> Vec<Word> {
    let b = sql.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    let mut depth = 0;
    while i < b.len() {
        if let Some(j) = skip_region(b, i, dialect) {
            // String literals are kept as one opaque word (quotes included) so conditions like
            // 'a' = 'a' can be recognised; their content never matches a keyword.
            if b[i] == b'\'' {
                out.push(Word { text: sql[i..j].to_string(), depth });
            }
            i = j;
            continue;
        }
        let c = b[i];
        if c == b'(' {
            depth += 1;
        } else if c == b')' {
            depth -= 1;
        }
        if c.is_ascii_alphabetic() || c == b'_' {
            let s = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] == b'$') {
                i += 1;
            }
            out.push(Word { text: sql[s..i].to_ascii_uppercase(), depth });
            continue;
        }
        if c == b'=' || c == b';' {
            out.push(Word { text: (c as char).to_string(), depth });
        }
        if c.is_ascii_digit() {
            let s = i;
            while i < b.len() && b[i].is_ascii_digit() {
                i += 1;
            }
            out.push(Word { text: sql[s..i].to_string(), depth });
            continue;
        }
        i += 1;
    }
    out
}

/// BEGIN … END / DECLARE / CREATE PROCEDURE-like statements whose body holds `;`.
fn is_block_start(w: &[Word]) -> bool {
    let t = |k: usize| w.get(k).map(|x| x.text.as_str()).unwrap_or("");
    match t(0) {
        "DECLARE" => true,
        // BEGIN; / BEGIN TRANSACTION / BEGIN WORK are transaction control.
        "BEGIN" => !matches!(t(1), "" | ";" | "TRANSACTION" | "WORK" | "TRAN" | "ISOLATION" | "READ"),
        "CREATE" => {
            let mut k = 1;
            if t(k) == "OR" && t(k + 1) == "REPLACE" {
                k += 2;
            }
            if matches!(t(k), "EDITIONABLE" | "NONEDITIONABLE" | "DEFINER") {
                k += 1;
            }
            matches!(t(k), "PROCEDURE" | "FUNCTION" | "PACKAGE" | "TRIGGER" | "TYPE")
        }
        _ => false,
    }
}

/// Byte ranges of the statements in `text`.
fn split(text: &str, dialect: Dialect) -> Vec<(usize, usize)> {
    let b = text.as_bytes();
    let n = b.len();
    let mut out = Vec::new();
    let mut start = 0;
    let mut i = 0;
    // Whether the current statement is a PL/SQL-like block (decided at its first words).
    let mut block: Option<bool> = None;
    let mut line_start = true;
    while i < n {
        // A line holding only "/" or "GO" ends the statement in every mode.
        if line_start {
            let mut e = i;
            while e < n && b[e] != b'\n' {
                e += 1;
            }
            let line = text[i..e].trim();
            if line == "/" || line.eq_ignore_ascii_case("go") {
                out.push((start, i));
                i = e;
                start = e;
                block = None;
                continue;
            }
        }
        line_start = false;
        if let Some(j) = skip_region(b, i, dialect) {
            if b[i..j].contains(&b'\n') {
                // A region ending a line ("-- comment\n") keeps line detection.
                line_start = j < n && b[j - 1] == b'\n';
            }
            i = j;
            continue;
        }
        let c = b[i];
        if c == b'\n' {
            line_start = true;
        }
        // PostgreSQL bodies are dollar-quoted, so `;` always ends a statement there.
        if block.is_none() && c.is_ascii_alphabetic() && dialect == Dialect::Postgres {
            block = Some(false);
        }
        if block.is_none() && c.is_ascii_alphabetic() {
            // Decide on the first few words of the statement.
            let ahead_end = (i + 200).min(n);
            let mut ahead_end = ahead_end;
            while !text.is_char_boundary(ahead_end) {
                ahead_end -= 1;
            }
            let w = words(&text[i..ahead_end], dialect);
            block = Some(is_block_start(&w));
        }
        if c == b';' && block != Some(true) {
            out.push((start, i + 1));
            start = i + 1;
            block = None;
        }
        i += 1;
    }
    if start < n {
        out.push((start, n));
    }
    out
}

fn has(w: &[Word], kw: &str) -> bool {
    w.iter().any(|x| x.text == kw)
}

fn has_top(w: &[Word], kw: &str) -> bool {
    w.iter().any(|x| x.depth == 0 && x.text == kw)
}

/// `WHERE 1=1`, `WHERE TRUE`, `WHERE 1=1 OR …`: a condition that matches every row.
fn trivially_true_where(sql: &str, w: &[Word]) -> bool {
    let Some(pos) = w.iter().position(|x| x.depth == 0 && x.text == "WHERE") else {
        return false;
    };
    let rest: Vec<&str> = w[pos + 1..].iter().filter(|x| x.depth == 0).map(|x| x.text.as_str()).collect();
    let _ = sql;
    match rest.as_slice() {
        ["TRUE"] | ["TRUE", "OR", ..] | ["1"] => true,
        [a, "=", b] | [a, "=", b, "OR", ..] => a == b,
        _ => false,
    }
}

fn classify(sql: &str, dialect: Dialect) -> (Risk, String, Vec<String>) {
    let w = words(sql, dialect);
    let t = |k: usize| w.get(k).map(|x| x.text.as_str()).unwrap_or("");
    let first = t(0).to_string();
    let mut reasons = Vec::new();
    let risk = match first.as_str() {
        "SELECT" | "WITH" | "VALUES" | "TABLE" => {
            let dml = ["INSERT", "UPDATE", "DELETE", "MERGE"].iter().find(|k| has(&w, k));
            if first == "WITH" && let Some(k) = dml {
                // Data-modifying CTE: judge it by its verb.
                let inner: Vec<Word> = w.iter().skip_while(|x| x.text != **k).cloned().collect();
                return classify_dml(k, &inner, sql, reasons);
            }
            if has_top(&w, "INTO") {
                reasons.push("SELECT … INTO: 새 테이블이나 파일에 결과를 씁니다.".into());
                Risk::Write
            } else if has_top(&w, "FOR") && has_top(&w, "UPDATE") {
                reasons.push("FOR UPDATE: 조회한 행을 잠급니다 (트랜잭션이 끝날 때까지).".into());
                Risk::Write
            } else {
                Risk::Read
            }
        }
        "SHOW" | "DESC" | "DESCRIBE" | "HELP" | "USE" | "PRAGMA" | "ROLLBACK" | "SAVEPOINT" | "RELEASE" | "START" => Risk::Read,
        "SET" => Risk::Read,
        "BEGIN" if !is_block_start(&w) => Risk::Read,
        "EXPLAIN" => {
            if has(&w, "ANALYZE") || has(&w, "ANALYSE") {
                // EXPLAIN ANALYZE actually runs the statement.
                let inner_start = w.iter().position(|x| matches!(x.text.as_str(), "SELECT" | "INSERT" | "UPDATE" | "DELETE" | "MERGE" | "WITH"));
                match inner_start {
                    Some(p) if w[p].text != "SELECT" && w[p].text != "WITH" => {
                        reasons.push("EXPLAIN ANALYZE는 문장을 실제로 실행합니다.".into());
                        let k = w[p].text.clone();
                        return classify_dml(&k, &w[p..], sql, reasons);
                    }
                    _ => Risk::Read,
                }
            } else {
                Risk::Read
            }
        }
        "INSERT" | "UPDATE" | "DELETE" | "MERGE" | "REPLACE" | "UPSERT" => return classify_dml(&first, &w, sql, reasons),
        "COMMIT" => {
            reasons.push("COMMIT: 지금까지의 변경을 확정합니다.".into());
            Risk::Write
        }
        "CALL" | "EXEC" | "EXECUTE" | "DO" => {
            reasons.push("프로시저 실행: 안에서 무엇을 바꾸는지 알 수 없습니다.".into());
            Risk::Write
        }
        // MariaDB `ANALYZE [FORMAT=JSON] <statement>`: runs the statement and reports its plan.
        "ANALYZE" if w.get(1).is_some_and(|x| matches!(x.text.as_str(), "SELECT" | "INSERT" | "UPDATE" | "DELETE" | "WITH" | "FORMAT" | "REPLACE")) => {
            let inner_start = w.iter().position(|x| matches!(x.text.as_str(), "SELECT" | "INSERT" | "UPDATE" | "DELETE" | "REPLACE" | "WITH"));
            match inner_start {
                Some(p) if w[p].text != "SELECT" && w[p].text != "WITH" => {
                    reasons.push("ANALYZE는 문장을 실제로 실행합니다.".into());
                    let k = w[p].text.clone();
                    return classify_dml(&k, &w[p..], sql, reasons);
                }
                _ => Risk::Read,
            }
        }
        "COPY" | "LOAD" | "LOCK" | "FLUSH" | "ANALYZE" | "VACUUM" | "OPTIMIZE" | "REINDEX" | "CLUSTER" | "REFRESH" | "MSCK" => {
            reasons.push(format!("{first}: 데이터나 잠금 상태를 바꿉니다."));
            Risk::Write
        }
        "BEGIN" | "DECLARE" => {
            reasons.push("PL/SQL 블록: 안의 문장이 모두 실행됩니다.".into());
            if has(&w, "DROP") || has(&w, "TRUNCATE") {
                reasons.push("블록 안에 DROP/TRUNCATE가 있습니다.".into());
                Risk::Danger
            } else if has(&w, "IMMEDIATE") {
                reasons.push("EXECUTE IMMEDIATE(동적 SQL)가 있습니다.".into());
                Risk::Danger
            } else {
                Risk::Write
            }
        }
        "DROP" => {
            reasons.push(format!("DROP {}: 객체와 데이터가 삭제됩니다. 되돌릴 수 없습니다.", t(1)));
            Risk::Danger
        }
        "TRUNCATE" => {
            reasons.push("TRUNCATE: 테이블의 모든 행이 삭제됩니다. 대부분의 DB에서 롤백할 수 없습니다.".into());
            Risk::Danger
        }
        "PURGE" | "SHUTDOWN" | "KILL" => {
            reasons.push(format!("{first}: 되돌릴 수 없는 관리 명령입니다."));
            Risk::Danger
        }
        "ALTER" => {
            if t(1) == "SYSTEM" || t(1) == "DATABASE" {
                reasons.push(format!("ALTER {}: 서버 전체 설정을 바꿉니다.", t(1)));
                Risk::Danger
            } else if has_top(&w, "DROP") {
                reasons.push("ALTER … DROP: 컬럼·제약조건·파티션이 삭제됩니다.".into());
                Risk::Danger
            } else if has_top(&w, "TRUNCATE") {
                reasons.push("ALTER … TRUNCATE: 파티션 데이터가 삭제됩니다.".into());
                Risk::Danger
            } else {
                reasons.push(format!("ALTER {}: 구조를 바꿉니다.", t(1)));
                Risk::Ddl
            }
        }
        "CREATE" => {
            if t(1) == "OR" && t(2) == "REPLACE" {
                reasons.push("CREATE OR REPLACE: 같은 이름의 기존 객체를 덮어씁니다.".into());
            } else {
                reasons.push("CREATE: 새 객체를 만듭니다.".into());
            }
            Risk::Ddl
        }
        "RENAME" | "COMMENT" => {
            reasons.push(format!("{first}: 구조를 바꿉니다."));
            Risk::Ddl
        }
        "GRANT" | "REVOKE" => {
            reasons.push(format!("{first}: 권한을 바꿉니다."));
            Risk::Ddl
        }
        "" => Risk::Read,
        _ => {
            reasons.push(format!("알 수 없는 명령 {first}: 변경 작업으로 취급합니다."));
            Risk::Write
        }
    };
    let verb = match first.as_str() {
        "CREATE" | "ALTER" | "DROP" if t(1) == "OR" => format!("{first} OR REPLACE {}", t(3)),
        "CREATE" | "ALTER" | "DROP" | "TRUNCATE" => format!("{first} {}", t(1)).trim().to_string(),
        _ => first,
    };
    (risk, verb, reasons)
}

fn classify_dml(verb: &str, w: &[Word], sql: &str, mut reasons: Vec<String>) -> (Risk, String, Vec<String>) {
    let risk = match verb {
        "UPDATE" | "DELETE" => {
            // The WHERE that counts is the statement's own (depth 0), not one in a subquery.
            let base = w.first().map(|x| x.depth).unwrap_or(0);
            let own: Vec<Word> = w.iter().filter(|x| x.depth == base).map(|x| Word { text: x.text.clone(), depth: 0 }).collect();
            if !has_top(&own, "WHERE") {
                reasons.push(format!("WHERE 없는 {verb}: 테이블의 모든 행이 {}.", if verb == "UPDATE" { "바뀝니다" } else { "삭제됩니다" }));
                Risk::Danger
            } else if trivially_true_where(sql, &own) {
                reasons.push(format!("{verb}의 WHERE 조건이 항상 참입니다 (모든 행 대상)."));
                Risk::Danger
            } else {
                reasons.push(format!("{verb}: 조건에 맞는 행이 {}.", if verb == "UPDATE" { "바뀝니다" } else { "삭제됩니다" }));
                Risk::Write
            }
        }
        "MERGE" => {
            reasons.push("MERGE: 행을 넣거나 바꾸거나 지웁니다.".into());
            if has(w, "DELETE") { Risk::Danger } else { Risk::Write }
        }
        "REPLACE" => {
            reasons.push("REPLACE: 같은 키의 기존 행을 지우고 새로 넣습니다.".into());
            Risk::Write
        }
        _ => {
            reasons.push(format!("{verb}: 행을 추가합니다."));
            Risk::Write
        }
    };
    (risk, verb.to_string(), reasons)
}

/// Settings that decide which statements need a confirmation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ConfirmWrite {
    /// Confirm INSERT/UPDATE/DELETE on production connections only.
    #[default]
    Prod,
    Always,
    Never,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum Decision {
    Allow,
    /// Ask first; `strong` means the user must type the connection name.
    Confirm { strong: bool },
    Block { reason: String },
}

/// What to do with a statement of `risk` on a connection.
pub fn decide(risk: Risk, prod: bool, read_only: bool, confirm_write: ConfirmWrite, confirm_ddl: bool) -> Decision {
    if read_only && risk > Risk::Read {
        return Decision::Block { reason: "읽기 전용 연결에서는 변경 문장을 실행할 수 없습니다.".into() };
    }
    match risk {
        Risk::Read => Decision::Allow,
        Risk::Write => match confirm_write {
            ConfirmWrite::Always => Decision::Confirm { strong: false },
            ConfirmWrite::Prod if prod => Decision::Confirm { strong: false },
            _ => Decision::Allow,
        },
        Risk::Ddl => {
            if confirm_ddl || prod {
                Decision::Confirm { strong: prod }
            } else {
                Decision::Allow
            }
        }
        Risk::Danger => Decision::Confirm { strong: prod },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(sql: &str, d: Dialect) -> Statement {
        let v = analyze(sql, d);
        assert_eq!(v.len(), 1, "{sql}: {v:?}");
        v.into_iter().next().unwrap()
    }

    fn risk(sql: &str) -> Risk {
        one(sql, Dialect::Generic).risk
    }

    #[test]
    fn reads() {
        assert_eq!(risk("select * from t"), Risk::Read);
        assert_eq!(risk("  -- hi\n SELECT 1;"), Risk::Read);
        assert_eq!(risk("with a as (select 1) select * from a"), Risk::Read);
        assert_eq!(risk("show tables"), Risk::Read);
        assert_eq!(risk("explain select 1"), Risk::Read);
        assert_eq!(risk("(select 1) union (select 2)"), Risk::Read);
        assert_eq!(risk("select 'drop table x' from dual"), Risk::Read);
    }

    #[test]
    fn writes() {
        assert_eq!(risk("insert into t values (1)"), Risk::Write);
        assert_eq!(risk("update t set a=1 where id=3"), Risk::Write);
        assert_eq!(risk("delete from t where id in (select id from u)"), Risk::Write);
        assert_eq!(risk("select * into t2 from t"), Risk::Write);
        assert_eq!(risk("select * from t for update"), Risk::Write);
        assert_eq!(risk("call p()"), Risk::Write);
        assert_eq!(risk("frobnicate"), Risk::Write);
    }

    #[test]
    fn dangers() {
        assert_eq!(risk("drop table t"), Risk::Danger);
        assert_eq!(risk("TRUNCATE TABLE t"), Risk::Danger);
        assert_eq!(risk("delete from t"), Risk::Danger);
        assert_eq!(risk("update t set a = (select max(b) from u where u.x = 1)"), Risk::Danger);
        assert_eq!(risk("update t set a=1 where 1=1"), Risk::Danger);
        assert_eq!(risk("delete from t where 'a' = 'a'"), Risk::Danger);
        assert_eq!(risk("delete from t where 1=1 or id=3"), Risk::Danger);
        assert_eq!(risk("alter table t drop column c"), Risk::Danger);
        assert_eq!(risk("with x as (select 1) delete from t"), Risk::Danger);
        assert_eq!(risk("explain analyze delete from t"), Risk::Danger);
        assert_eq!(risk("analyze select * from t"), Risk::Read);
        assert_eq!(risk("analyze format=json select 1"), Risk::Read);
        assert_eq!(risk("analyze delete from t where id = 1"), Risk::Write);
        assert_eq!(risk("analyze delete from t"), Risk::Danger);
        assert_eq!(risk("analyze table t"), Risk::Write);
        assert_eq!(risk("merge into t using s on (t.id=s.id) when matched then delete"), Risk::Danger);
    }

    #[test]
    fn where_1_eq_1_and_is_fine() {
        assert_eq!(risk("update t set a=1 where 1=1 and id=5"), Risk::Write);
    }

    #[test]
    fn ddl() {
        assert_eq!(risk("create table t (a int)"), Risk::Ddl);
        assert_eq!(risk("alter table t add c int"), Risk::Ddl);
        assert_eq!(risk("grant select on t to u"), Risk::Ddl);
        let s = one("create or replace view v as select 1", Dialect::Generic);
        assert_eq!(s.risk, Risk::Ddl);
        assert!(s.reasons[0].contains("덮어"));
    }

    #[test]
    fn splits_scripts() {
        let v = analyze("select 1; select ';' ; -- x;\n delete from t where a=1;", Dialect::Generic);
        assert_eq!(v.len(), 3);
        assert_eq!(v[1].sql, "select ';'");
        assert_eq!(v[2].sql, "-- x;\n delete from t where a=1");
        assert_eq!(v[2].risk, Risk::Write);
    }

    #[test]
    fn comment_only_dropped() {
        assert!(analyze("-- nothing\n/* here */ ;;", Dialect::Generic).is_empty());
    }

    #[test]
    fn utf16_offsets() {
        let text = "select '한글'; select 2";
        let v = analyze(text, Dialect::Generic);
        assert_eq!(v.len(), 2);
        let u: Vec<u16> = text.encode_utf16().collect();
        assert_eq!(String::from_utf16(&u[v[1].from..v[1].to]).unwrap(), "select 2");
    }

    #[test]
    fn plsql_block_kept_whole() {
        let text = "BEGIN\n  UPDATE t SET a=1 WHERE id=1;\n  COMMIT;\nEND;\n/\nselect 1 from dual;";
        let v = analyze(text, Dialect::Oracle);
        assert_eq!(v.len(), 2, "{v:?}");
        assert!(v[0].sql.ends_with("END;"));
        assert_eq!(v[0].risk, Risk::Write);
        assert_eq!(v[1].sql, "select 1 from dual");
    }

    #[test]
    fn create_procedure_block() {
        let text = "create or replace procedure p as begin delete from t; end;\n/\n";
        let v = analyze(text, Dialect::Oracle);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].risk, Risk::Ddl);
    }

    #[test]
    fn begin_transaction_is_not_block() {
        let v = analyze("begin; update t set a=1 where id=2; commit;", Dialect::Postgres);
        assert_eq!(v.len(), 3);
        assert_eq!(v[0].risk, Risk::Read);
    }

    #[test]
    fn postgres_dollar_quotes() {
        let text = "create function f() returns int as $$ begin delete from t; return 1; end $$ language plpgsql; select 1";
        let v = analyze(text, Dialect::Postgres);
        assert_eq!(v.len(), 2, "{v:?}");
    }

    #[test]
    fn mssql_go_and_brackets() {
        let text = "select [a;b] from t\nGO\ndrop table [x]";
        let v = analyze(text, Dialect::SqlServer);
        assert_eq!(v.len(), 2);
        assert_eq!(v[1].risk, Risk::Danger);
    }

    #[test]
    fn mysql_backslash_and_hash() {
        let v = analyze("select 'it\\'s; ok' # c;\n; drop table t", Dialect::MySql);
        assert_eq!(v.len(), 2, "{v:?}");
        assert_eq!(v[1].risk, Risk::Danger);
    }

    #[test]
    fn decisions() {
        use ConfirmWrite::*;
        assert_eq!(decide(Risk::Read, true, false, Always, true), Decision::Allow);
        assert_eq!(decide(Risk::Write, false, false, Prod, true), Decision::Allow);
        assert_eq!(decide(Risk::Write, true, false, Prod, true), Decision::Confirm { strong: false });
        assert_eq!(decide(Risk::Danger, false, false, Never, false), Decision::Confirm { strong: false });
        assert_eq!(decide(Risk::Danger, true, false, Never, false), Decision::Confirm { strong: true });
        assert!(matches!(decide(Risk::Write, false, true, Never, false), Decision::Block { .. }));
    }
}
