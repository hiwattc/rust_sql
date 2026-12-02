//! MCP server for AI agents (Claude Code etc.): Streamable HTTP on 127.0.0.1, off by default.
//!
//! Security model:
//! - Loopback only, `Authorization: Bearer <token>` on every request, browser `Origin`s refused.
//!   The token is a random 256-bit value in `<config>/mcp-token` (owner-only on Unix).
//! - The agent never sees passwords: it names a saved connection, sqltree logs in. Connections
//!   with "AI 사용 허용" off are invisible to it.
//! - Every statement goes through the same danger guard as the editor. SELECTs run directly
//!   (setting), anything that changes data needs the user's approval in the app window, and
//!   DANGER statements on production connections are refused (setting).
//! - Agent statements run on their own physical connection (auto-commit), never inside the
//!   user's open transaction, and are written to the query history with source "mcp".

use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation, InitializeResult, ListToolsResult,
    PaginatedRequestParams, ServerCapabilities, Tool, ToolAnnotations,
};
use rmcp::service::RequestContext;
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::{StreamableHttpServerConfig, StreamableHttpService};
use rmcp::{ErrorData as McpError, RoleServer, ServerHandler};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use crate::db::{Db, Outcome, agent_key};
use crate::error::AppError;
use crate::guard::{self, Risk};
use crate::history::now_ms;
use crate::report::{self, Report, ReportStore};
use crate::store::{ConnConfig, Store};

/// Longest a call waits for the user (approval dialog).
const CALL_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const RESULT_MAX: usize = 400 * 1024;

pub const TOOLS: [&str; 18] = [
    "list_connections",
    "list_schemas",
    "list_tables",
    "describe_table",
    "run_query",
    "explain_query",
    "db_monitor",
    "open_in_editor",
    "get_editor",
    "get_result",
    "query_history",
    "report_guide",
    "list_reports",
    "get_report",
    "save_report",
    "test_dataset",
    "render_report",
    "open_report",
];

/// What the window answers for a UI call.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Reply {
    pub ok: bool,
    pub text: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct UiCall {
    id: u64,
    client: String,
    tool: String,
    args: Value,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Activity {
    ts: i64,
    client: String,
    tool: String,
    connection: String,
    summary: String,
    ok: bool,
    decision: String,
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub running: bool,
    pub port: u16,
    pub url: String,
    pub error: Option<String>,
}

struct Running {
    cancel: CancellationToken,
    port: u16,
    token: String,
}

#[derive(Default)]
struct Inner {
    app: Mutex<Option<AppHandle>>,
    pending: Mutex<HashMap<u64, oneshot::Sender<Reply>>>,
    next: AtomicU64,
    running: Mutex<Option<Running>>,
}

#[derive(Clone, Default)]
pub struct McpHub(Arc<Inner>);

fn url(port: u16) -> String {
    format!("http://127.0.0.1:{port}/mcp")
}

impl McpHub {
    pub fn set_app(&self, app: AppHandle) {
        *self.0.app.lock().unwrap() = Some(app);
    }

    fn app(&self) -> Result<AppHandle, String> {
        self.0.app.lock().unwrap().clone().ok_or_else(|| "sqltree 창이 준비되지 않았습니다.".to_string())
    }

    pub fn status(&self) -> Status {
        match &*self.0.running.lock().unwrap() {
            Some(r) => Status { running: true, port: r.port, url: url(r.port), error: None },
            None => Status::default(),
        }
    }

    pub fn stop(&self) {
        if let Some(r) = self.0.running.lock().unwrap().take() {
            r.cancel.cancel();
            tracing::info!(port = r.port, "mcp server stopped");
        }
        self.0.pending.lock().unwrap().clear();
    }

    pub async fn start(&self, port: u16, token: String) -> Result<Status, AppError> {
        let same = matches!(&*self.0.running.lock().unwrap(), Some(r) if r.port == port && r.token == token);
        if same {
            return Ok(self.status());
        }
        self.stop();
        let mut tries = 0;
        let listener = loop {
            match tokio::net::TcpListener::bind(("127.0.0.1", port)).await {
                Ok(l) => break l,
                Err(e) if e.kind() == std::io::ErrorKind::AddrInUse && tries < 20 => {
                    tries += 1;
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                Err(e) => return Err(AppError::new(format!("포트 {port}을(를) 열 수 없습니다. 설정에서 포트를 바꾸세요."), e)),
            }
        };
        let cancel = CancellationToken::new();
        let config = StreamableHttpServerConfig::default().with_cancellation_token(cancel.child_token()).enforce_origin_validation();
        let hub = self.clone();
        let service = StreamableHttpService::new(move || Ok(Handler { hub: hub.clone() }), Arc::new(LocalSessionManager::default()), config);
        let saved = token.clone();
        let token = Arc::new(token);
        let stop = cancel.clone();
        tauri::async_runtime::spawn(async move {
            loop {
                let stream = tokio::select! {
                    _ = stop.cancelled() => break,
                    r = listener.accept() => match r {
                        Ok((s, _)) => s,
                        Err(e) => { tracing::warn!(error = %e, "mcp accept failed"); continue; }
                    },
                };
                let (service, token, stop) = (service.clone(), token.clone(), stop.clone());
                tauri::async_runtime::spawn(async move {
                    let svc = service_fn(move |req: http::Request<Incoming>| {
                        let mut service = service.clone();
                        let token = token.clone();
                        async move {
                            if !authorized(&req, &token) {
                                return Ok::<_, Infallible>(text_response(401, "missing or wrong bearer token"));
                            }
                            use tower_service::Service;
                            service.call(req).await
                        }
                    });
                    let conn = http1::Builder::new().serve_connection(TokioIo::new(stream), svc);
                    tokio::select! {
                        r = conn => if let Err(e) = r { tracing::debug!(error = %e, "mcp connection ended") },
                        _ = stop.cancelled() => {}
                    }
                });
            }
        });
        *self.0.running.lock().unwrap() = Some(Running { cancel, port, token: saved });
        tracing::info!(port, "mcp server listening on 127.0.0.1");
        Ok(self.status())
    }

    /// Hands a call to the window (approval, editor access) and waits for the answer.
    async fn ask(&self, client: &str, tool: &str, args: Value) -> Result<Reply, String> {
        let app = self.app()?;
        let id = self.0.next.fetch_add(1, Ordering::SeqCst) + 1;
        let (tx, rx) = oneshot::channel();
        self.0.pending.lock().unwrap().insert(id, tx);
        if let Err(e) = app.emit("mcp-call", UiCall { id, client: client.to_string(), tool: tool.to_string(), args }) {
            self.0.pending.lock().unwrap().remove(&id);
            return Err(format!("sqltree 창에 요청을 보내지 못했습니다: {e}"));
        }
        let r = tokio::time::timeout(CALL_TIMEOUT, rx).await;
        self.0.pending.lock().unwrap().remove(&id);
        match r {
            Ok(Ok(reply)) => Ok(reply),
            Ok(Err(_)) => Err("MCP 서버가 중지되어 요청이 취소되었습니다.".into()),
            Err(_) => Err("사용자가 시간 안에 응답하지 않았습니다.".into()),
        }
    }

    pub fn reply(&self, id: u64, reply: Reply) {
        if let Some(tx) = self.0.pending.lock().unwrap().remove(&id) {
            let _ = tx.send(reply);
        }
    }

    fn activity(&self, a: Activity) {
        if let Ok(app) = self.app() {
            let _ = app.emit("mcp-activity", a);
        }
    }
}

fn authorized<B>(req: &http::Request<B>, token: &str) -> bool {
    let Some(got) = req.headers().get(http::header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ")) else {
        return false;
    };
    let (a, b) = (got.trim().as_bytes(), token.as_bytes());
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn text_response(status: u16, msg: &'static str) -> http::Response<http_body_util::combinators::BoxBody<Bytes, Infallible>> {
    let mut r = http::Response::new(Full::new(Bytes::from_static(msg.as_bytes())).boxed());
    *r.status_mut() = http::StatusCode::from_u16(status).unwrap_or(http::StatusCode::UNAUTHORIZED);
    r
}

fn new_token() -> Result<String, AppError> {
    use ring::rand::SecureRandom;
    let mut b = [0u8; 32];
    ring::rand::SystemRandom::new().fill(&mut b).map_err(|_| AppError::new("토큰을 만들지 못했습니다.", "rng failed"))?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

/// The saved token, made on first use (or replaced when `renew`).
pub fn token(dir: &std::path::Path, renew: bool) -> Result<String, AppError> {
    let path = dir.join("mcp-token");
    if !renew
        && let Ok(t) = std::fs::read_to_string(&path)
        && t.trim().len() >= 32
    {
        return Ok(t.trim().to_string());
    }
    let t = new_token()?;
    use std::io::Write;
    let fail = |e: std::io::Error| AppError::new("토큰 파일을 저장하지 못했습니다.", e);
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    let mut f = o.open(&path).map_err(fail)?;
    f.write_all(t.as_bytes()).map_err(fail)?;
    Ok(t)
}

fn obj(v: Value) -> Arc<serde_json::Map<String, Value>> {
    match v {
        Value::Object(m) => Arc::new(m),
        _ => Arc::new(serde_json::Map::new()),
    }
}

pub fn tools() -> Vec<Tool> {
    let conn = json!({ "type": "string", "description": "연결 id 또는 이름 (list_connections 결과의 id 권장)" });
    let reason = json!({ "type": "string", "description": "이 작업을 하는 이유 (사용자가 승인할 때 보임)" });
    let ro = |t: Tool| t.with_annotations(ToolAnnotations::new().read_only(true));
    vec![
        ro(Tool::new(
            "list_connections",
            "sqltree에 저장된 DB 연결 목록: id, 이름, 종류(mysql/mariadb/postgresql/mssql/oracle/tibero), 환경(local/dev/qa/prd), 호스트, DB, 계정, 읽기 전용 여부, 사용자가 앱에서 열어 둔 연결인지. 비밀번호는 없음.",
            obj(json!({ "type": "object", "properties": { "query": { "type": "string", "description": "이름·호스트·DB 검색어 (선택)" } } })),
        )),
        ro(Tool::new(
            "list_schemas",
            "연결의 스키마(MySQL/MariaDB는 데이터베이스) 목록.",
            obj(json!({ "type": "object", "required": ["connection"], "properties": { "connection": conn } })),
        )),
        ro(Tool::new(
            "list_tables",
            "스키마의 테이블·뷰 목록(이름, 종류, 주석). schema를 비우면 연결의 기본 스키마/DB.",
            obj(json!({ "type": "object", "required": ["connection"], "properties": {
                "connection": conn,
                "schema": { "type": "string", "description": "스키마 또는 DB 이름 (선택)" },
                "filter": { "type": "string", "description": "이름에 포함된 글자 (선택, 대소문자 무시)" }
            } })),
        )),
        ro(Tool::new(
            "describe_table",
            "테이블의 컬럼(이름, 타입, 크기, NULL 허용, 기본값, 주석, PK)과 인덱스, 그리고 CREATE 문(ddl=true일 때).",
            obj(json!({ "type": "object", "required": ["connection", "table"], "properties": {
                "connection": conn,
                "schema": { "type": "string", "description": "스키마 또는 DB 이름 (선택)" },
                "table": { "type": "string" },
                "ddl": { "type": "boolean", "description": "CREATE 문도 함께 (기본 false)" }
            } })),
        )),
        Tool::new(
            "run_query",
            "SQL을 실행하고 결과를 돌려줌. 여러 문장은 ;로 구분(PL/SQL 블록은 / 줄로 끝냄). 조회(SELECT/SHOW/EXPLAIN)는 바로 실행되고, INSERT/UPDATE/DELETE/DDL 등 변경 문장은 사용자가 sqltree 창에서 승인해야 실행됨(거부될 수 있음). DROP/TRUNCATE/WHERE 없는 UPDATE·DELETE 같은 위험 문장은 운영(prd) 연결에서는 거부되니 open_in_editor로 사용자에게 넘길 것. 에이전트 전용 연결(auto-commit)에서 실행되므로 승인된 변경은 바로 확정됨. 결과 행은 max_rows까지만 (기본 200, 최대 1000): 큰 테이블은 WHERE·LIMIT/ROWNUM/TOP·집계로 줄여서 조회할 것.",
            obj(json!({ "type": "object", "required": ["connection", "sql", "reason"], "properties": {
                "connection": conn,
                "sql": { "type": "string", "description": "실행할 SQL (연결 종류의 문법으로)" },
                "reason": reason,
                "max_rows": { "type": "integer", "minimum": 1, "maximum": 1000 }
            } })),
        ),
        Tool::new(
            "explain_query",
            "SQL 한 문장의 실행 계획과 sqltree의 자동 튜닝 진단(전체 스캔, 정렬, 인덱스 제안 등)을 돌려줌. 기본은 예상 계획(문장을 실행하지 않음, 변경 문장도 가능). analyze=true면 문장을 실제로 실행해 측정(SELECT만, Oracle/Tibero 제외). 튜닝 조언을 할 때는 이 결과와 describe_table의 인덱스를 함께 보고, 제안한 인덱스·재작성 쿼리는 open_in_editor로 사용자에게 넘길 것.",
            obj(json!({ "type": "object", "required": ["connection", "sql"], "properties": {
                "connection": conn,
                "sql": { "type": "string", "description": "실행 계획을 볼 SQL 한 문장" },
                "analyze": { "type": "boolean", "description": "실제로 실행해 측정 (기본 false, SELECT만)" },
                "reason": reason
            } })),
        ),
        ro(Tool::new(
            "db_monitor",
            "연결된 DB의 현재 세션·열린 트랜잭션·락 대기(누가 누구를 막는지)·보유 락을 조회 ('쿼리가 멈췄어', '락 걸렸나?' 같은 질문에). 컬럼 이름은 DB 종류와 관계없이 같음. 세션 종료는 하지 않음 — 필요하면 사용자에게 sqltree의 모니터(연결 우클릭 > 모니터)에서 종료하도록 안내할 것.",
            obj(json!({ "type": "object", "required": ["connection"], "properties": {
                "connection": conn,
                "section": { "type": "string", "enum": ["all", "sessions", "transactions", "waits", "locks"], "description": "기본 all" },
                "max_rows": { "type": "integer", "minimum": 1, "maximum": 500, "description": "섹션별 최대 행 (기본 100)" }
            } })),
        )),
        Tool::new(
            "open_in_editor",
            "작성한 SQL을 sqltree의 새 편집기 탭에 넣어 사용자에게 보여 줌(실행하지 않음). 사용자가 검토 후 직접 실행. 위험하거나 긴 스크립트, 운영 DB 변경은 이 도구로 넘길 것.",
            obj(json!({ "type": "object", "required": ["sql"], "properties": {
                "sql": { "type": "string" },
                "connection": { "type": "string", "description": "탭에 연결할 연결 id 또는 이름 (선택)" },
                "title": { "type": "string", "description": "탭 제목 (선택)" }
            } })),
        ),
        ro(Tool::new(
            "get_editor",
            "사용자가 지금 보고 있는 편집기 탭의 SQL 전체와 선택 영역, 탭에 연결된 연결 id를 읽음 (예: '이 쿼리 최적화해줘').",
            obj(json!({ "type": "object", "properties": {} })),
        )),
        ro(Tool::new(
            "get_result",
            "사용자 화면의 현재 결과 그리드(컬럼과 행, 최대 max_rows행)와 실행한 SQL을 읽음 (예: '이 결과 분석해줘').",
            obj(json!({ "type": "object", "properties": { "max_rows": { "type": "integer", "minimum": 1, "maximum": 1000 } } })),
        )),
        ro(Tool::new(
            "query_history",
            "최근 실행한 SQL 기록(시각, 연결, SQL, 성공 여부, 행 수, 소요 시간, 실행 주체 ui/mcp).",
            obj(json!({ "type": "object", "properties": {
                "connection": { "type": "string", "description": "연결 id 또는 이름 (선택)" },
                "query": { "type": "string", "description": "SQL에 포함된 글자 (선택)" },
                "limit": { "type": "integer", "minimum": 1, "maximum": 200 }
            } })),
        )),
        ro(Tool::new(
            "report_guide",
            "sqltree 리포트(조회 변수 + 데이터셋 SQL + Jinja2 HTML 템플릿 + 차트·표 컴포넌트) 작성 가이드. 리포트를 만들거나 고치기 전에 먼저 읽을 것.",
            obj(json!({ "type": "object", "properties": {} })),
        )),
        ro(Tool::new(
            "list_reports",
            "저장된 리포트 목록(id, 이름, 폴더, 설명, 기본 연결, 데이터셋 수, 수정 시각·수정자).",
            obj(json!({ "type": "object", "properties": { "query": { "type": "string", "description": "이름·폴더·설명 검색어 (선택)" } } })),
        )),
        ro(Tool::new(
            "get_report",
            "리포트 정의 전체: 조회 변수, 데이터셋 SQL, 템플릿, CSS.",
            obj(json!({ "type": "object", "required": ["report"], "properties": { "report": { "type": "string", "description": "리포트 id 또는 이름" } } })),
        )),
        Tool::new(
            "save_report",
            "리포트를 새로 만들거나(report 생략) 고침. 보낸 항목만 바뀜(params·datasets는 목록 전체를 교체). 저장 전 템플릿 문법·SQL(조회 문장만)·조회 변수를 검사하고, 이전 버전은 이력에 남음. 작성법은 report_guide 참고. 저장 후 render_report로 확인할 것.",
            obj(json!({ "type": "object", "properties": {
                "report": { "type": "string", "description": "고칠 리포트 id 또는 이름 (새로 만들 때는 생략)" },
                "name": { "type": "string" },
                "folder": { "type": "string", "description": "폴더 경로 (예: 영업/월간)" },
                "description": { "type": "string" },
                "connection": { "type": "string", "description": "기본 연결 id 또는 이름" },
                "params": { "type": "array", "items": { "type": "object", "properties": {
                    "name": { "type": "string" }, "label": { "type": "string" },
                    "kind": { "type": "string", "enum": ["text", "number", "date", "datetime", "select", "multi", "bool"] },
                    "default": { "type": "string" }, "required": { "type": "boolean" },
                    "options": { "type": "array", "items": { "type": "object", "properties": { "value": { "type": "string" }, "label": { "type": "string" } } } },
                    "options_sql": { "type": "string" }, "placeholder": { "type": "string" }
                }, "required": ["name"] } },
                "datasets": { "type": "array", "items": { "type": "object", "properties": {
                    "name": { "type": "string" }, "sql": { "type": "string" },
                    "connection": { "type": "string", "description": "이 데이터셋만 다른 연결로 (선택)" },
                    "max_rows": { "type": "integer", "minimum": 1, "maximum": 100000 },
                    "no_cache": { "type": "boolean", "description": "true면 캐시를 쓰지 않고 항상 새로 조회 (자주 바뀌는 데이터)" }
                }, "required": ["name", "sql"] } },
                "template": { "type": "string", "description": "HTML + Jinja2" },
                "css": { "type": "string" }
            } })),
        ),
        Tool::new(
            "test_dataset",
            "데이터셋 SQL을 조회 변수 값으로 실행해 바인드 결과·컬럼·샘플 행을 돌려줌(조회 문장만). 저장된 리포트의 데이터셋(report+dataset) 또는 직접 준 sql(+connection). 리포트에 없는 :변수는 params 값의 모양으로 종류를 추정(목록→multi, YYYY-MM-DD→date, 숫자→number, 그 밖→text).",
            obj(json!({ "type": "object", "properties": {
                "report": { "type": "string", "description": "리포트 id 또는 이름 (선택)" },
                "dataset": { "type": "string", "description": "그 리포트의 데이터셋 이름 (sql 대신)" },
                "sql": { "type": "string", "description": "시험할 SQL (:변수, [[ ]] 사용 가능)" },
                "connection": { "type": "string", "description": "sql을 실행할 연결 (report가 있으면 생략 시 그 기본 연결)" },
                "params": { "type": "object", "description": "조회 변수 값 {이름: 값} (생략하면 기본값)" },
                "max_rows": { "type": "integer", "minimum": 1, "maximum": 200, "description": "기본 20" },
                "reason": reason
            } })),
        ),
        Tool::new(
            "render_report",
            "저장된 리포트를 조회 변수 값으로 실행·렌더링해 결과를 점검: 템플릿 오류(행 번호), 경고(없는 데이터셋·컬럼), 데이터셋별 행 수·샘플, HTML 앞부분. 화면에 띄우지는 않음(open_report).",
            obj(json!({ "type": "object", "required": ["report"], "properties": {
                "report": { "type": "string", "description": "리포트 id 또는 이름" },
                "params": { "type": "object", "description": "조회 변수 값 (생략하면 기본값)" },
                "html_chars": { "type": "integer", "minimum": 0, "maximum": 50000, "description": "돌려받을 HTML 길이 (기본 4000)" },
                "fresh": { "type": "boolean", "description": "true면 캐시를 쓰지 않고 데이터셋을 새로 조회 (기본 false: 같은 조건으로 조회한 결과가 있으면 재사용, cachedAt에 표시)" },
                "reason": reason
            } })),
        ),
        Tool::new(
            "open_report",
            "sqltree 창의 리포트 화면에서 리포트를 열어 사용자에게 보여 줌. params를 주면 그 값으로 바로 조회.",
            obj(json!({ "type": "object", "required": ["report"], "properties": {
                "report": { "type": "string", "description": "리포트 id 또는 이름" },
                "params": { "type": "object", "description": "조회 변수 값 (선택)" },
                "mode": { "type": "string", "enum": ["view", "edit"], "description": "보기(기본) 또는 편집" }
            } })),
        ),
    ]
}

const INSTRUCTIONS: &str = "sqltree는 사용자의 DB 쿼리 툴입니다. DB 비밀번호는 sqltree가 갖고 있고 이 도구로만 DB에 접근합니다. \
먼저 list_connections로 연결 id와 종류(kind)를 확인하고, list_tables / describe_table로 구조를 본 뒤 그 DB 문법에 맞는 SQL을 쓰세요 \
(oracle/tibero: ROWNUM·FETCH FIRST, mssql: TOP, mysql/mariadb/postgresql: LIMIT). 조회는 바로 실행되고, 변경 문장은 사용자의 승인이 필요합니다. \
운영(env=prd) 연결에서는 특히 신중하게: 먼저 SELECT로 대상 행 수를 확인하고, 위험하거나 큰 변경은 open_in_editor로 사용자에게 넘기세요. \
쿼리 튜닝을 부탁받으면 explain_query로 실행 계획과 자동 진단을 보고, describe_table로 인덱스를 확인한 뒤 제안하세요. \
리포트(조회 화면·대시보드·인쇄용 보고서)를 만들어 달라고 하면 report_guide를 먼저 읽고, test_dataset → save_report → render_report → open_report 순서로 작업하세요.";

#[derive(Clone)]
struct Handler {
    hub: McpHub,
}

impl ServerHandler for Handler {
    fn get_info(&self) -> InitializeResult {
        let mut r = InitializeResult::new(ServerCapabilities::builder().enable_tools().build());
        r.server_info = Implementation::new("sqltree", env!("CARGO_PKG_VERSION"));
        r.instructions = Some(INSTRUCTIONS.into());
        r
    }

    async fn list_tools(&self, _request: Option<PaginatedRequestParams>, _context: RequestContext<RoleServer>) -> Result<ListToolsResult, McpError> {
        Ok(ListToolsResult::with_all_items(tools()))
    }

    async fn call_tool(&self, request: CallToolRequestParams, context: RequestContext<RoleServer>) -> Result<CallToolResponse, McpError> {
        let tool = request.name.to_string();
        if !TOOLS.contains(&tool.as_str()) {
            return Err(McpError::invalid_params(format!("unknown tool: {tool}"), None));
        }
        let client = context
            .peer
            .peer_info()
            .map(|i| format!("{} {}", i.client_info.name, i.client_info.version))
            .unwrap_or_else(|| "알 수 없는 클라이언트".into());
        let args = Value::Object(request.arguments.unwrap_or_default());
        let mut act = Activity { ts: now_ms(), client: client.clone(), tool: tool.clone(), connection: String::new(), summary: String::new(), ok: false, decision: "auto".into() };
        let r = self.dispatch(&client, &tool, &args, &mut act).await;
        act.ok = r.is_ok();
        let (ok, mut text) = match r {
            Ok(t) => (true, t),
            Err(e) => {
                if act.summary.is_empty() {
                    act.summary = e.chars().take(160).collect();
                }
                (false, e)
            }
        };
        self.hub.activity(act);
        if text.len() > RESULT_MAX {
            let mut cut = RESULT_MAX;
            while !text.is_char_boundary(cut) {
                cut -= 1;
            }
            text.truncate(cut);
            text.push_str("\n…(잘림: max_rows를 줄이거나 조건을 좁히세요)");
        }
        let body = vec![ContentBlock::text(text)];
        Ok(if ok { CallToolResult::success(body) } else { CallToolResult::error(body) }.into())
    }
}

fn s<'a>(args: &'a Value, k: &str) -> &'a str {
    args.get(k).and_then(Value::as_str).unwrap_or("")
}

impl Handler {
    fn app(&self) -> Result<AppHandle, String> {
        self.hub.app()
    }

    fn find(&self, name: &str) -> Result<ConnConfig, String> {
        let app = self.app()?;
        let store = app.state::<Store>();
        let all: Vec<ConnConfig> = store.connections().into_iter().filter(|c| c.mcp_allowed).collect();
        let n = name.trim();
        all.iter()
            .find(|c| c.id == n)
            .or_else(|| all.iter().find(|c| c.name.eq_ignore_ascii_case(n)))
            .cloned()
            .ok_or_else(|| format!("연결 '{n}'을(를) 찾을 수 없습니다(AI 사용이 허용된 연결만 보입니다). list_connections로 id를 확인하세요."))
    }

    /// Opens the agent's own connection when it is not open yet.
    async fn ensure(&self, cfg: &ConnConfig) -> Result<String, String> {
        let app = self.app()?;
        let db = app.state::<Db>();
        let key = agent_key(&cfg.id);
        if !db.is_open(&key) {
            // No saved password: try without one (some accounts have none) before giving up.
            let saved = db.secrets.get(&cfg.id);
            let pw = if saved.is_none() { Some(String::new()) } else { None };
            db.open(&key, cfg, pw, true).await.map_err(|e| {
                if saved.is_none() && !cfg.user.is_empty() && db.secrets.has_saved(&cfg.id) && !db.secrets.is_unlocked() {
                    format!(
                        "sqltree의 비밀번호 저장소가 잠겨 있어 '{}' 연결의 저장된 비밀번호를 쓸 수 없습니다. 사용자가 sqltree에서 마스터 비밀번호로 잠금을 해제해야 합니다. ({})",
                        cfg.name, e.user_message
                    )
                } else if saved.is_none() && !cfg.user.is_empty() {
                    format!(
                        "'{}' 연결의 비밀번호가 저장되어 있지 않습니다. 사용자가 sqltree에서 이 연결을 한 번 열거나 비밀번호를 저장해야 합니다. ({})",
                        cfg.name, e.user_message
                    )
                } else {
                    e.user_message
                }
            })?;
        }
        Ok(key)
    }

    /// catalog/schema arguments for metadata calls of this kind.
    fn scope(&self, cfg: &ConnConfig, schema: &str, key: &str, db: &Db) -> (String, String) {
        let schema = schema.trim();
        let mode = crate::drivers::def(&cfg.kind).map(|d| d.schema_mode).unwrap_or("schema");
        let info = db.open_list().into_iter().find(|o| o.key == key).map(|o| o.info).unwrap_or(Value::Null);
        if mode == "catalog" {
            let c = if schema.is_empty() { info["catalog"].as_str().unwrap_or(&cfg.database).to_string() } else { schema.to_string() };
            (c, String::new())
        } else {
            let mut sch = if schema.is_empty() { info["schema"].as_str().unwrap_or("").to_string() } else { schema.to_string() };
            if sch.is_empty() && matches!(cfg.kind.as_str(), "oracle" | "tibero") {
                sch = cfg.user.to_uppercase();
            }
            (String::new(), sch)
        }
    }

    async fn dispatch(&self, client: &str, tool: &str, args: &Value, act: &mut Activity) -> Result<String, String> {
        let app = self.app()?;
        match tool {
            "list_connections" => {
                let store = app.state::<Store>();
                let db = app.state::<Db>();
                let open: Vec<String> = db.open_list().into_iter().map(|o| o.key).collect();
                let q = s(args, "query").to_lowercase();
                let words: Vec<&str> = q.split_whitespace().collect();
                let list: Vec<Value> = store
                    .connections()
                    .into_iter()
                    .filter(|c| c.mcp_allowed)
                    .filter(|c| {
                        let hay = format!("{} {} {} {} {} {}", c.name, c.host, c.database, c.kind, c.env, c.folder).to_lowercase();
                        words.iter().all(|w| hay.contains(w))
                    })
                    .map(|c| {
                        json!({
                            "id": c.id, "name": c.name, "kind": c.kind, "env": c.env, "host": c.host, "port": c.port,
                            "database": c.database, "user": c.user, "readOnly": c.read_only, "folder": c.folder,
                            "openInApp": open.contains(&c.id),
                        })
                    })
                    .collect();
                act.summary = format!("{}개 연결", list.len());
                Ok(serde_json::to_string(&list).unwrap_or_default())
            }
            "list_schemas" | "list_tables" | "describe_table" => {
                let cfg = self.find(s(args, "connection"))?;
                act.connection = cfg.name.clone();
                let key = self.ensure(&cfg).await?;
                let db = app.state::<Db>();
                let (cat, sch) = self.scope(&cfg, s(args, "schema"), &key, &db);
                let meta = |op: &'static str, p: Value| {
                    let db = app.state::<Db>();
                    let key = key.clone();
                    async move { db.meta(&key, op, p).await.map_err(|e| e.user_message) }
                };
                match tool {
                    "list_schemas" => {
                        let mode = crate::drivers::def(&cfg.kind).map(|d| d.schema_mode).unwrap_or("schema");
                        let v = if mode == "catalog" { meta("meta_catalogs", json!({})).await? } else { meta("meta_schemas", json!({})).await? };
                        act.summary = format!("{}개 스키마", v.as_array().map(|a| a.len()).unwrap_or(0));
                        Ok(v.to_string())
                    }
                    "list_tables" => {
                        let v = meta("meta_tables", json!({ "catalog": cat, "schema": sch, "types": ["TABLE", "VIEW", "BASE TABLE", "SYSTEM VIEW", "MATERIALIZED VIEW", "SYNONYM"] })).await?;
                        let f = s(args, "filter").to_lowercase();
                        let list: Vec<Value> = v
                            .as_array()
                            .cloned()
                            .unwrap_or_default()
                            .into_iter()
                            .filter(|t| f.is_empty() || t["name"].as_str().unwrap_or("").to_lowercase().contains(&f))
                            .collect();
                        act.summary = format!("{} {}: {}개", cat, sch, list.len());
                        Ok(json!({ "catalog": cat, "schema": sch, "tables": list }).to_string())
                    }
                    _ => {
                        let table = s(args, "table").trim().to_string();
                        // "schema.table" is accepted too.
                        let (cat, sch, table) = match table.split_once('.') {
                            Some((a, b)) if s(args, "schema").is_empty() => {
                                let (c2, s2) = self.scope(&cfg, a, &key, &db);
                                (c2, s2, b.to_string())
                            }
                            _ => (cat, sch, table),
                        };
                        let p = json!({ "catalog": cat, "schema": sch, "table": table });
                        let mut cols = meta("meta_columns", p.clone()).await?;
                        if cols.as_array().is_some_and(|a| a.is_empty()) {
                            // Oracle/Tibero/PostgreSQL fold case differently: try the other case.
                            let alt = if matches!(cfg.kind.as_str(), "oracle" | "tibero") { table.to_uppercase() } else { table.to_lowercase() };
                            if alt != table {
                                cols = meta("meta_columns", json!({ "catalog": cat, "schema": sch, "table": alt })).await?;
                            }
                        }
                        if cols.as_array().is_some_and(|a| a.is_empty()) {
                            return Err(format!("테이블 '{table}'을(를) 찾지 못했습니다 (catalog='{cat}', schema='{sch}'). list_tables로 이름을 확인하세요."));
                        }
                        let idx = meta("meta_indexes", p).await.unwrap_or(json!([]));
                        let mut out = json!({ "catalog": cat, "schema": sch, "table": table, "columns": cols, "indexes": idx });
                        if args.get("ddl").and_then(Value::as_bool) == Some(true) {
                            out["ddl"] = json!(db.ddl(&key, &cfg.kind, &cat, &sch, &table, false).await.unwrap_or_else(|e| e.user_message));
                        }
                        act.summary = format!("{table}: 컬럼 {}개", out["columns"].as_array().map(|a| a.len()).unwrap_or(0));
                        Ok(out.to_string())
                    }
                }
            }
            "run_query" => self.run_query(client, args, act).await,
            "db_monitor" => {
                let cfg = self.find(s(args, "connection"))?;
                act.connection = cfg.name.clone();
                let settings = app.state::<Store>().settings();
                let db = app.state::<Db>();
                let want = s(args, "section");
                let with_locks = want.is_empty() || want == "all" || want == "locks";
                let snap = crate::monitor::snapshot(&db, &cfg, &settings, with_locks).await.map_err(|e| e.user_message)?;
                let max = args.get("max_rows").and_then(Value::as_u64).unwrap_or(100).clamp(1, 500) as usize;
                let sections: Vec<Value> = snap
                    .sections
                    .iter()
                    .filter(|x| (want.is_empty() || want == "all" || want == x.id) && !x.skipped)
                    .map(|x| {
                        let rows: Vec<Value> = x.rows.iter().take(max).map(|r| Value::Object(x.columns.iter().cloned().zip(r.iter().cloned()).collect())).collect();
                        json!({ "section": x.id, "rows": rows, "total": x.rows.len(), "error": x.error, "hint": x.hint })
                    })
                    .collect();
                let sm = &snap.summary;
                act.summary = format!("세션 {} · 트랜잭션 {} · 락 대기 {}", sm.sessions, sm.transactions, sm.waits);
                Ok(json!({ "connection": cfg.name, "kind": cfg.kind, "summary": snap.summary, "sections": sections }).to_string())
            }
            "explain_query" => {
                let cfg = self.find(s(args, "connection"))?;
                act.connection = cfg.name.clone();
                let sql = s(args, "sql");
                let actual = args.get("analyze").and_then(Value::as_bool) == Some(true);
                act.summary = format!("실행 계획{}: {}", if actual { "(실제 실행)" } else { "" }, sql.chars().take(140).collect::<String>());
                let settings = app.state::<Store>().settings();
                if actual && !settings.mcp_auto_read {
                    // Measuring runs the statement: same rule as a read through run_query.
                    let r = self
                        .hub
                        .ask(
                            client,
                            "approve",
                            json!({
                                "connection": { "id": cfg.id, "name": cfg.name, "env": cfg.env, "kind": cfg.kind },
                                "statements": guard::analyze(sql, crate::db::dialect(&cfg)),
                                "reason": s(args, "reason"),
                                "strong": false,
                            }),
                        )
                        .await?;
                    if !r.ok {
                        act.decision = "rejected".into();
                        return Err("사용자가 실행을 거부했습니다.".into());
                    }
                    act.decision = "approved".into();
                }
                let key = self.ensure(&cfg).await?;
                let db = app.state::<Db>();
                let plan = crate::explain::explain(&db, &key, &cfg, &settings, sql, actual).await.map_err(|e| e.user_message)?;
                act.summary = format!("{} · 진단 {}건", act.summary, plan.advice.iter().filter(|a| a.level != "ok").count());
                Ok(json!({
                    "connection": cfg.name, "kind": cfg.kind, "actual": plan.actual, "sql": plan.sql,
                    "plan": plan.raw, "totalCost": plan.total_cost, "totalMs": plan.total_ms, "notes": plan.notes, "advice": plan.advice,
                })
                .to_string())
            }
            "open_in_editor" | "get_editor" | "get_result" => {
                let mut a = args.clone();
                if tool == "open_in_editor" && !s(args, "connection").is_empty() {
                    let cfg = self.find(s(args, "connection"))?;
                    act.connection = cfg.name.clone();
                    a["connection"] = json!(cfg.id);
                }
                act.summary = match tool {
                    "open_in_editor" => format!("편집기에 SQL 열기 ({}자)", s(args, "sql").chars().count()),
                    "get_editor" => "편집기 내용 읽기".into(),
                    _ => "결과 그리드 읽기".into(),
                };
                let r = self.hub.ask(client, tool, a).await?;
                if r.ok { Ok(r.text) } else { Err(r.text) }
            }
            "report_guide" => {
                act.summary = "리포트 가이드".into();
                Ok(REPORT_GUIDE.to_string())
            }
            "list_reports" | "get_report" | "save_report" | "test_dataset" | "render_report" | "open_report" => self.reports(client, tool, args, act).await,
            "query_history" => {
                let db = app.state::<Db>();
                let conn = s(args, "connection");
                let id = if conn.is_empty() { None } else { Some(self.find(conn)?.id) };
                let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(30).min(200) as usize;
                let list = db.history.list(limit, id.as_deref(), None, Some(s(args, "query")));
                act.summary = format!("기록 {}개", list.len());
                Ok(serde_json::to_string(&list).unwrap_or_default())
            }
            _ => Err(format!("unknown tool {tool}")),
        }
    }

    async fn run_query(&self, client: &str, args: &Value, act: &mut Activity) -> Result<String, String> {
        let app = self.app()?;
        let cfg = self.find(s(args, "connection"))?;
        act.connection = cfg.name.clone();
        let sql = s(args, "sql");
        let statements = guard::analyze(sql, crate::db::dialect(&cfg));
        act.summary = sql.chars().take(160).collect();
        if statements.is_empty() {
            return Err("실행할 SQL이 없습니다.".into());
        }
        let settings = app.state::<Store>().settings();
        let max_risk = statements.iter().map(|s| s.risk).max().unwrap_or(Risk::Read);
        if cfg.read_only && max_risk > Risk::Read {
            act.decision = "blocked".into();
            return Err("읽기 전용 연결이라 변경 문장을 실행할 수 없습니다.".into());
        }
        if cfg.is_prod() && max_risk == Risk::Danger && settings.mcp_block_danger_prod {
            act.decision = "blocked".into();
            let bad: Vec<String> = statements.iter().filter(|s| s.risk == Risk::Danger).flat_map(|s| s.reasons.iter().map(|r| r.trim_end_matches('.').to_string())).collect();
            return Err(format!(
                "운영(prd) 연결에서는 위험 문장을 AI가 실행할 수 없습니다: {}. open_in_editor로 사용자에게 SQL을 넘기세요.",
                bad.join(" / ")
            ));
        }
        let need = max_risk > Risk::Read || !settings.mcp_auto_read;
        if need {
            let strong = cfg.is_prod() && max_risk >= Risk::Ddl;
            let r = self
                .hub
                .ask(
                    client,
                    "approve",
                    json!({
                        "connection": { "id": cfg.id, "name": cfg.name, "env": cfg.env, "kind": cfg.kind },
                        "statements": statements,
                        "reason": s(args, "reason"),
                        "strong": strong,
                    }),
                )
                .await?;
            if !r.ok {
                act.decision = "rejected".into();
                return Err(if r.text.is_empty() { "사용자가 실행을 거부했습니다.".into() } else { format!("사용자가 실행을 거부했습니다: {}", r.text) });
            }
            act.decision = "approved".into();
        }
        // The window mirrors the run in the connection's AI tab (start → done), without waiting.
        let run_id = self.hub.0.next.fetch_add(1, Ordering::SeqCst) + 1;
        let _ = app.emit(
            "mcp-run",
            json!({ "phase": "start", "runId": run_id, "client": client, "connId": cfg.id, "connName": cfg.name, "sql": sql, "reason": s(args, "reason") }),
        );
        let ran = async {
            let key = self.ensure(&cfg).await?;
            let db = app.state::<Db>();
            let max_rows = args.get("max_rows").and_then(Value::as_u64).map(|v| v as u32).unwrap_or(settings.mcp_max_rows).clamp(1, 1000);
            let out = db.run(&key, &cfg, &statements, max_rows, settings.query_timeout_sec, true, "mcp", |_, _| {}).await.map_err(|e| e.user_message)?;
            match out {
                Outcome::Done { items, cancelled, .. } => Ok((items, cancelled)),
                _ => Err("실행되지 않았습니다.".to_string()),
            }
        }
        .await;
        let _ = app.emit(
            "mcp-run",
            match &ran {
                Ok((items, cancelled)) => json!({ "phase": "done", "runId": run_id, "connId": cfg.id, "items": items, "cancelled": cancelled }),
                Err(e) => json!({ "phase": "done", "runId": run_id, "connId": cfg.id, "error": e }),
            },
        );
        let (items, cancelled) = ran?;
        if cancelled {
            act.decision = "cancelled".into();
            act.summary = format!("사용자가 중지함: {}", act.summary);
            return Err("사용자가 sqltree에서 실행을 중지했습니다. 다시 실행하지 말고, 필요하면 조건을 좁힌 쿼리를 사용자에게 먼저 제안하세요.".into());
        }
        let all_ok = items.iter().all(|i| i.ok);
        let list: Vec<Value> = items
            .iter()
            .map(|i| {
                let results: Vec<Value> = i
                    .results
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .map(|r| {
                        if r["type"] == "count" {
                            json!({ "updateCount": r["count"] })
                        } else {
                            let cols: Vec<Value> = r["columns"].as_array().cloned().unwrap_or_default().into_iter().map(|c| c["name"].clone()).collect();
                            let n = r["rows"].as_array().map(|a| a.len()).unwrap_or(0);
                            json!({ "columns": cols, "rows": r["rows"], "rowCount": n, "hasMore": r["hasMore"] })
                        }
                    })
                    .collect();
                json!({ "sql": i.sql, "ok": i.ok, "error": i.error, "elapsedMs": i.elapsed_ms, "results": results })
            })
            .collect();
        if let Some(first_err) = items.iter().find(|i| !i.ok) {
            act.summary = format!("오류: {}", first_err.error.clone().unwrap_or_default().chars().take(140).collect::<String>());
        }
        let text = json!({ "connection": cfg.name, "kind": cfg.kind, "statements": list }).to_string();
        if all_ok { Ok(text) } else { Err(text) }
    }
}

const REPORT_GUIDE: &str = include_str!("report_guide.md");

/// A report argument object: snake_case keys from the agent → the stored camelCase form.
fn report_part(v: &Value, h: &Handler) -> Result<Value, String> {
    let mut v = v.clone();
    if let Some(list) = v.as_array_mut() {
        for it in list.iter_mut() {
            if let Some(o) = it.as_object_mut() {
                if let Some(x) = o.remove("options_sql") {
                    o.insert("optionsSql".into(), x);
                }
                if let Some(x) = o.remove("max_rows") {
                    o.insert("maxRows".into(), x);
                }
                if let Some(x) = o.remove("no_cache") {
                    o.insert("noCache".into(), x);
                }
                if let Some(c) = o.remove("connection") {
                    let name = c.as_str().unwrap_or("").trim().to_string();
                    let id = if name.is_empty() { String::new() } else { h.find(&name)?.id };
                    o.insert("connId".into(), json!(id));
                }
            }
        }
    }
    Ok(v)
}

fn sample_rows(d: &report::DatasetResult, n: usize) -> Vec<Value> {
    d.rows.iter().take(n).map(|r| Value::Object(d.columns.iter().cloned().zip(r.iter().cloned()).collect())).collect()
}

impl Handler {
    /// Reading a dataset is a read through run_query: approval unless reads run directly.
    async fn approve_read(&self, client: &str, cfg: &ConnConfig, sql: &str, reason: &str, act: &mut Activity) -> Result<(), String> {
        let app = self.app()?;
        if app.state::<Store>().settings().mcp_auto_read {
            return Ok(());
        }
        let r = self
            .hub
            .ask(
                client,
                "approve",
                json!({
                    "connection": { "id": cfg.id, "name": cfg.name, "env": cfg.env, "kind": cfg.kind },
                    "statements": guard::analyze(sql, crate::db::dialect(cfg)),
                    "reason": reason,
                    "strong": false,
                }),
            )
            .await?;
        if !r.ok {
            act.decision = "rejected".into();
            return Err("사용자가 실행을 거부했습니다.".into());
        }
        act.decision = "approved".into();
        Ok(())
    }

    async fn reports(&self, client: &str, tool: &str, args: &Value, act: &mut Activity) -> Result<String, String> {
        let app = self.app()?;
        let store = app.state::<Store>();
        let reports = app.state::<ReportStore>();
        let lookup = |id: &str| -> Result<ConnConfig, String> {
            if id.is_empty() {
                return Err("연결이 지정되지 않았습니다. save_report의 connection을 정하세요.".into());
            }
            self.find(id)
        };
        let values = args.get("params").and_then(Value::as_object).cloned().unwrap_or_default();
        match tool {
            "list_reports" => {
                let q = s(args, "query").to_lowercase();
                let list: Vec<Value> = reports
                    .list()
                    .into_iter()
                    .filter(|r| q.split_whitespace().all(|w| format!("{} {} {}", r.name, r.folder, r.description).to_lowercase().contains(w)))
                    .map(|r| {
                        let conn = store.connection(&r.conn_id).map(|c| c.name).unwrap_or_default();
                        json!({ "id": r.id, "name": r.name, "folder": r.folder, "description": r.description, "connection": conn, "datasets": r.datasets, "updatedAt": r.updated_at, "updatedBy": r.updated_by })
                    })
                    .collect();
                act.summary = format!("리포트 {}개", list.len());
                Ok(serde_json::to_string(&list).unwrap_or_default())
            }
            "get_report" => {
                let r = reports.find(s(args, "report"))?;
                act.summary = format!("리포트 '{}' 읽기", r.name);
                let mut v = serde_json::to_value(&r).unwrap_or_default();
                v["connection"] = json!(store.connection(&r.conn_id).map(|c| c.name).unwrap_or_default());
                Ok(v.to_string())
            }
            "save_report" => {
                let key = s(args, "report");
                let mut base = if key.is_empty() { Report::default() } else { reports.find(key)? };
                let mut v = serde_json::to_value(&base).unwrap_or_default();
                for k in ["name", "folder", "description", "template", "css"] {
                    if let Some(x) = args.get(k).filter(|x| x.is_string()) {
                        v[k] = x.clone();
                    }
                }
                if let Some(c) = args.get("connection").and_then(Value::as_str) {
                    v["connId"] = json!(if c.trim().is_empty() { String::new() } else { self.find(c)?.id });
                }
                if let Some(p) = args.get("params") {
                    v["params"] = report_part(p, self)?;
                }
                if let Some(d) = args.get("datasets") {
                    v["datasets"] = report_part(d, self)?;
                }
                let mut next: Report = serde_json::from_value(v).map_err(|e| format!("리포트 형식이 올바르지 않습니다: {e}"))?;
                if next.conn_id.is_empty() && next.datasets.iter().any(|d| d.conn_id.is_empty()) {
                    return Err("connection(기본 연결)을 정하세요. list_connections로 id를 확인할 수 있습니다.".into());
                }
                // Checks before saving: template syntax, parameters, and read-only SQL.
                if let Err(e) = report::check_template(&next.template) {
                    return Err(format!("템플릿 오류{}: {}", e.line.map(|l| format!(" ({l}행)")).unwrap_or_default(), e.message));
                }
                let st = store.settings();
                let db = app.state::<Db>();
                let dummy: serde_json::Map<String, Value> = next
                    .params
                    .iter()
                    .map(|p| {
                        let v = match p.kind.as_str() {
                            "date" => json!("2000-01-01"),
                            "datetime" => json!("2000-01-01 00:00"),
                            "number" => json!("1"),
                            "multi" => json!(["1"]),
                            "bool" => json!(true),
                            _ => json!("x"),
                        };
                        (p.name.clone(), v)
                    })
                    .collect();
                for d in &next.datasets {
                    let cfg = lookup(report::conn_of(&next, d))?;
                    let (sql, _) = report::prepare(&d.sql, crate::db::dialect(&cfg), &next.params, &dummy).map_err(|e| format!("데이터셋 {}: {e}", d.name))?;
                    report::check_read(&db, &cfg, &st, &sql).map_err(|e| format!("데이터셋 {}: {e}", d.name))?;
                }
                let is_new = base.id.is_empty();
                next.id = std::mem::take(&mut base.id);
                let saved = reports.save(next, &format!("mcp:{client}")).map_err(|e| e.user_message)?;
                let warnings = report::lint(&saved, |id| store.connection(id).map(|c| crate::db::dialect(&c)).unwrap_or(guard::Dialect::Generic));
                act.summary = format!("리포트 '{}' {}", saved.name, if is_new { "만듦" } else { "고침" });
                let _ = app.emit("report-changed", json!({ "id": saved.id, "by": format!("mcp:{client}"), "name": saved.name }));
                Ok(json!({ "id": saved.id, "name": saved.name, "created": is_new, "warnings": warnings, "next": "render_report로 결과를 확인하고 open_report로 사용자에게 보여 주세요." }).to_string())
            }
            "test_dataset" => {
                let r = if s(args, "report").is_empty() { Report::default() } else { reports.find(s(args, "report"))? };
                let (ds, conn) = if !s(args, "dataset").is_empty() {
                    let d = r.datasets.iter().find(|d| d.name == s(args, "dataset")).cloned().ok_or_else(|| format!("데이터셋 '{}'이(가) 없습니다.", s(args, "dataset")))?;
                    let c = if s(args, "connection").is_empty() { report::conn_of(&r, &d).to_string() } else { s(args, "connection").to_string() };
                    (d, c)
                } else if !s(args, "sql").is_empty() {
                    let c = if s(args, "connection").is_empty() { r.conn_id.clone() } else { s(args, "connection").to_string() };
                    (report::Dataset { name: "test".into(), sql: s(args, "sql").to_string(), ..Default::default() }, c)
                } else {
                    return Err("dataset(리포트의 데이터셋 이름) 또는 sql을 주세요.".into());
                };
                let cfg = lookup(&conn)?;
                act.connection = cfg.name.clone();
                act.summary = format!("데이터셋 시험: {}", ds.sql.chars().take(140).collect::<String>());
                let mut params = r.params.clone();
                // Parameters the report does not define (or no report): guessed from the values.
                for p in report::infer_params(&ds.sql, crate::db::dialect(&cfg), &values) {
                    if !params.iter().any(|x| x.name.eq_ignore_ascii_case(&p.name)) {
                        params.push(p);
                    }
                }
                let vals = report::resolve_values(&params, &values);
                let (sql, binds) = report::prepare(&ds.sql, crate::db::dialect(&cfg), &params, &vals)?;
                let st = store.settings();
                let db = app.state::<Db>();
                report::check_read(&db, &cfg, &st, &sql)?;
                self.approve_read(client, &cfg, &sql, s(args, "reason"), act).await?;
                let max = args.get("max_rows").and_then(Value::as_u64).unwrap_or(20).clamp(1, 200) as u32;
                let res = report::run_dataset(&db, &cfg, &st, &ds, &params, &vals, Some(max), "mcp", true).await;
                if let Some(e) = &res.error {
                    return Err(format!("{e}\n실행한 SQL: {sql}"));
                }
                act.summary = format!("{} · {}행", act.summary, res.rows.len());
                Ok(json!({
                    "connection": cfg.name, "kind": cfg.kind, "sql": sql, "binds": binds, "params": vals,
                    "columns": res.columns, "numeric": res.numeric, "rows": sample_rows(&res, max as usize), "rowCount": res.rows.len(), "truncated": res.truncated, "elapsedMs": res.elapsed_ms,
                })
                .to_string())
            }
            "render_report" => {
                let r = reports.find(s(args, "report"))?;
                act.summary = format!("리포트 '{}' 렌더링", r.name);
                let st = store.settings();
                for d in &r.datasets {
                    let cfg = lookup(report::conn_of(&r, d))?;
                    act.connection = cfg.name.clone();
                    self.approve_read(client, &cfg, &d.sql, s(args, "reason"), act).await?;
                }
                let db = app.state::<Db>();
                let fresh = args.get("fresh").and_then(Value::as_bool).unwrap_or(false);
                let out = report::run(&db, &st, &r, &values, None, None, "mcp", fresh, lookup).await;
                let n = args.get("html_chars").and_then(Value::as_u64).unwrap_or(4000).min(50_000) as usize;
                let html: String = out.html.chars().take(n).collect();
                let ds: Vec<Value> = out
                    .datasets
                    .iter()
                    .map(|d| json!({ "name": d.name, "columns": d.columns, "rowCount": d.rows.len(), "truncated": d.truncated, "error": d.error, "elapsedMs": d.elapsed_ms, "cachedAt": d.cached_at, "sample": sample_rows(d, 3) }))
                    .collect();
                let ok = out.error.is_none() && out.datasets.iter().all(|d| d.error.is_none());
                act.summary = format!("{} · {}", act.summary, if ok { format!("경고 {}건", out.warnings.len()) } else { "오류".into() });
                let text = json!({
                    "ok": ok, "error": out.error, "warnings": out.warnings, "params": out.values, "datasets": ds,
                    "htmlChars": out.html.chars().count(), "html": html, "renderMs": out.render_ms, "elapsedMs": out.elapsed_ms,
                })
                .to_string();
                if ok { Ok(text) } else { Err(text) }
            }
            _ => {
                // open_report
                let r = reports.find(s(args, "report"))?;
                act.summary = format!("리포트 '{}' 열기", r.name);
                let mode = if s(args, "mode") == "edit" { "edit" } else { "view" };
                let reply = self.hub.ask(client, "open_report", json!({ "id": r.id, "params": values, "mode": mode })).await?;
                if reply.ok { Ok(reply.text) } else { Err(reply.text) }
            }
        }
    }
}

// ---- commands ----

#[tauri::command]
pub async fn mcp_apply(app: AppHandle, hub: State<'_, McpHub>, store: State<'_, Store>) -> Result<Status, AppError> {
    let st = store.settings();
    if !st.mcp_enabled {
        hub.stop();
        return Ok(hub.status());
    }
    let _ = app;
    let t = token(store.dir(), false)?;
    hub.start(st.mcp_port.max(1024), t).await
}

#[tauri::command]
pub fn mcp_status(hub: State<'_, McpHub>) -> Status {
    hub.status()
}

#[tauri::command]
pub fn mcp_token(store: State<'_, Store>, renew: bool) -> Result<String, AppError> {
    token(store.dir(), renew)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolInfo {
    pub name: String,
    pub description: String,
    pub read_only: bool,
}

#[tauri::command]
pub fn mcp_tools() -> (Vec<ToolInfo>, String) {
    let list = tools()
        .into_iter()
        .map(|t| ToolInfo {
            name: t.name.to_string(),
            description: t.description.map(|d| d.to_string()).unwrap_or_default(),
            read_only: t.annotations.and_then(|a| a.read_only_hint).unwrap_or(false),
        })
        .collect();
    (list, INSTRUCTIONS.to_string())
}

/// The 중지 button of an AI tab: cancels what the agent's own connection is running.
#[tauri::command]
pub async fn mcp_cancel(db: State<'_, Db>, conn_id: String) -> Result<bool, AppError> {
    Ok(db.cancel(&agent_key(&conn_id)).await)
}

#[tauri::command]
pub fn mcp_reply(hub: State<'_, McpHub>, id: u64, reply: Reply) {
    hub.reply(id, reply);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_names_match() {
        let names: Vec<String> = tools().into_iter().map(|t| t.name.to_string()).collect();
        assert_eq!(names, TOOLS.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    }

    #[test]
    fn bearer_check() {
        let req = http::Request::builder().header("Authorization", "Bearer abc").body(()).unwrap();
        assert!(authorized(&req, "abc"));
        assert!(!authorized(&req, "abd"));
        let none = http::Request::builder().body(()).unwrap();
        assert!(!authorized(&none, "abc"));
    }
}
