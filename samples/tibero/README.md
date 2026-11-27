# Tibero 샘플

Tibero는 라이선스(유료 또는 1개월 데모)가 있어야 기동됩니다. 라이선스 파일은 저장소에 넣지 않습니다.

1. [TmaxTibero TechNet](https://technet.tmax.co.kr)에 가입 → 데모 라이선스 신청
   - 제품: Tibero 7, OS: Linux x86_64
   - **호스트명: `sqltree-tibero`** (컨테이너 호스트명과 같아야 기동됩니다)
2. 받은 파일을 이 폴더에 `license.xml` 로 저장
3. `samples/setup.sh tibero`
   - 처음엔 이미지(약 1.2GB)를 받고 DB를 만드느라 몇 분 걸립니다 (Apple Silicon은 Rosetta로 실행).
   - shop 샘플 데이터(고객 12, 상품 10, 주문 40, 주문 항목 72)를 적재하고,
     JDBC 드라이버(tibero7-jdbc-8.jar)를 sqltree 드라이버 폴더에 넣습니다.

sqltree 연결: Tibero · `127.0.0.1:28629` · DB(SID) `tibero` · `app` / `Sample#2026`

대용량 테스트: `samples/bigdata.sh tibero` (big_orders 100만 행)
