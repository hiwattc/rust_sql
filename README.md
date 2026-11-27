# sqltree

JDBC 기반 데스크톱 SQL 쿼리 툴 (Windows / macOS). DBeaver처럼 JDBC 드라이버로 접속하고,
**위험한 쿼리는 실행 전에 확인창**을 띄우며, **MCP 서버**로 Claude Code가 DB 작업을 돕게 합니다.

- 스택: Tauri 2 + Rust + Vite/TypeScript(vanilla) + CodeMirror 6, DB 접속은 Java JDBC 브리지
- 지원 DB: MySQL · MariaDB · PostgreSQL · SQL Server · Oracle · Tibero (JDBC 드라이버만 있으면 URL 직접 입력으로 그 외도 가능)

## 주요 기능

| 영역 | 내용 |
|---|---|
| 창 | OS 타이틀바 없는 깔끔한 창. macOS는 신호등 버튼, Windows는 ─ ☐ ✕ 를 자체 그림. 빈 곳 드래그로 이동, 더블클릭 최대화 |
| 글자 크기 | `Ctrl`(macOS는 `⌘`도) + 마우스 휠·트랙패드 핀치: 편집기 위에서는 편집기 글자, 그 밖은 화면 글자. `Ctrl/⌘+0` 기본값 |
| 테마 | 10종 (Midnight, Daylight, Nocturne, Arctic, Solar Dark, Solar Light, Forest, Ocean, Sakura, Ember) — 상단 팔레트 버튼 |
| 연결 | 종류별 기본 포트·URL 자동, Oracle 서비스명/SID, URL 직접 입력, 드라이버 속성, 초기 SQL, 여러 단계 폴더(새 폴더·이름 바꾸기·삭제, 드래그로 연결/폴더 이동), 즐겨찾기(☆ — 켜면 즐겨찾기만 폴더 구조 그대로), 환경(LOCAL/DEV/QA/PRD), 읽기 전용, 자동 커밋, 비밀번호는 마스터 비밀번호로 암호화해 저장 (설정 > 보안), DBeaver 연결 가져오기/내보내기 (상단 DBeaver 메뉴, `data-sources.json` 또는 프로젝트 내보내기 `.dbp` 가져오기, 가져올 때 저장된 비밀번호 포함 · 내보낼 때 비밀번호 제외) |
| 객체 탐색 | 스키마(MySQL은 DB) → 테이블/뷰 → 컬럼(PK·타입·주석), 검색, 상위 100행/SELECT 문/행 수/DDL 보기 |
| 편집기 | 탭 여러 개(자동 저장·복원), 가로 탭 / 세로 탭(접기·펼치기, 경계 드래그로 너비 조절, 연결별 묶어 보기), DB별 문법 강조, 테이블·컬럼 자동완성, SQL 정리, .sql 열기/저장 |
| 실행 | `Ctrl/⌘+Enter` 커서 위치 문장, `Ctrl/⌘+Shift+Enter`·`F5` 스크립트 전체(선택 영역 우선), 중지, PL/SQL 블록(`/`), `GO` |
| 결과 | 가상 스크롤 그리드(대용량), 스크롤 시 다음 페이지 자동 로드, 정렬·결과 내 검색, 셀/범위 복사(TSV), INSERT 문·IN 목록 복사, 값 보기(JSON 정리), CSV 내보내기 |
| 실행 계획·튜닝 | `Ctrl/⌘+E` 예상 실행 계획(실행하지 않음, 변경 문장도), `Ctrl/⌘+Shift+E` 실측(SELECT를 실제 실행해 단계별 행 수·시간, Oracle/Tibero 제외). 트리/원본 텍스트 보기, 자동 튜닝 진단(전체 스캔·인덱스 제안·filesort/임시 테이블·디스크 정렬·Key Lookup·암묵적 형 변환·통계 불일치·N 접두사·LIKE '%…'·함수 적용 컬럼·큰 OFFSET 등), 제안 SQL 편집기에 넣기, 'AI에게 묻기'(SQL+계획+진단을 Claude Code용 질문으로 복사), MCP `explain_query` |
| DB 모니터 | 상단 **모니터** 또는 연결 우클릭 > 모니터: 세션(실행 중/유휴, 대기 이벤트, 막고 있는 세션) · 열린 트랜잭션(경과 시간) · 락 대기(누가 누구를 막는지) · 보유 락. 2~30초 자동 새로고침, 검색, 오래된 트랜잭션·막는 세션 강조, 세션 종료 / 쿼리 취소(확인 필수, 운영은 연결 이름 입력, 읽기 전용 연결은 차단). 별도 모니터 연결로 조회해 편집기 세션과 무관. DB 부담을 줄이려고 보유 락은 그 탭을 볼 때만 조회하고, PostgreSQL은 락을 기다리는 세션에만 차단 세션을 계산하며, MySQL 8은 전역 락을 잡지 않는 `performance_schema.processlist`를 씁니다. 권한이 없으면 필요한 GRANT를 안내. MCP `db_monitor`(조회만) |
| 트랜잭션 | Auto-commit 전환, 커밋/롤백, 미확정 변경 표시 |
| 기록 | 실행한 SQL 기록(`history.jsonl`, 최근 5,000개), 연결별 보기(건수 표시, 연결 우클릭 > 쿼리 기록), 편집기/AI 구분 필터, 검색, 연결별·전체 지우기, 더블클릭으로 편집기에 넣기 |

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
   claude mcp remove sqltree; claude mcp add --transport http sqltree http://127.0.0.1:47321/mcp --header "Authorization: Bearer <토큰>"
   ```
3. Claude Code에서 "sqltree의 운영 주문 DB에서 지난주 취소 주문 수 알려줘" 처럼 요청

| 도구 | 하는 일 |
|---|---|
| `list_connections` | 저장된 연결 목록 (비밀번호 없음, 'AI 사용 허용' 연결만) |
| `list_schemas` / `list_tables` / `describe_table` | 구조 조회 (컬럼·PK·인덱스·DDL) |
| `run_query` | SQL 실행. 조회는 바로, 변경은 **앱에서 승인해야** 실행, PRD의 위험 문장은 거부 |
| `explain_query` | 실행 계획 + 자동 튜닝 진단. 기본은 예상 계획(실행 안 함), `analyze=true`면 SELECT를 실제 실행해 측정 |
| `db_monitor` | 세션·트랜잭션·락 대기·보유 락 조회 (세션 종료는 하지 않음) |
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
  drivers.rs                드라이버 카탈로그 (클래스·포트·URL·Maven 경로 — 번들 드라이버 목록도 여기서)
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
- JDBC 드라이버: **MySQL · MariaDB · PostgreSQL · SQL Server · Oracle 드라이버는 설치 파일에 포함**돼 바로 접속됩니다 (폐쇄망 포함).
  빌드할 때 `scripts/fetch-drivers.sh`(`npm run drivers`, `tauri build`가 자동 실행)가 `drivers.rs`의 Maven 경로로 받아 SHA-1을 확인하고
  `bridge/dist/drivers/`에 라이선스 문서(NOTICE.txt, licenses/)와 함께 준비합니다. 버전을 바꾸려면 `drivers.rs`의 경로만 고치면 됩니다.
  드라이버 관리에서 다른 버전을 받거나 jar를 추가하면 그쪽이 먼저 쓰이고(내장 jar와 섞지 않음), 지우면 다시 내장 드라이버를 씁니다.
  Tibero는 드라이버를 재배포할 수 없어 포함하지 않습니다 — `tibero7-jdbc-8.jar`(또는 `tibero6-jdbc.jar`)를 "jar 추가"로 넣으세요.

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

- 저장한 DB 비밀번호는 설정 폴더의 `vault.json`에 마스터 비밀번호로 암호화(PBKDF2-SHA256 60만 회 + AES-256-GCM)돼 있습니다. 앱을 시작할 때 한 번 잠금을 해제하며, 마스터 비밀번호를 잊으면 설정 > 보안에서 초기화하고 다시 입력해야 합니다.
- MCP 테스트 후 생긴 Docker 테스트 이미지는 `docker image rm mariadb:11 gvenzl/oracle-free:23-slim-faststart mcr.microsoft.com/mssql/server:2022-latest`로 지울 수 있습니다.

## 샘플 DB (OrbStack / Docker)

`samples/`에 5종 DB와 같은 쇼핑몰 스키마(customers · products · orders · order_items · v_order_summary, 한글 데이터)가 있습니다.

```bash
samples/setup.sh          # 5종 시작 → 모두 healthy 될 때까지 대기 → 데이터 확인(행 수 출력)
samples/setup.sh reset    # 전부 지우고 처음부터 (볼륨 포함)
samples/setup.sh tibero   # Tibero (라이선스 필요 — 아래 참고)
```

SQL Server(`mssql-init` 1회 실행 컨테이너)와 Oracle(첫 기동 init 스크립트)도 데이터가 자동으로 들어가며,
둘은 이름 있는 볼륨에 저장돼 재시작해도 유지됩니다. SQL Server는 Apple Silicon에서 Rosetta(amd64)로 돌고
메모리는 2GB로 제한했습니다. **디스크 여유가 부족하면 두 DB가 깨집니다**(Oracle은 약 3GB 필요) —
`docker system df`로 확인하고 `docker builder prune` 등으로 공간을 확보하세요.

| DB | 포트 | DB / 서비스 | 계정 |
|---|---|---|---|
| MySQL 8.4 | 23306 | shop | shop |
| MariaDB 11 | 23307 | shop | shop |
| PostgreSQL 16 | 25432 | shop | shop |
| SQL Server 2022 | 21433 | shop | sa |
| Oracle 23ai Free | 21521 | FREEPDB1 (서비스) | app |
| Tibero 7.2.6 (선택) | 28629 | tibero (SID) | app |

비밀번호는 모두 `Sample#2026`. 앱에는 "샘플 (OrbStack)" 폴더로 연결이 등록돼 있습니다(Oracle은 PRD·수동 커밋으로 확인창 테스트용).
정리: `docker compose -f samples/docker-compose.yml --profile tibero down -v`

**Tibero**는 라이선스(유료 또는 TechNet 1개월 데모)가 있어야 기동돼 기본 5종과 분리했습니다(compose 프로필 `tibero`).
TechNet에서 호스트명 `sqltree-tibero`로 데모 라이선스를 받아 `samples/tibero/license.xml`로 두고 `samples/setup.sh tibero`
(자세한 순서: `samples/tibero/README.md`). 같은 shop 데이터를 적재하고, JDBC 드라이버(`tibero7-jdbc-8.jar`)는 이미지에서 꺼내
sqltree 드라이버 폴더에 넣습니다(라이선스가 없어도 드라이버는 설치됨). x86_64 전용 이미지라 Apple Silicon에서는 Rosetta로 돌고,
메모리 4GB 이상을 권장합니다. 라이선스 파일은 `.gitignore`에 있습니다.
