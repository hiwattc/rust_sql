# sqltree

JDBC 기반 SQL 쿼리 툴. Tauri v2 + Rust + Vite/TypeScript(vanilla) + CodeMirror 6, DB 접속은 Java JDBC 브리지(`bridge/`).
배포 대상은 Windows·macOS. 구조와 기능은 `README.md`.

## 규칙
- DB 접속은 반드시 JDBC 브리지를 거친다 (Rust 네이티브 DB 드라이버 추가 금지). 브리지는 외부 의존성 없이 Java 11 바이트코드로 유지.
- 실행되는 모든 SQL은 `guard::analyze` → `Db::check`를 통과해야 한다. 편집기와 MCP가 같은 규칙을 쓴다. 규칙을 바꾸면 `guard.rs` 테스트를 추가.
- 비밀번호는 로그·에러·설정 파일·MCP 응답에 평문으로 남기지 않는다. 저장은 마스터 비밀번호로 암호화한 `vault.json`(`secrets.rs`: PBKDF2-SHA256 + AES-256-GCM, `ring`)과 메모리만. 마스터 비밀번호·키는 디스크에 쓰지 않는다. OS 키체인은 예전 저장분 가져오기에만 쓴다.
- 에러는 `AppError { user_message, detail }` — 사용자 메시지는 한국어.
- 색은 `src/themes.ts`의 CSS 변수만 쓴다 (10개 테마 모두에서 보이도록). 새 색이 필요하면 모든 테마에 추가.
- CDN·외부 리소스 금지 (폰트 번들). Windows 전용/맥 전용 코드는 cfg로 감싼다.

## 확인 명령
- `npm run bridge` (브리지 jar 빌드)
- `cd src-tauri && cargo clippy --all-targets && cargo test --lib`
- `npx tsc --noEmit`
- 실DB: `SMOKE_PG="host:port/db user" SMOKE_PG_PW=... cargo run --example smoke` (src-tauri에서)
