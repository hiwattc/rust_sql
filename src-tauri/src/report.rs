//! Reports: read-only queries (datasets) whose results fill an HTML template.
//!
//! - A report has screen parameters (조회 변수), datasets (SELECTs using `:name` parameters and
//!   optional `[[ ... ]]` blocks), a Jinja2 template (minijinja) and CSS.
//! - Parameters become JDBC bind values (bridge `query` op), never text: no SQL injection.
//! - Every dataset goes through the guard and must be a single read statement.
//! - Saved as `<config>/reports/<id>.json`; each save keeps the previous version in
//!   `reports/.history/<id>/` (last [`HISTORY_KEEP`]).
//! - Charts and tables are declared in the template (`data-chart`, `data-table`) and drawn by
//!   the report runtime inside a sandboxed iframe whose CSP only allows that runtime's script.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Instant;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::db::{Db, Outcome};
use crate::error::AppError;
use crate::guard::{self, Dialect, Risk};
use crate::history::{Entry, now_ms};
use crate::store::{ConnConfig, Settings, new_id, norm_folder};

pub const HISTORY_KEEP: usize = 20;
pub const DEFAULT_MAX_ROWS: u32 = 5000;
pub const MAX_ROWS_LIMIT: u32 = 100_000;

pub fn report_key(conn_id: &str) -> String {
    format!("rpt:{conn_id}")
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct ParamOption {
    pub value: String,
    pub label: String,
}

/// A screen parameter. `kind`: text | number | date | datetime | select | multi | bool.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Param {
    pub name: String,
    pub label: String,
    pub kind: String,
    /// Literal, or for dates: today, today-7, month_start, month_end, prev_month_start,
    /// prev_month_end, year_start. For multi: values separated by commas.
    pub default: String,
    pub required: bool,
    pub options: Vec<ParamOption>,
    /// SELECT returning value[, label] for select / multi (runs on the report's connection).
    pub options_sql: String,
    pub placeholder: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Dataset {
    pub name: String,
    /// Empty: the report's connection.
    pub conn_id: String,
    pub sql: String,
    /// 0: [`DEFAULT_MAX_ROWS`].
    pub max_rows: u32,
    /// Always query (never reuse a cached result), for data that changes all the time.
    pub no_cache: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Report {
    pub id: String,
    pub name: String,
    pub folder: String,
    pub description: String,
    pub conn_id: String,
    pub params: Vec<Param>,
    pub datasets: Vec<Dataset>,
    pub template: String,
    pub css: String,
    pub updated_at: i64,
    /// "ui" or "mcp:<client>".
    pub updated_by: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub id: String,
    pub name: String,
    pub folder: String,
    pub description: String,
    pub conn_id: String,
    pub datasets: usize,
    pub updated_at: i64,
    pub updated_by: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Version {
    pub ts: i64,
    pub name: String,
    pub updated_by: String,
    pub deleted: bool,
}

// ---- storage ----

pub struct ReportStore {
    dir: PathBuf,
    lock: Mutex<()>,
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)
}

impl ReportStore {
    pub fn new(config_dir: &Path) -> Self {
        Self { dir: config_dir.join("reports"), lock: Mutex::new(()) }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn path(&self, id: &str) -> Result<PathBuf, AppError> {
        if !valid_id(id) {
            return Err(AppError::new("리포트 id가 올바르지 않습니다.", id.to_string()));
        }
        Ok(self.dir.join(format!("{id}.json")))
    }

    fn hist_dir(&self, id: &str) -> PathBuf {
        self.dir.join(".history").join(id)
    }

    fn read_file(path: &Path) -> Option<Report> {
        let text = std::fs::read_to_string(path).ok()?;
        match serde_json::from_str(&text) {
            Ok(r) => Some(r),
            Err(e) => {
                tracing::warn!(file = %path.display(), error = %e, "report unreadable");
                None
            }
        }
    }

    pub fn list(&self) -> Vec<Summary> {
        let _g = self.lock.lock().unwrap();
        let mut out: Vec<Summary> = std::fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok())
            .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
            .filter_map(|e| Self::read_file(&e.path()))
            .map(|r| Summary {
                datasets: r.datasets.len(),
                id: r.id,
                name: r.name,
                folder: r.folder,
                description: r.description,
                conn_id: r.conn_id,
                updated_at: r.updated_at,
                updated_by: r.updated_by,
            })
            .collect();
        out.sort_by(|a, b| a.folder.cmp(&b.folder).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
        out
    }

    pub fn get(&self, id: &str) -> Result<Report, AppError> {
        let p = self.path(id)?;
        let _g = self.lock.lock().unwrap();
        Self::read_file(&p).ok_or_else(|| AppError::new("리포트를 찾을 수 없습니다.", id.to_string()))
    }

    /// Finds by id, else by name (case-insensitive; must be unique).
    pub fn find(&self, key: &str) -> Result<Report, String> {
        let key = key.trim();
        if valid_id(key)
            && let Ok(r) = self.get(key)
        {
            return Ok(r);
        }
        let hits: Vec<Summary> = self.list().into_iter().filter(|s| s.name.eq_ignore_ascii_case(key)).collect();
        match hits.len() {
            1 => self.get(&hits[0].id).map_err(|e| e.user_message),
            0 => Err(format!("리포트 '{key}'을(를) 찾을 수 없습니다. list_reports로 id를 확인하세요.")),
            _ => Err(format!("이름이 '{key}'인 리포트가 여러 개입니다. id로 지정하세요: {}", hits.iter().map(|s| s.id.as_str()).collect::<Vec<_>>().join(", "))),
        }
    }

    /// Saves `r` (a new id when empty), keeping the previous version in the history.
    pub fn save(&self, mut r: Report, by: &str) -> Result<Report, AppError> {
        normalize(&mut r)?;
        if r.id.is_empty() {
            r.id = new_id();
        }
        let p = self.path(&r.id)?;
        let _g = self.lock.lock().unwrap();
        std::fs::create_dir_all(&self.dir).map_err(|e| AppError::new("리포트 폴더를 만들지 못했습니다.", e))?;
        if let Some(prev) = Self::read_file(&p) {
            self.keep_version(&prev, false);
        }
        r.updated_at = now_ms().max(r.updated_at + 1);
        r.updated_by = by.to_string();
        let text = serde_json::to_string_pretty(&r).map_err(|e| AppError::new("리포트를 저장하지 못했습니다.", e))?;
        write_atomic(&p, &text).map_err(|e| AppError::new("리포트 파일을 쓰지 못했습니다.", e))?;
        Ok(r)
    }

    fn keep_version(&self, prev: &Report, deleted: bool) {
        let d = self.hist_dir(&prev.id);
        if std::fs::create_dir_all(&d).is_err() {
            return;
        }
        let name = format!("{}{}.json", prev.updated_at, if deleted { "-deleted" } else { "" });
        if let Ok(text) = serde_json::to_string_pretty(prev) {
            let _ = std::fs::write(d.join(name), text);
        }
        let mut files: Vec<PathBuf> = std::fs::read_dir(&d).into_iter().flatten().filter_map(|e| e.ok().map(|e| e.path())).collect();
        files.sort();
        while files.len() > HISTORY_KEEP {
            let _ = std::fs::remove_file(files.remove(0));
        }
    }

    pub fn delete(&self, id: &str) -> Result<(), AppError> {
        let p = self.path(id)?;
        let _g = self.lock.lock().unwrap();
        if let Some(prev) = Self::read_file(&p) {
            self.keep_version(&prev, true);
        }
        std::fs::remove_file(&p).map_err(|e| AppError::new("리포트를 삭제하지 못했습니다.", e))
    }

    pub fn versions(&self, id: &str) -> Result<Vec<Version>, AppError> {
        self.path(id)?;
        let mut out: Vec<Version> = std::fs::read_dir(self.hist_dir(id))
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter_map(|p| {
                let stem = p.file_stem()?.to_string_lossy().to_string();
                let deleted = stem.ends_with("-deleted");
                let ts: i64 = stem.trim_end_matches("-deleted").parse().ok()?;
                let r = Self::read_file(&p)?;
                Some(Version { ts, name: r.name, updated_by: r.updated_by, deleted })
            })
            .collect();
        out.sort_by_key(|v| std::cmp::Reverse(v.ts));
        Ok(out)
    }

    pub fn version(&self, id: &str, ts: i64) -> Result<Report, AppError> {
        self.path(id)?;
        let d = self.hist_dir(id);
        [format!("{ts}.json"), format!("{ts}-deleted.json")]
            .iter()
            .find_map(|n| Self::read_file(&d.join(n)))
            .ok_or_else(|| AppError::new("그 버전을 찾을 수 없습니다.", format!("{id}@{ts}")))
    }

    /// Reports deleted earlier (newest version of each), for 복원.
    pub fn deleted(&self) -> Vec<Version> {
        let root = self.dir.join(".history");
        let mut out = Vec::new();
        for e in std::fs::read_dir(&root).into_iter().flatten().filter_map(|e| e.ok()) {
            let id = e.file_name().to_string_lossy().to_string();
            if !valid_id(&id) || self.dir.join(format!("{id}.json")).exists() {
                continue;
            }
            if let Ok(v) = self.versions(&id)
                && let Some(first) = v.into_iter().next()
            {
                out.push(Version { name: format!("{}|{}", id, first.name), ..first });
            }
        }
        out
    }
}

/// Dataset and parameter names become template variables: letters (any script), digits, _.
pub fn valid_name(n: &str) -> bool {
    let mut c = n.chars();
    matches!(c.next(), Some(f) if f.is_alphabetic() || f == '_') && c.all(|x| x.is_alphanumeric() || x == '_') && n.chars().count() <= 64
}

const KINDS: [&str; 7] = ["text", "number", "date", "datetime", "select", "multi", "bool"];
/// Names the template uses for other things.
const RESERVED: [&str; 6] = ["ds", "params", "report", "now", "loop", "range"];

fn normalize(r: &mut Report) -> Result<(), AppError> {
    let bad = |m: String| Err(AppError::new(m.clone(), m));
    r.name = r.name.trim().to_string();
    if r.name.is_empty() {
        return bad("리포트 이름을 입력하세요.".into());
    }
    r.folder = norm_folder(&r.folder);
    let mut seen = Vec::<String>::new();
    for p in &mut r.params {
        p.name = p.name.trim().to_string();
        if p.kind.is_empty() {
            p.kind = "text".into();
        }
        if !valid_name(&p.name) {
            return bad(format!("조회 변수 이름 '{}'은(는) 쓸 수 없습니다 (글자로 시작, 글자·숫자·_만).", p.name));
        }
        if !KINDS.contains(&p.kind.as_str()) {
            return bad(format!("조회 변수 '{}'의 종류 '{}'은(는) 없습니다 ({}).", p.name, p.kind, KINDS.join(", ")));
        }
        if seen.contains(&p.name) {
            return bad(format!("조회 변수 이름 '{}'이(가) 중복됩니다.", p.name));
        }
        seen.push(p.name.clone());
    }
    let mut seen = Vec::<String>::new();
    for d in &mut r.datasets {
        d.name = d.name.trim().to_string();
        if !valid_name(&d.name) || RESERVED.contains(&d.name.as_str()) {
            return bad(format!("데이터셋 이름 '{}'은(는) 쓸 수 없습니다 (글자로 시작, 글자·숫자·_만, ds/params/report 제외).", d.name));
        }
        if seen.contains(&d.name) {
            return bad(format!("데이터셋 이름 '{}'이(가) 중복됩니다.", d.name));
        }
        seen.push(d.name.clone());
        d.max_rows = d.max_rows.min(MAX_ROWS_LIMIT);
    }
    Ok(())
}

// ---- parameters ----

/// Default value of a parameter (dates relative to today, local time).
pub fn default_value(p: &Param) -> Value {
    let d = p.default.trim();
    match p.kind.as_str() {
        "date" | "datetime" => match relative_date(d) {
            Some(v) => json!(if p.kind == "datetime" { format!("{v} 00:00") } else { v }),
            None => json!(d),
        },
        "multi" => Value::Array(d.split(',').map(str::trim).filter(|x| !x.is_empty()).map(|x| json!(x)).collect()),
        "bool" => json!(matches!(d.to_lowercase().as_str(), "true" | "1" | "y" | "yes")),
        _ => json!(d),
    }
}

fn relative_date(d: &str) -> Option<String> {
    use chrono::{Datelike, Duration, Local, NaiveDate};
    let today = Local::now().date_naive();
    let first = |y: i32, m: u32| NaiveDate::from_ymd_opt(y, m, 1);
    let (y, m) = (today.year(), today.month());
    let next = if m == 12 { first(y + 1, 1) } else { first(y, m + 1) };
    let prev = if m == 1 { first(y - 1, 12) } else { first(y, m - 1) };
    let date = match d {
        "today" => Some(today),
        "month_start" => first(y, m),
        "month_end" => next.map(|n| n - Duration::days(1)),
        "prev_month_start" => prev,
        "prev_month_end" => first(y, m).map(|n| n - Duration::days(1)),
        "year_start" => first(y, 1),
        _ => {
            let rest = d.strip_prefix("today")?;
            let n: i64 = rest.trim().replace(' ', "").parse().ok()?;
            Some(today + Duration::days(n))
        }
    }?;
    Some(date.format("%Y-%m-%d").to_string())
}

/// Parameter definitions guessed from values (a SQL tried without a report): list → multi,
/// YYYY-MM-DD → date, number → number, else text.
pub fn infer_params(sql: &str, dialect: Dialect, values: &Map<String, Value>) -> Vec<Param> {
    used_params(sql, dialect)
        .into_iter()
        .map(|name| {
            let kind = match values.get(&name) {
                Some(Value::Array(_)) => "multi",
                Some(Value::Number(_)) => "number",
                Some(Value::Bool(_)) => "bool",
                Some(Value::String(s)) if s.len() == 10 && chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").is_ok() => "date",
                Some(Value::String(s)) if s.len() >= 16 && chrono::NaiveDate::parse_from_str(&s[..10], "%Y-%m-%d").is_ok() => "datetime",
                _ => "text",
            };
            Param { name, kind: kind.into(), ..Default::default() }
        })
        .collect()
}

/// Values for every parameter: given ones, else defaults.
pub fn resolve_values(params: &[Param], given: &Map<String, Value>) -> Map<String, Value> {
    params
        .iter()
        .map(|p| {
            let v = given.get(&p.name).cloned().filter(|v| !v.is_null()).unwrap_or_else(|| default_value(p));
            (p.name.clone(), v)
        })
        .collect()
}

fn is_empty(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => true,
        Some(Value::String(s)) => s.trim().is_empty(),
        Some(Value::Array(a)) => a.is_empty(),
        _ => false,
    }
}

fn plain_number(s: &str) -> bool {
    let s = s.strip_prefix('-').unwrap_or(s);
    let (int, frac) = s.split_once('.').unwrap_or((s, "0"));
    !int.is_empty()
        && int.bytes().all(|b| b.is_ascii_digit())
        && (int == "0" || !int.starts_with('0'))
        && !frac.is_empty()
        && frac.bytes().all(|b| b.is_ascii_digit())
}

fn text_of(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        x => x.to_string(),
    }
}

/// One bind value for the bridge: {t, v}.
fn bind_of(p: &Param, v: &Value) -> Result<Value, String> {
    if is_empty(Some(v)) {
        return Ok(json!({ "t": "null" }));
    }
    let s = text_of(v).trim().to_string();
    let t = match p.kind.as_str() {
        "number" => {
            if s.parse::<f64>().is_err() {
                return Err(format!("조회 변수 '{}'에 숫자를 입력하세요: {s}", label(p)));
            }
            "number"
        }
        "date" | "datetime" => {
            let ok = s.len() >= 10 && chrono::NaiveDate::parse_from_str(&s[..10], "%Y-%m-%d").is_ok();
            if !ok {
                return Err(format!("조회 변수 '{}'의 날짜 형식이 올바르지 않습니다 (YYYY-MM-DD): {s}", label(p)));
            }
            if p.kind == "date" { "date" } else { "datetime" }
        }
        "bool" => "bool",
        // Codes picked from a list: numeric when they look like plain numbers (no leading 0).
        "select" | "multi" if plain_number(&s) => "number",
        _ => "text",
    };
    Ok(json!({ "t": t, "v": s }))
}

fn label(p: &Param) -> &str {
    if p.label.is_empty() { &p.name } else { &p.label }
}

#[derive(Debug, PartialEq)]
enum Tok {
    Text(String),
    Param(String),
    Open,
    Close,
}

fn is_name_start(c: char) -> bool {
    c.is_alphabetic() || c == '_'
}

/// Splits SQL into text, `:name` parameters and `[[ ]]` markers, skipping quotes and comments.
fn tokenize(sql: &str, dialect: Dialect) -> Vec<Tok> {
    let c: Vec<char> = sql.chars().collect();
    let mut out = Vec::new();
    let mut buf = String::new();
    let mut i = 0;
    let flush = |buf: &mut String, out: &mut Vec<Tok>| {
        if !buf.is_empty() {
            out.push(Tok::Text(std::mem::take(buf)));
        }
    };
    while i < c.len() {
        let ch = c[i];
        let nx = c.get(i + 1).copied();
        // Quoted text: copied as is up to its end.
        let close = match ch {
            '\'' => Some('\''),
            '"' => Some('"'),
            '`' if dialect == Dialect::MySql => Some('`'),
            '[' if dialect == Dialect::SqlServer && nx != Some('[') => Some(']'),
            _ => None,
        };
        if let Some(end) = close {
            buf.push(ch);
            i += 1;
            while i < c.len() {
                buf.push(c[i]);
                if c[i] == end {
                    if c.get(i + 1) == Some(&end) && end != ']' {
                        buf.push(end);
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if ch == '-' && nx == Some('-') {
            while i < c.len() && c[i] != '\n' {
                buf.push(c[i]);
                i += 1;
            }
            continue;
        }
        if ch == '/' && nx == Some('*') {
            buf.push_str("/*");
            i += 2;
            while i < c.len() && !(c[i] == '*' && c.get(i + 1) == Some(&'/')) {
                buf.push(c[i]);
                i += 1;
            }
            if i < c.len() {
                buf.push_str("*/");
                i += 2;
            }
            continue;
        }
        if ch == '$' && dialect == Dialect::Postgres {
            // $tag$ ... $tag$
            let mut j = i + 1;
            while j < c.len() && (c[j].is_alphanumeric() || c[j] == '_') {
                j += 1;
            }
            if j < c.len() && c[j] == '$' {
                let tag: String = c[i..=j].iter().collect();
                let rest: String = c[j + 1..].iter().collect();
                if let Some(pos) = rest.find(&tag) {
                    let body: String = rest[..pos].to_string();
                    buf.push_str(&tag);
                    buf.push_str(&body);
                    buf.push_str(&tag);
                    i = j + 1 + body.chars().count() + tag.chars().count();
                    continue;
                }
            }
        }
        if ch == '[' && nx == Some('[') {
            flush(&mut buf, &mut out);
            out.push(Tok::Open);
            i += 2;
            continue;
        }
        if ch == ']' && nx == Some(']') {
            flush(&mut buf, &mut out);
            out.push(Tok::Close);
            i += 2;
            continue;
        }
        if ch == ':' {
            if nx == Some(':') || nx == Some('=') {
                buf.push(ch);
                buf.push(nx.unwrap());
                i += 2;
                continue;
            }
            if nx.is_some_and(is_name_start) && !(i > 0 && (c[i - 1].is_alphanumeric() || c[i - 1] == '_')) {
                let mut j = i + 1;
                while j < c.len() && (c[j].is_alphanumeric() || c[j] == '_') {
                    j += 1;
                }
                flush(&mut buf, &mut out);
                out.push(Tok::Param(c[i + 1..j].iter().collect()));
                i = j;
                continue;
            }
        }
        buf.push(ch);
        i += 1;
    }
    flush(&mut buf, &mut out);
    out
}

/// Parameter names used by `sql`, in order of first use.
pub fn used_params(sql: &str, dialect: Dialect) -> Vec<String> {
    let mut out = Vec::new();
    for t in tokenize(sql, dialect) {
        if let Tok::Param(n) = t
            && !out.contains(&n)
        {
            out.push(n);
        }
    }
    out
}

/// `sql` with `?` for each parameter and the bind values in order. An optional block
/// `[[ ... ]]` is dropped when one of its parameters is empty; a required parameter must be set.
pub fn prepare(sql: &str, dialect: Dialect, params: &[Param], values: &Map<String, Value>) -> Result<(String, Vec<Value>), String> {
    let toks = tokenize(sql, dialect);
    let find = |n: &str| params.iter().find(|p| p.name == n).or_else(|| params.iter().find(|p| p.name.eq_ignore_ascii_case(n)));
    for t in &toks {
        if let Tok::Param(n) = t
            && find(n).is_none()
        {
            return Err(format!("SQL의 :{n}은(는) 정의되지 않은 조회 변수입니다. 조회 변수에 추가하세요."));
        }
    }
    let mut out = String::new();
    let mut binds = Vec::new();
    let mut i = 0;
    while i < toks.len() {
        match &toks[i] {
            Tok::Text(s) => out.push_str(s),
            Tok::Close => return Err("[[ 없이 ]]가 있습니다.".into()),
            Tok::Param(n) => {
                let p = find(n).unwrap();
                let v = values.get(&p.name).cloned().unwrap_or(Value::Null);
                if p.required && is_empty(Some(&v)) {
                    return Err(format!("조회 변수 '{}'을(를) 입력하세요.", label(p)));
                }
                emit_param(p, &v, &mut out, &mut binds)?;
            }
            Tok::Open => {
                let start = i + 1;
                let mut j = start;
                while j < toks.len() && toks[j] != Tok::Close {
                    if toks[j] == Tok::Open {
                        return Err("[[ ]] 안에 [[ ]]를 넣을 수 없습니다.".into());
                    }
                    j += 1;
                }
                if j == toks.len() {
                    return Err("[[ 를 닫는 ]]가 없습니다.".into());
                }
                let inner = &toks[start..j];
                let skip = inner.iter().any(|t| matches!(t, Tok::Param(n) if is_empty(values.get(&find(n).unwrap().name))));
                if !skip {
                    for t in inner {
                        match t {
                            Tok::Text(s) => out.push_str(s),
                            Tok::Param(n) => {
                                let p = find(n).unwrap();
                                emit_param(p, values.get(&p.name).unwrap_or(&Value::Null), &mut out, &mut binds)?;
                            }
                            _ => {}
                        }
                    }
                }
                i = j;
            }
        }
        i += 1;
    }
    Ok((out, binds))
}

fn emit_param(p: &Param, v: &Value, out: &mut String, binds: &mut Vec<Value>) -> Result<(), String> {
    match v {
        Value::Array(list) if !list.is_empty() => {
            out.push_str(&vec!["?"; list.len()].join(", "));
            for x in list {
                binds.push(bind_of(p, x)?);
            }
        }
        _ => {
            out.push('?');
            binds.push(bind_of(p, v)?);
        }
    }
    Ok(())
}

// ---- running ----

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct DatasetResult {
    pub name: String,
    pub columns: Vec<String>,
    pub numeric: Vec<bool>,
    /// Cells: numbers for numeric columns, else strings / null.
    pub rows: Vec<Vec<Value>>,
    pub truncated: bool,
    pub error: Option<String>,
    pub exec_ms: i64,
    pub read_ms: i64,
    pub elapsed_ms: i64,
    /// Set when this is a result fetched earlier (ms since epoch of that fetch).
    pub cached_at: Option<i64>,
}

// ---- result cache ----
//
// A dataset fetched once is reused while the same connection, SQL, bind values and row limit come
// again (until the app quits). `fresh` runs skip it; datasets with `no_cache` never use it.

const CACHE_MAX_ENTRIES: usize = 100;
const CACHE_MAX_CELLS: usize = 3_000_000;

#[derive(Default)]
struct CacheInner {
    /// Oldest first.
    order: std::collections::VecDeque<String>,
    map: HashMap<String, (i64, DatasetResult)>,
    cells: usize,
}

fn cache() -> &'static Mutex<CacheInner> {
    static C: std::sync::OnceLock<Mutex<CacheInner>> = std::sync::OnceLock::new();
    C.get_or_init(Mutex::default)
}

fn cells(d: &DatasetResult) -> usize {
    d.rows.len() * d.columns.len().max(1)
}

fn cache_get(key: &str) -> Option<(i64, DatasetResult)> {
    cache().lock().unwrap().map.get(key).cloned()
}

fn cache_put(key: String, d: &DatasetResult) {
    let n = cells(d);
    if n > CACHE_MAX_CELLS / 2 {
        return;
    }
    let mut c = cache().lock().unwrap();
    if let Some((_, old)) = c.map.remove(&key) {
        c.cells -= cells(&old);
        c.order.retain(|k| k != &key);
    }
    while !c.order.is_empty() && (c.order.len() >= CACHE_MAX_ENTRIES || c.cells + n > CACHE_MAX_CELLS) {
        let k = c.order.pop_front().unwrap();
        if let Some((_, old)) = c.map.remove(&k) {
            c.cells -= cells(&old);
        }
    }
    c.cells += n;
    c.order.push_back(key.clone());
    c.map.insert(key, (now_ms(), d.clone()));
}

/// Forgets every cached result (all reports).
pub fn cache_clear() {
    *cache().lock().unwrap() = CacheInner::default();
}

/// (entries, cells) held now.
pub fn cache_size() -> (usize, usize) {
    let c = cache().lock().unwrap();
    (c.map.len(), c.cells)
}

fn to_number(v: &Value) -> Value {
    match v {
        Value::String(s) => {
            let t = s.trim();
            if let Ok(i) = t.parse::<i64>() {
                json!(i)
            } else if let Ok(f) = t.parse::<f64>() {
                if f.is_finite() { json!(f) } else { v.clone() }
            } else {
                v.clone()
            }
        }
        _ => v.clone(),
    }
}

/// The report connection of `cfg` (its own physical connection, auto-commit, saved password).
async fn ensure(db: &Db, cfg: &ConnConfig) -> Result<String, String> {
    let key = report_key(&cfg.id);
    if !db.is_open(&key) {
        db.open(&key, cfg, None, true)
            .await
            .map_err(|e| format!("'{}' 연결을 열지 못했습니다: {} (비밀번호가 저장되어 있지 않으면 이 연결을 한 번 열어 주세요)", cfg.name, e.user_message))?;
    }
    Ok(key)
}

/// Checks one prepared dataset statement: a single read, allowed on `cfg`.
pub fn check_read(db: &Db, cfg: &ConnConfig, st: &Settings, sql: &str) -> Result<(), String> {
    let stmts = guard::analyze(sql, crate::db::dialect(cfg));
    if stmts.len() != 1 {
        return Err(format!("데이터셋에는 SQL 문장 하나만 쓸 수 있습니다 (지금 {}개).", stmts.len()));
    }
    if stmts[0].risk != Risk::Read {
        return Err(format!("데이터셋은 조회 문장만 쓸 수 있습니다 — {}", stmts[0].reasons.join(" ")));
    }
    if let Some(Outcome::Blocked { reason, .. }) = db.check(cfg, st, &stmts) {
        return Err(reason);
    }
    Ok(())
}

/// Runs one dataset (or reuses its cached result unless `fresh`). Errors end up in
/// `DatasetResult::error` (the rest of the report still runs).
#[allow(clippy::too_many_arguments)]
pub async fn run_dataset(db: &Db, cfg: &ConnConfig, st: &Settings, ds: &Dataset, params: &[Param], values: &Map<String, Value>, max_rows: Option<u32>, source: &str, fresh: bool) -> DatasetResult {
    let t0 = Instant::now();
    let mut out = DatasetResult { name: ds.name.clone(), ..Default::default() };
    let mut cache_key = None;
    let r = async {
        let (sql, binds) = prepare(&ds.sql, crate::db::dialect(cfg), params, values)?;
        check_read(db, cfg, st, &sql)?;
        let max = max_rows.unwrap_or(if ds.max_rows == 0 { DEFAULT_MAX_ROWS } else { ds.max_rows }).clamp(1, MAX_ROWS_LIMIT);
        if !ds.no_cache {
            let k = format!("{}\u{1f}{}\u{1f}{}\u{1f}{}", cfg.id, sql, Value::Array(binds.clone()), max);
            if !fresh && let Some((at, hit)) = cache_get(&k) {
                return Ok(Err((at, hit)));
            }
            cache_key = Some(k);
        }
        let key = ensure(db, cfg).await?;
        let timeout = if st.query_timeout_sec == 0 { 120 } else { st.query_timeout_sec };
        let v = db.call(&key, "query", json!({ "sql": sql, "params": binds, "maxRows": max, "timeoutSec": timeout })).await.map_err(|e| e.user_message);
        let rows = v.as_ref().ok().and_then(|v| v["rows"].as_array()).map(|a| a.len() as i64).unwrap_or(0);
        db.history.add(Entry {
            conn_id: cfg.id.clone(),
            conn_name: cfg.name.clone(),
            sql: format!("/* 리포트 데이터셋 {} */ {}", ds.name, ds.sql.trim()),
            ok: v.is_ok(),
            rows,
            ms: v.as_ref().ok().and_then(|v| v["elapsedMs"].as_i64()).unwrap_or(0),
            source: source.to_string(),
            error: v.as_ref().err().cloned(),
            risk: "read".into(),
            ts: 0,
        });
        v.map(Ok)
    }
    .await;
    match r {
        Ok(Err((at, hit))) => {
            out = DatasetResult { name: ds.name.clone(), cached_at: Some(at), ..hit };
        }
        Ok(Ok(mut v)) => {
            let cols = v["columns"].take();
            let cols = cols.as_array().cloned().unwrap_or_default();
            out.columns = cols.iter().map(|c| c["name"].as_str().unwrap_or("").to_string()).collect();
            out.numeric = cols.iter().map(|c| c["numeric"].as_bool().unwrap_or(false)).collect();
            out.truncated = v["hasMore"].as_bool().unwrap_or(false);
            out.exec_ms = v["execMs"].as_i64().unwrap_or(0);
            out.read_ms = v["readMs"].as_i64().unwrap_or(0);
            if let Value::Array(rows) = v["rows"].take() {
                out.rows = rows
                    .into_iter()
                    .map(|r| match r {
                        Value::Array(cells) => cells.into_iter().enumerate().map(|(k, c)| if out.numeric.get(k) == Some(&true) { to_number(&c) } else { c }).collect(),
                        _ => vec![],
                    })
                    .collect();
            }
        }
        Err(e) => out.error = Some(e),
    }
    if out.cached_at.is_none() {
        out.elapsed_ms = t0.elapsed().as_millis() as i64;
        if out.error.is_none()
            && let Some(k) = cache_key
        {
            cache_put(k, &out);
        }
    }
    out
}

/// Choices of select / multi parameters that have `options_sql`.
pub async fn param_options(db: &Db, cfg: &ConnConfig, st: &Settings, params: &[Param], source: &str) -> BTreeMap<String, Result<Vec<ParamOption>, String>> {
    let mut out = BTreeMap::new();
    for p in params.iter().filter(|p| matches!(p.kind.as_str(), "select" | "multi") && !p.options_sql.trim().is_empty()) {
        let ds = Dataset { name: format!("{}_options", p.name), sql: p.options_sql.clone(), max_rows: 1000, ..Default::default() };
        let r = run_dataset(db, cfg, st, &ds, params, &resolve_values(params, &Map::new()), Some(1000), source, true).await;
        let v = match r.error {
            Some(e) => Err(e),
            None => Ok(r
                .rows
                .iter()
                .map(|row| {
                    let v = row.first().map(text_of).unwrap_or_default();
                    let l = row.get(1).map(text_of).unwrap_or_else(|| v.clone());
                    ParamOption { value: v, label: l }
                })
                .collect()),
        };
        out.insert(p.name.clone(), v);
    }
    out
}

// ---- rendering ----

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RenderError {
    pub message: String,
    pub line: Option<usize>,
}

fn fmt_number(v: f64, digits: usize) -> String {
    // Half away from zero (format! alone rounds 0.5 to even).
    let m = 10f64.powi(digits.min(10) as i32);
    let v = (v * m).round() / m;
    let s = format!("{:.*}", digits, v.abs());
    let (int, frac) = s.split_once('.').map(|(a, b)| (a.to_string(), Some(b.to_string()))).unwrap_or((s.clone(), None));
    let mut g = String::new();
    for (k, ch) in int.chars().enumerate() {
        if k > 0 && (int.len() - k) % 3 == 0 {
            g.push(',');
        }
        g.push(ch);
    }
    let neg = v < 0.0 && g.chars().any(|c| c != '0' && c != ',') || (v < 0.0 && frac.as_ref().is_some_and(|f| f.chars().any(|c| c != '0')));
    format!("{}{}{}", if neg { "-" } else { "" }, g, frac.map(|f| format!(".{f}")).unwrap_or_default())
}

fn num_arg(v: &minijinja::Value) -> Option<f64> {
    if let Some(s) = v.as_str() {
        return s.trim().replace(',', "").parse().ok();
    }
    f64::try_from(v.clone()).ok()
}

/// YYYY YY MM DD HH mm ss tokens over a "YYYY-MM-DD[ T]HH:MM:SS…" value.
fn fmt_date(v: &str, fmt: &str) -> String {
    let d: Vec<char> = v.chars().collect();
    if d.len() < 10 || d[4] != '-' || d[7] != '-' {
        return v.to_string();
    }
    let part = |a: usize, b: usize| -> String { d.get(a..b).map(|x| x.iter().collect()).unwrap_or_else(|| "00".into()) };
    fmt.replace("YYYY", &part(0, 4))
        .replace("YY", &part(2, 4))
        .replace("MM", &part(5, 7))
        .replace("DD", &part(8, 10))
        .replace("HH", &part(11, 13))
        .replace("mm", &part(14, 16))
        .replace("ss", &part(17, 19))
}

fn env() -> minijinja::Environment<'static> {
    use minijinja::value::Value as V;
    let mut e = minijinja::Environment::new();
    e.set_auto_escape_callback(|_| minijinja::AutoEscape::Html);
    // Templates may come from an AI or another person: bound the work a render can do.
    e.set_fuel(Some(5_000_000));
    e.add_filter("number", |v: V, digits: Option<usize>| -> String { num_arg(&v).map(|x| fmt_number(x, digits.unwrap_or(0))).unwrap_or_else(|| if v.is_none() || v.is_undefined() { String::new() } else { v.to_string() }) });
    e.add_filter("pct", |v: V, digits: Option<usize>| -> String { num_arg(&v).map(|x| format!("{}%", fmt_number(x * 100.0, digits.unwrap_or(1)))).unwrap_or_default() });
    e.add_filter("date", |v: V, fmt: Option<String>| -> String {
        if v.is_none() || v.is_undefined() {
            return String::new();
        }
        fmt_date(&v.to_string(), fmt.as_deref().unwrap_or("YYYY-MM-DD"))
    });
    // DB NULLs print as nothing (not "None").
    e.set_formatter(|out, state, v| {
        if v.is_none() {
            return Ok(());
        }
        minijinja::escape_formatter(out, state, v)
    });
    // default() also replaces NULL (Jinja2 does only for undefined unless boolean=true).
    e.add_filter("default", |v: V, fallback: Option<V>, boolean: Option<bool>| -> V {
        let empty = v.is_undefined() || v.is_none() || (boolean == Some(true) && !v.is_true());
        if empty { fallback.unwrap_or_else(|| V::from("")) } else { v }
    });
    e.add_filter("d", |v: V, fallback: Option<V>| -> V { if v.is_undefined() || v.is_none() { fallback.unwrap_or_else(|| V::from("")) } else { v } });
    // Jinja2's sum(attribute=…) (minijinja's own takes no attribute); text numbers count too.
    e.add_filter("sum", |v: V, kwargs: minijinja::value::Kwargs| -> Result<V, minijinja::Error> {
        let attr: Option<String> = kwargs.get("attribute")?;
        kwargs.assert_all_used()?;
        let (mut int, mut float, mut is_float) = (0i64, 0f64, false);
        for item in v.try_iter()? {
            let x = match &attr {
                Some(a) => a.split('.').try_fold(item, |acc, k| acc.get_attr(k).or_else(|_| acc.get_item(&V::from(k))))?,
                None => item,
            };
            if x.is_none() || x.is_undefined() {
                continue;
            }
            match i64::try_from(x.clone()) {
                Ok(n) if !is_float && x.as_str().is_none() => int += n,
                _ => {
                    if let Some(f) = num_arg(&x) {
                        is_float = true;
                        float += f;
                    }
                }
            }
        }
        Ok(if is_float { V::from(float + int as f64) } else { V::from(int) })
    });
    e.add_function("now",|fmt: Option<String>| -> String { chrono::Local::now().format(&fmt.unwrap_or_else(|| "%Y-%m-%d %H:%M".into())).to_string() });
    e
}

/// Rows as objects (column → value) for the template.
fn rows_as_objects(d: &DatasetResult) -> Vec<Value> {
    d.rows
        .iter()
        .map(|r| {
            let mut m = Map::new();
            for (k, c) in d.columns.iter().enumerate() {
                m.insert(c.clone(), r.get(k).cloned().unwrap_or(Value::Null));
            }
            Value::Object(m)
        })
        .collect()
}

pub fn context(r: &Report, data: &[DatasetResult], values: &Map<String, Value>) -> Value {
    let mut ds = Map::new();
    for d in data {
        let rows = rows_as_objects(d);
        ds.insert(
            d.name.clone(),
            json!({ "rows": rows, "first": rows.first().cloned().unwrap_or(json!({})), "columns": d.columns, "count": d.rows.len(), "truncated": d.truncated, "error": d.error }),
        );
    }
    let mut ctx = ds.clone();
    ctx.insert("ds".into(), Value::Object(ds));
    ctx.insert("params".into(), Value::Object(values.clone()));
    ctx.insert("report".into(), json!({ "name": r.name, "description": r.description }));
    Value::Object(ctx)
}

/// Renders the template. Removes `<meta>` / `<base>` (a refresh could send data away).
pub fn render(r: &Report, data: &[DatasetResult], values: &Map<String, Value>) -> Result<String, RenderError> {
    let e = env();
    let tmpl = e.template_from_str(&r.template).map_err(render_err)?;
    let html = tmpl.render(minijinja::Value::from_serialize(context(r, data, values))).map_err(render_err)?;
    Ok(strip_unsafe(&html))
}

/// Template syntax check only.
pub fn check_template(t: &str) -> Result<(), RenderError> {
    env().template_from_str(t).map(|_| ()).map_err(render_err)
}

fn render_err(e: minijinja::Error) -> RenderError {
    let mut msg = e.to_string();
    let mut src = std::error::Error::source(&e);
    while let Some(s) = src {
        msg.push_str(&format!(" ({s})"));
        src = s.source();
    }
    RenderError { message: msg, line: e.line() }
}

fn strip_unsafe(html: &str) -> String {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r"(?i)<\s*(meta|base)\b[^>]*>").unwrap());
    re.replace_all(html, "<!-- removed -->").into_owned()
}

/// Datasets the template's components (`data-ds`) use, and problems with their references.
pub fn components(html: &str, data: &[DatasetResult]) -> (Vec<String>, Vec<String>) {
    static TAG: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static ATTR: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let tag = TAG.get_or_init(|| regex::Regex::new(r#"<[a-zA-Z][^>]*\bdata-(chart|table|value|filter|chips|search)\b[^>]*>"#).unwrap());
    let attr = ATTR.get_or_init(|| regex::Regex::new(r#"data-([a-z]+)\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'>]+))"#).unwrap());
    let mut used = Vec::new();
    let mut warn = Vec::new();
    for m in tag.find_iter(html) {
        let a: HashMap<String, String> = attr
            .captures_iter(m.as_str())
            .map(|c| (c[1].to_string(), c.get(2).or(c.get(3)).or(c.get(4)).map(|x| x.as_str().to_string()).unwrap_or_default()))
            .collect();
        let t = m.as_str();
        let what = if t.contains("data-chart") {
            "차트"
        } else if t.contains("data-table") {
            "표"
        } else if t.contains("data-value") {
            "숫자"
        } else if t.contains("data-search") {
            "검색"
        } else {
            "필터"
        };
        let Some(name) = a.get("ds") else {
            warn.push(format!("{what}에 data-ds(데이터셋 이름)가 없습니다."));
            continue;
        };
        let Some(d) = data.iter().find(|d| &d.name == name) else {
            warn.push(format!("{what}의 data-ds=\"{name}\" 데이터셋이 없습니다."));
            continue;
        };
        if !used.contains(name) {
            used.push(name.clone());
        }
        if d.error.is_some() {
            continue;
        }
        // data-value is the function (sum, count …), not a column, on a number component.
        let number = what == "숫자";
        for key in ["x", "y", "cols", "total", "group", "label", "value", "series", "col", "filter", "chips", "by", "drill"] {
            if number && key == "value" {
                continue;
            }
            if let Some(list) = a.get(key) {
                for col in list.split(',').map(|c| c.trim().split(':').next().unwrap_or("").trim()).filter(|c| !c.is_empty()) {
                    // Grouped components (data-agg) also show the "건수" column they make.
                    if !d.columns.iter().any(|c| c == col) && col != "건수" {
                        warn.push(format!("{what}(data-ds=\"{name}\")의 data-{key} 컬럼 '{col}'이(가) 결과에 없습니다 (컬럼: {}).", d.columns.join(", ")));
                    }
                }
            }
        }
    }
    (used, warn)
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RunOutput {
    pub html: String,
    pub error: Option<RenderError>,
    pub datasets: Vec<DatasetResult>,
    /// Datasets the charts / tables use (embedded in the page for the runtime).
    pub used: Vec<String>,
    pub warnings: Vec<String>,
    pub values: Map<String, Value>,
    pub render_ms: i64,
    pub elapsed_ms: i64,
}

/// Connection of a dataset: its own, else the report's.
pub fn conn_of<'a>(r: &'a Report, ds: &'a Dataset) -> &'a str {
    if ds.conn_id.is_empty() { &r.conn_id } else { &ds.conn_id }
}

/// Runs the datasets (all, or `only`) and renders. `lookup` resolves a connection id (the MCP
/// side refuses connections hidden from the agent).
#[allow(clippy::too_many_arguments)]
pub async fn run(
    db: &Db,
    st: &Settings,
    r: &Report,
    given: &Map<String, Value>,
    only: Option<&[String]>,
    max_rows: Option<u32>,
    source: &str,
    fresh: bool,
    lookup: impl Fn(&str) -> Result<ConnConfig, String>,
) -> RunOutput {
    let t0 = Instant::now();
    let values = resolve_values(&r.params, given);
    let mut out = RunOutput { values: values.clone(), ..Default::default() };
    for ds in &r.datasets {
        if only.is_some_and(|o| !o.contains(&ds.name)) {
            continue;
        }
        let res = match lookup(conn_of(r, ds)) {
            Ok(cfg) => run_dataset(db, &cfg, st, ds, &r.params, &values, max_rows, source, fresh).await,
            Err(e) => DatasetResult { name: ds.name.clone(), error: Some(e), ..Default::default() },
        };
        if let Some(e) = &res.error {
            out.warnings.push(format!("데이터셋 {}: {e}", ds.name));
        }
        out.datasets.push(res);
    }
    let r0 = Instant::now();
    match render(r, &out.datasets, &values) {
        Ok(html) => {
            let (used, warn) = components(&html, &out.datasets);
            out.used = used;
            out.warnings.extend(warn);
            out.html = html;
        }
        Err(e) => out.error = Some(e),
    }
    out.render_ms = r0.elapsed().as_millis() as i64;
    out.elapsed_ms = t0.elapsed().as_millis() as i64;
    out
}

/// Renders with datasets already fetched (the editor's live preview while the template changes).
pub fn rerender(r: &Report, data: &[DatasetResult], values: &Map<String, Value>) -> RunOutput {
    let t0 = Instant::now();
    let values = resolve_values(&r.params, values);
    let mut out = RunOutput { values: values.clone(), ..Default::default() };
    for d in data.iter().filter(|d| d.error.is_some()) {
        out.warnings.push(format!("데이터셋 {}: {}", d.name, d.error.clone().unwrap_or_default()));
    }
    match render(r, data, &values) {
        Ok(html) => {
            let (used, warn) = components(&html, data);
            out.used = used;
            out.warnings.extend(warn);
            out.html = html;
        }
        Err(e) => out.error = Some(e),
    }
    out.render_ms = t0.elapsed().as_millis() as i64;
    out.elapsed_ms = out.render_ms;
    out
}

/// Problems found without running anything (names, SQL parameters, template syntax).
pub fn lint(r: &Report, dialect_of: impl Fn(&str) -> Dialect) -> Vec<String> {
    let mut out = Vec::new();
    if let Err(e) = check_template(&r.template) {
        out.push(format!("템플릿 오류{}: {}", e.line.map(|l| format!(" ({l}행)")).unwrap_or_default(), e.message));
    }
    for d in &r.datasets {
        if d.sql.trim().is_empty() {
            out.push(format!("데이터셋 {}: SQL이 비어 있습니다.", d.name));
            continue;
        }
        let dialect = dialect_of(conn_of(r, d));
        for n in used_params(&d.sql, dialect) {
            if !r.params.iter().any(|p| p.name.eq_ignore_ascii_case(&n)) {
                out.push(format!("데이터셋 {}: :{n}은(는) 정의되지 않은 조회 변수입니다.", d.name));
            }
        }
    }
    out
}

// ---- export ----

fn xml_escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            c if (c as u32) < 0x20 && c != '\t' && c != '\n' && c != '\r' => {}
            c => o.push(c),
        }
    }
    o
}

fn col_name(mut n: usize) -> String {
    let mut s = String::new();
    n += 1;
    while n > 0 {
        let r = (n - 1) % 26;
        s.insert(0, (b'A' + r as u8) as char);
        n = (n - 1) / 26;
    }
    s
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Sheet {
    pub name: String,
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Value>>,
}

/// A minimal .xlsx: one sheet per dataset, numbers as numbers, text inline, header bold.
pub fn write_xlsx(path: &Path, sheets: &[Sheet]) -> Result<(), AppError> {
    use std::io::Write;
    use zip::write::SimpleFileOptions;
    let fail = |e: &dyn std::fmt::Display| AppError::new("엑셀 파일을 쓰지 못했습니다.", e.to_string());
    let f = std::fs::File::create(path).map_err(|e| fail(&e))?;
    let mut z = zip::ZipWriter::new(f);
    let o = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    let mut names: Vec<String> = Vec::new();
    for s in sheets {
        // Sheet names: max 31 chars, none of []:*?/\ , unique.
        let mut n: String = s.name.chars().filter(|c| !"[]:*?/\\".contains(*c)).take(31).collect();
        if n.is_empty() {
            n = format!("Sheet{}", names.len() + 1);
        }
        let base = n.clone();
        let mut k = 2;
        while names.contains(&n) {
            n = format!("{}{}", base.chars().take(28).collect::<String>(), k);
            k += 1;
        }
        names.push(n);
    }
    let sheets_xml: String = names.iter().enumerate().map(|(i, n)| format!(r#"<sheet name="{}" sheetId="{}" r:id="rId{}"/>"#, xml_escape(n), i + 1, i + 1)).collect();
    let rels: String = (0..names.len())
        .map(|i| format!(r#"<Relationship Id="rId{}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet{}.xml"/>"#, i + 1, i + 1))
        .collect();
    let overrides: String = (0..names.len())
        .map(|i| format!(r#"<Override PartName="/xl/worksheets/sheet{}.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>"#, i + 1))
        .collect();
    let n = names.len() + 1;
    let files: Vec<(String, String)> = vec![
        (
            "[Content_Types].xml".into(),
            format!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/>{overrides}</Types>"#
            ),
        ),
        (
            "_rels/.rels".into(),
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#.into(),
        ),
        (
            "xl/workbook.xml".into(),
            format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets>{sheets_xml}</sheets></workbook>"#),
        ),
        (
            "xl/_rels/workbook.xml.rels".into(),
            format!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{rels}<Relationship Id="rId{n}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/></Relationships>"#
            ),
        ),
        (
            "xl/styles.xml".into(),
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><fonts count="2"><font><sz val="11"/><name val="Calibri"/></font><font><b/><sz val="11"/><name val="Calibri"/></font></fonts><fills count="2"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill></fills><borders count="1"><border><left/><right/><top/><bottom/><diagonal/></border></borders><cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs><cellXfs count="2"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/><xf numFmtId="0" fontId="1" fillId="0" borderId="0" xfId="0" applyFont="1"/></cellXfs></styleSheet>"#.into(),
        ),
    ];
    for (name, body) in files {
        z.start_file(name, o).map_err(|e| fail(&e))?;
        z.write_all(body.as_bytes()).map_err(|e| fail(&e))?;
    }
    for (i, s) in sheets.iter().enumerate() {
        let mut x = String::from(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>"#);
        let cell = |r: usize, c: usize, v: &Value, bold: bool| -> String {
            let at = format!("{}{}", col_name(c), r + 1);
            let st = if bold { r#" s="1""# } else { "" };
            match v {
                Value::Null => String::new(),
                Value::Number(n) => format!(r#"<c r="{at}"{st}><v>{n}</v></c>"#),
                Value::Bool(b) => format!(r#"<c r="{at}" t="b"{st}><v>{}</v></c>"#, u8::from(*b)),
                Value::String(t) => format!(r#"<c r="{at}" t="inlineStr"{st}><is><t xml:space="preserve">{}</t></is></c>"#, xml_escape(t)),
                other => format!(r#"<c r="{at}" t="inlineStr"{st}><is><t>{}</t></is></c>"#, xml_escape(&other.to_string())),
            }
        };
        x.push_str(r#"<row r="1">"#);
        for (c, h) in s.columns.iter().enumerate() {
            x.push_str(&cell(0, c, &json!(h), true));
        }
        x.push_str("</row>");
        for (r, row) in s.rows.iter().enumerate() {
            x.push_str(&format!(r#"<row r="{}">"#, r + 2));
            for (c, v) in row.iter().enumerate() {
                x.push_str(&cell(r + 1, c, v, false));
            }
            x.push_str("</row>");
        }
        x.push_str("</sheetData></worksheet>");
        z.start_file(format!("xl/worksheets/sheet{}.xml", i + 1), o).map_err(|e| fail(&e))?;
        z.write_all(x.as_bytes()).map_err(|e| fail(&e))?;
    }
    z.finish().map_err(|e| fail(&e))?;
    Ok(())
}

/// Opens a file with the system's default program (the browser, for an .html report).
pub fn open_external(path: &Path) -> Result<(), AppError> {
    let fail = |e: std::io::Error| AppError::new("브라우저를 열지 못했습니다.", e);
    #[cfg(target_os = "macos")]
    std::process::Command::new("open").arg(path).spawn().map_err(fail)?;
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        std::process::Command::new("cmd").args(["/C", "start", ""]).arg(path).creation_flags(0x0800_0000).spawn().map_err(fail)?;
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    std::process::Command::new("xdg-open").arg(path).spawn().map_err(fail)?;
    Ok(())
}


impl crate::tree::FolderItems for ReportStore {
    fn dir(&self) -> &Path {
        ReportStore::dir(self)
    }
    fn items(&self) -> Vec<(String, String)> {
        self.list().into_iter().map(|x| (x.id, x.folder)).collect()
    }
    fn set_folder(&self, id: &str, folder: &str) -> Result<(), AppError> {
        let p = self.path(id)?;
        let _g = self.lock.lock().unwrap();
        let mut x: Report = serde_json::from_str(&std::fs::read_to_string(&p).map_err(|e| AppError::new("파일을 읽지 못했습니다.", e))?)
            .map_err(|e| AppError::new("파일 형식이 올바르지 않습니다.", e))?;
        x.folder = norm_folder(folder);
        let text = serde_json::to_string_pretty(&x).map_err(|e| AppError::new("저장하지 못했습니다.", e))?;
        let tmp = p.with_extension("tmp");
        std::fs::write(&tmp, text).and_then(|_| std::fs::rename(&tmp, &p)).map_err(|e| AppError::new("파일을 쓰지 못했습니다.", e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn used_ds() -> DatasetResult {
        DatasetResult { name: "월별".into(), columns: vec!["월".into(), "금액".into()], numeric: vec![false, true], ..Default::default() }
    }

    fn p(name: &str, kind: &str) -> Param {
        Param { name: name.into(), kind: kind.into(), ..Default::default() }
    }

    fn vals(v: Value) -> Map<String, Value> {
        v.as_object().cloned().unwrap()
    }

    #[test]
    fn binds_named_parameters() {
        let params = vec![p("from", "date"), p("dept", "text"), p("ids", "multi"), p("부서", "select")];
        let sql = "SELECT * FROM t WHERE d >= :from AND x = ':from' -- :from\n AND id IN (:ids) AND y::text = :부서";
        let (q, b) = prepare(sql, Dialect::Postgres, &params, &vals(json!({ "from": "2024-01-01", "ids": ["1", "02", "3"], "부서": "10" }))).unwrap();
        assert_eq!(q, "SELECT * FROM t WHERE d >= ? AND x = ':from' -- :from\n AND id IN (?, ?, ?) AND y::text = ?");
        assert_eq!(b, vec![json!({"t":"date","v":"2024-01-01"}), json!({"t":"number","v":"1"}), json!({"t":"text","v":"02"}), json!({"t":"number","v":"3"}), json!({"t":"number","v":"10"})]);
    }

    #[test]
    fn optional_blocks() {
        let params = vec![p("dept", "text"), p("q", "text")];
        let sql = "SELECT 1 FROM t WHERE 1=1 [[ AND dept = :dept ]] [[AND name LIKE :q]]";
        let (q, b) = prepare(sql, Dialect::MySql, &params, &vals(json!({ "dept": "A" }))).unwrap();
        assert_eq!(q, "SELECT 1 FROM t WHERE 1=1  AND dept = ?  ");
        assert_eq!(b.len(), 1);
        assert!(prepare("SELECT :nope", Dialect::MySql, &params, &Map::new()).unwrap_err().contains(":nope"));
        let mut req = p("dept", "text");
        req.required = true;
        assert!(prepare("SELECT :dept", Dialect::MySql, &[req], &Map::new()).is_err());
        // SQL Server [identifier] is not a block; Oracle :1-style and times in quotes are left alone.
        let (q, _) = prepare("SELECT [a b] FROM t WHERE c = '12:30'", Dialect::SqlServer, &params, &Map::new()).unwrap();
        assert_eq!(q, "SELECT [a b] FROM t WHERE c = '12:30'");
    }

    #[test]
    fn defaults_and_numbers() {
        assert!(relative_date("today").is_some());
        assert_eq!(relative_date("today+0"), relative_date("today"));
        assert!(relative_date("month_start").unwrap().ends_with("-01"));
        assert_eq!(fmt_number(1234567.891, 0), "1,234,568");
        assert_eq!(fmt_number(-1234.5, 1), "-1,234.5");
        assert_eq!(fmt_number(999.0, 0), "999");
        assert_eq!(fmt_date("2024-03-05 13:04:00.0", "YYYY.MM.DD HH:mm"), "2024.03.05 13:04");
        assert_eq!(fmt_date("2024-03-05", "YY.MM.DD"), "24.03.05");
        assert!(plain_number("10") && plain_number("-1.5") && !plain_number("007") && !plain_number("1e5"));
    }

    #[test]
    fn renders_template() {
        let r = Report {
            name: "매출".into(),
            template: "<h1>{{ report.name }}</h1>{% for x in 월별.rows %}<p>{{ x.월 }}={{ x.금액 | number }}</p>{% endfor %}{{ 월별.rows | sum(attribute='금액') | number }} {{ '<b>' }}<meta http-equiv=refresh content=0>".into(),
            ..Default::default()
        };
        let d = DatasetResult { name: "월별".into(), columns: vec!["월".into(), "금액".into()], numeric: vec![false, true], rows: vec![vec![json!("1월"), json!(1500)], vec![json!("2월"), json!(2500.5)]], ..Default::default() };
        let html = render(&r, std::slice::from_ref(&d), &Map::new()).unwrap();
        assert!(html.contains("<p>1월=1,500</p>"), "{html}");
        assert!(html.contains("4,001"), "{html}");
        assert!(html.contains("&lt;b&gt;"), "{html}");
        assert!(!html.to_lowercase().contains("<meta"), "{html}");
        let (used, warn) = components(r#"<div data-chart="bar" data-ds="월별" data-x="월" data-y="금액,없음"></div><div data-table data-ds="nope"></div>"#, &[d]);
        assert_eq!(used, vec!["월별"]);
        assert_eq!(warn.len(), 2, "{warn:?}");
        let (used, warn) = components(r#"<select data-filter="월" data-ds="월별"></select><b data-value="sum" data-ds="월별" data-col="금액"></b><div data-chips="없음" data-ds="월별"></div>"#, std::slice::from_ref(&used_ds()));
        assert_eq!(used, vec!["월별"]);
        assert_eq!(warn.len(), 1, "{warn:?}");
        let (used, warn) = components("<div data-chart='line' data-ds='월별' data-x=월 data-y='없음'></div>", std::slice::from_ref(&used_ds()));
        assert_eq!(used, vec!["월별"]);
        assert_eq!(warn.len(), 1, "{warn:?}");
        let bad = Report { template: "{% for x in %}".into(), ..Default::default() };
        assert!(render(&bad, &[], &Map::new()).unwrap_err().line.is_some());
        // Endless work is cut off.
        let slow = Report { template: "{% for a in range(100000) %}{% for b in range(100000) %}x{% endfor %}{% endfor %}".into(), ..Default::default() };
        assert!(render(&slow, &[], &Map::new()).is_err());
    }

    #[test]
    fn guide_filters_exist() {
        let d = DatasetResult {
            name: "t".into(),
            columns: vec!["g".into(), "v".into(), "d".into()],
            numeric: vec![false, true, false],
            rows: vec![vec![json!("A"), json!(2), json!("2024-03-05 10:20:30")], vec![json!("B"), json!(1), Value::Null], vec![json!("A"), json!(0.1234), Value::Null]],
            ..Default::default()
        };
        let t = r#"{% for g in t.rows|groupby('g') %}[{{ g.grouper }}:{{ g.list|length }}]{% endfor %}
{{ t.rows|sort(attribute='v', reverse=true)|map(attribute='g')|join(',') }}
{{ t.rows|selectattr('g','eq','A')|list|length }} {{ t.first.d|date('YYYY.MM.DD') }} {{ t.rows[1].d|default('-') }}
{{ (t.rows|last).v|round(2) }} {{ t.rows[2].v|pct }} {{ t.rows|tojson|length > 10 }} {{ ds.t.count }} {{ ds['t'].columns|first }} {{ now('%Y')|length }}"#;
        let r = Report { template: t.into(), ..Default::default() };
        let out = render(&r, &[d], &Map::new()).unwrap();
        assert!(out.contains("[A:2][B:1]"), "{out}");
        assert!(out.contains("A,B,A"), "{out}");
        assert!(out.contains("2 2024.03.05 -"), "{out}");
        assert!(out.contains("0.12 12.3% True 3 g 4"), "{out}");
    }

    #[test]
    fn result_cache() {
        cache_clear();
        let d = DatasetResult { name: "a".into(), columns: vec!["x".into()], rows: vec![vec![json!(1)]; 10], ..Default::default() };
        cache_put("k1".into(), &d);
        cache_put("k1".into(), &d);
        assert_eq!(cache_size(), (1, 10));
        assert_eq!(cache_get("k1").unwrap().1.rows.len(), 10);
        assert!(cache_get("k2").is_none());
        for i in 0..(CACHE_MAX_ENTRIES + 5) {
            cache_put(format!("n{i}"), &d);
        }
        assert_eq!(cache_size().0, CACHE_MAX_ENTRIES);
        assert!(cache_get("k1").is_none(), "oldest evicted first");
        let huge = DatasetResult { columns: vec!["x".into()], rows: vec![vec![json!(1)]; CACHE_MAX_CELLS], ..Default::default() };
        cache_put("huge".into(), &huge);
        assert!(cache_get("huge").is_none(), "too big to keep");
        cache_clear();
        assert_eq!(cache_size(), (0, 0));
    }

    #[test]
    fn store_versions() {
        let dir = std::env::temp_dir().join(format!("sqltree-reports-{}", new_id()));
        let s = ReportStore::new(&dir);
        assert!(s.save(Report { name: " ".into(), ..Default::default() }, "ui").is_err());
        assert!(s.save(Report { name: "a".into(), datasets: vec![Dataset { name: "ds".into(), ..Default::default() }], ..Default::default() }, "ui").is_err());
        let r = s.save(Report { name: "매출 리포트".into(), folder: " 영업 / 월간 ".into(), ..Default::default() }, "ui").unwrap();
        assert_eq!(r.folder, "영업/월간");
        let r2 = s.save(Report { template: "v2".into(), ..r.clone() }, "mcp:claude").unwrap();
        assert_eq!(s.list().len(), 1);
        assert_eq!(s.find("매출 리포트").unwrap().template, "v2");
        let v = s.versions(&r.id).unwrap();
        assert_eq!(v.len(), 1);
        assert_eq!(s.version(&r.id, v[0].ts).unwrap().template, "");
        s.delete(&r2.id).unwrap();
        assert!(s.list().is_empty());
        assert_eq!(s.deleted().len(), 1);
        assert!(s.get("../x").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn xlsx_file() {
        let dir = std::env::temp_dir().join(format!("sqltree-xlsx-{}", new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("a.xlsx");
        write_xlsx(&p, &[Sheet { name: "월별/매출".into(), columns: vec!["월".into(), "금액".into()], rows: vec![vec![json!("1월"), json!(1500)], vec![json!("<&>"), Value::Null]] }]).unwrap();
        let mut z = zip::ZipArchive::new(std::fs::File::open(&p).unwrap()).unwrap();
        let mut s = String::new();
        std::io::Read::read_to_string(&mut z.by_name("xl/worksheets/sheet1.xml").unwrap(), &mut s).unwrap();
        assert!(s.contains("<v>1500</v>") && s.contains("&lt;&amp;&gt;"), "{s}");
        assert_eq!(col_name(0), "A");
        assert_eq!(col_name(27), "AB");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
