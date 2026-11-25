# sqltree

JDBC 기반 데스크톱 SQL 쿼리 툴 (Windows / macOS). DBeaver처럼 JDBC 드라이버로 접속하고,
**위험한 쿼리는 실행 전에 확인창**을 띄우며, **MCP 서버**로 Claude Code가 DB 작업을 돕게 합니다.

- 스택: Tauri 2 + Rust + Vite/TypeScript(vanilla) + CodeMirror 6, DB 접속은 Java JDBC 브리지
- 지원 DB: MySQL · MariaDB · PostgreSQL · SQL Server · Oracle · Tibero (JDBC 드라이버만 있으면 URL 직접 입력으로 그 외도 가능)

## 주요 기능

| 영역 | 내용 |
|---|---|
| 창 | OS 타이틀바 없는 깔끔한 창. macOS는 신호등 버튼, Windows는 ─ ☐ ✕ 를 자체 그림. 빈 곳 드래그로 이동, 더블클릭 최대화 |
| 테마 | 10종 (Midnight, Daylight, Nocturne, Arctic, Solar Dark, Solar Light, Forest, Ocean, Sakura, Ember) — 상단 팔레트 버튼 |
| 연결 | 종류별 기본 포트·URL 자동, Oracle 서비스명/SID, URL 직접 입력, 드라이버 속성, 초기 SQL, 폴더, 환경(LOCAL/DEV/QA/PRD), 읽기 전용, 자동 커밋, 비밀번호는 OS 자격 증명 저장소 |
| 객체 탐색 | 스키마(MySQL은 DB) → 테이블/뷰 → 컬럼(PK·타입·주석), 검색, 상위 100행/SELECT 문/행 수/DDL 보기 |
| 편집기 | 탭 여러 개(자동 저장·복원), DB별 문법 강조, 테이블·컬럼 자동완성, SQL 정리, .sql 열기/저장 |
| 실행 | `Ctrl/⌘+Enter` 커서 위치 문장, `Ctrl/⌘+Shift+Enter`·`F5` 스크립트 전체(선택 영역 우선), 중지, PL/SQL 블록(`/`), `GO` |
| 결과 | 가상 스크롤 그리드(대용량), 스크롤 시 다음 페이지 자동 로드, 정렬·결과 내 검색, 셀/범위 복사(TSV), INSERT 문·IN 목록 복사, 값 보기(JSON 정리), CSV 내보내기 |
| 트랜잭션 | Auto-commit 전환, 커밋/롤백, 미확정 변경 표시 |
| 기록 | 실행한 SQL 기록(편집기/AI 구분), 검색, 더블클릭으로 편집기에 넣기 |

### 위험 쿼리 사전 확인

모든 문장은 실행 전에 Rust의 `guard`가 나누고(따옴표·주석·`$$`·`q'[]'`·PL/SQL 블록 인식) 등급을 매깁니다.
편집기와 AI(MCP)가 같은 규칙을 씁니다.

| 등급 | 예 | 기본 동작 |
|---|---|---|
| 위험 | `DROP`, `TRUNCATE`, WHERE 없는(또는 `WHERE 1=1` 같이 항상 참인) `UPDATE`/`DELETE`, `ALTER … DROP`, 블록 안의 DROP/동적 SQL | 항상 확인. **PRD는 연결 이름을 직접 입력해야** 실행 |
| 구조 변경 | `CREATE`, `ALTER`, `GRANT`, `REVOKE`, `CREATE OR REPLACE` | 확인 (설정), PRD는 이름 입력 |
| 변경 | `INSERT`, `UPDATE … WHERE`, `MERGE`, `CALL`, `SELECT … INTO`, `FOR UPDATE` | PRD에서 확인 (설정: 항상/PRD만/안 함) |
| 조회 | `SELECT`, `SHOW`, `EXPLAIN` | 바로 실행 |

읽기 전용 연결에서는 조회 외 문장이 아예 실행되지 않습니다.

### Claude Code 연동 (MCP)

1. 설정 → **AI / MCP** → "MCP 서버 켜기" → 저장
2. "명령 복사"로 받은 명령을 터미널에서 실행:
   ```
   claude mcp add --transport http sqltree http://127.0.0.1:47321/mcp --header "Authorization: Bearer <토큰>"
   ```
3. Claude Code에서 "sqltree의 운영 주문 DB에서 지난주 취소 주문 수 알려줘" 처럼 요청

| 도구 | 하는 일 |
|---|---|
| `list_connections` | 저장된 연결 목록 (비밀번호 없음, 'AI 사용 허용' 연결만) |
| `list_schemas` / `list_tables` / `describe_table` | 구조 조회 (컬럼·PK·인덱스·DDL) |
| `run_query` | SQL 실행. 조회는 바로, 변경은 **앱에서 승인해야** 실행, PRD의 위험 문장은 거부 |
| `open_in_editor` | 작성한 SQL을 새 편집기 탭에 넣음 (사용자가 검토 후 실행) |
| `get_editor` / `get_result` | 사용자가 보고 있는 SQL·결과 그리드를 읽음 ("이 쿼리 튜닝해줘", "이 결과 분석해줘") |
| `query_history` | 최근 실행 기록 |

보안: 127.0.0.1에서만 열리고, 모든 요청에 Bearer 토큰(256비트, 설정 폴더 `mcp-token`, 소유자만 읽기)이 필요하며 브라우저 Origin은 거부합니다.
AI는 사용자의 편집기 트랜잭션과 분리된 자기 연결(auto-commit)을 씁니다. 상단 **MCP** 버튼에서 AI 활동 기록을 볼 수 있습니다.

## 구조

```
bridge/                     Java JDBC 브리지 (의존성 없음, Java 11 바이트코드)
  src/sqltree/bridge/       Main.java(요청 처리), Json.java
src-tauri/src/
  bridge.rs                 브리지 프로세스 관리 (stdin/stdout 줄 단위 JSON, Java 자동 탐색)
  drivers.rs                드라이버 카탈로그 (클래스·포트·URL·Maven 경로)
  guard.rs                  SQL 분리 + 위험도 분류 + 확인 정책 (단위 테스트)
  db.rs                     연결·실행·메타데이터·DDL (UI와 MCP 공용)
  mcp.rs                    MCP 서버 (rmcp, Streamable HTTP)
  commands.rs / store.rs / secrets.rs / history.rs
src/                        프론트엔드 (workspace, sidebar, grid, editor, dialogs, panels, mcpui, themes)
```

설정 폴더: macOS `~/Library/Application Support/com.sqltree.app`, Windows `%APPDATA%\com.sqltree.app`
(`connections.json`, `settings.json`, `history.jsonl`, `mcp-token`, `drivers/<종류>/*.jar`)

## 요구 사항

- **Java 11 이상** (JRE면 충분). 찾는 순서: 설정의 Java 경로 → 앱에 번들된 `jre/` → `JAVA_HOME` → 일반 설치 경로 → `PATH`
- JDBC 드라이버: 드라이버 관리에서 Maven Central 자동 다운로드 (Tibero는 `tibero6-jdbc.jar`/`tibero7-jdbc.jar`를 "jar 추가"로). 폐쇄망은 jar를 직접 추가하거나 빌드 시 `src-tauri/resources/drivers/<종류>/`에 넣어 번들

## 개발

```bash
npm install
npm run bridge            # bridge/dist/jdbc-bridge.jar (JDK 11+ 필요)
npx tauri dev             # 개발 실행 (Vite 포트 5873)
npx tauri build           # 배포 빌드 (macOS: .app/.dmg, Windows: NSIS)
```

확인 명령:

```bash
cd src-tauri && cargo clippy --all-targets && cargo test --lib
npx tsc --noEmit
# 실DB 스모크 (드라이버 자동 다운로드 → 접속 → guard → 실행 → DDL → 페이징)
SMOKE_PG="127.0.0.1:5432/db user" SMOKE_PG_PW=... cargo run --example smoke   # SMOKE_MY / SMOKE_MARIA / SMOKE_ORA / SMOKE_MS 도 가능
```

### Java 런타임 번들 (선택)

사용자 PC에 Java가 없어도 되게 하려면 jlink로 작은 JRE를 만들어 리소스로 넣습니다.

```bash
jlink --add-modules java.base,java.sql,java.naming,java.net.http,java.management,java.security.jgss,java.security.sasl,jdk.crypto.ec,java.xml,jdk.charsets \
      --strip-debug --no-header-files --no-man-pages --compress=zip-6 --output src-tauri/jre
```
그리고 `tauri.conf.json`의 `bundle.resources`에 `"jre/": "jre/"` 추가 (Windows용은 Windows JDK로 만들 것).

### 참고

- 디버그 빌드는 빌드마다 서명이 바뀌어 macOS가 키체인 접근을 다시 물을 수 있습니다(릴리스 빌드는 한 번).
- MCP 테스트 후 생긴 Docker 테스트 이미지는 `docker image rm mariadb:11 gvenzl/oracle-free:23-slim-faststart mcr.microsoft.com/mssql/server:2022-latest`로 지울 수 있습니다.

## 샘플 DB (OrbStack / Docker)

`samples/`에 5종 DB와 같은 쇼핑몰 스키마(customers · products · orders · order_items · v_order_summary, 한글 데이터)가 있습니다.

```bash
docker compose -f samples/docker-compose.yml up -d
samples/setup.sh          # SQL Server·Oracle 데이터 적재 (MySQL/MariaDB/PostgreSQL은 자동)
```

| DB | 포트 | DB / 서비스 | 계정 |
|---|---|---|---|
| MySQL 8.4 | 23306 | shop | shop |
| MariaDB 11 | 23307 | shop | shop |
| PostgreSQL 16 | 25432 | shop | shop |
| SQL Server 2022 | 21433 | shop | sa |
| Oracle 23ai Free | 21521 | FREEPDB1 (서비스) | app |

비밀번호는 모두 `Sample#2026`. 정리: `docker compose -f samples/docker-compose.yml down -v`
