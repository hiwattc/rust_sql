#!/usr/bin/env bash
# 대용량 조회 테스트용: 샘플 DB에 big_orders 테이블(기본 100만 행)을 만든다. 여러 번 실행해도 됨(DROP 후 재생성).
#   samples/bigdata.sh                 5개 DB 전부
#   samples/bigdata.sh mysql pg        일부만 (mysql mariadb pg mssql oracle tibero)
#   samples/bigdata.sh tibero          Tibero (기본 대상에는 없음: 라이선스 필요, samples/tibero/README.md)
#   ROWS=200000 samples/bigdata.sh     행 수 변경 (최대 1,000,000)
# 데이터는 DB 안에서 SQL로 생성하므로 네트워크로 행을 보내지 않는다.
set -euo pipefail
cd "$(dirname "$0")"
dc() { docker compose -f docker-compose.yml --profile tibero "$@"; }
N=${ROWS:-1000000}
[ "$N" -ge 1 ] && [ "$N" -le 1000000 ] || { echo "ROWS는 1~1000000"; exit 1; }
targets=("$@"); [ ${#targets[@]} -eq 0 ] && targets=(mysql mariadb pg mssql oracle)

# 0..999999 를 만드는 6자리 숫자 교차 조인 (MySQL/MariaDB/SQL Server 공용)
D="(SELECT 0 d UNION ALL SELECT 1 UNION ALL SELECT 2 UNION ALL SELECT 3 UNION ALL SELECT 4 UNION ALL SELECT 5 UNION ALL SELECT 6 UNION ALL SELECT 7 UNION ALL SELECT 8 UNION ALL SELECT 9)"
SEQ="SELECT a.d + b.d*10 + c.d*100 + e.d*1000 + f.d*10000 + g.d*100000 + 1 AS n FROM $D a CROSS JOIN $D b CROSS JOIN $D c CROSS JOIN $D e CROSS JOIN $D f CROSS JOIN $D g"

mysql_sql="SET NAMES utf8mb4;
DROP TABLE IF EXISTS big_orders;
CREATE TABLE big_orders (
  id INT PRIMARY KEY, customer VARCHAR(30) NOT NULL, category VARCHAR(20) NOT NULL, qty INT NOT NULL,
  amount DECIMAL(12,2) NOT NULL, status VARCHAR(10) NOT NULL, created_at DATETIME NOT NULL, memo VARCHAR(100)
) DEFAULT CHARSET=utf8mb4;
INSERT INTO big_orders
SELECT n, CONCAT('customer_', LPAD(n % 5000, 4, '0')), ELT(n % 5 + 1, '전자', '도서', '의류', '식품', '가구'), n % 10 + 1,
       (n * 37 % 100000) / 100, ELT(n % 4 + 1, 'NEW', 'PAID', 'SHIPPED', 'CANCELLED'),
       TIMESTAMPADD(SECOND, n * 31, '2024-01-01'), CONCAT('샘플 주문 #', n)
FROM ($SEQ) s WHERE n <= $N;
SELECT COUNT(*) FROM big_orders;"

pg_sql="DROP TABLE IF EXISTS big_orders;
CREATE TABLE big_orders (
  id INT PRIMARY KEY, customer VARCHAR(30) NOT NULL, category VARCHAR(20) NOT NULL, qty INT NOT NULL,
  amount NUMERIC(12,2) NOT NULL, status VARCHAR(10) NOT NULL, created_at TIMESTAMP NOT NULL, memo VARCHAR(100)
);
INSERT INTO big_orders
SELECT n, 'customer_' || LPAD((n % 5000)::text, 4, '0'), (ARRAY['전자','도서','의류','식품','가구'])[n % 5 + 1], n % 10 + 1,
       (n * 37 % 100000) / 100.0, (ARRAY['NEW','PAID','SHIPPED','CANCELLED'])[n % 4 + 1],
       TIMESTAMP '2024-01-01' + n * 31 * INTERVAL '1 second', '샘플 주문 #' || n
FROM generate_series(1, $N) n;
ANALYZE big_orders;
SELECT COUNT(*) FROM big_orders;"

mssql_sql="SET NOCOUNT ON;
DROP TABLE IF EXISTS big_orders;
CREATE TABLE big_orders (
  id INT PRIMARY KEY, customer VARCHAR(30) NOT NULL, category NVARCHAR(20) NOT NULL, qty INT NOT NULL,
  amount DECIMAL(12,2) NOT NULL, status VARCHAR(10) NOT NULL, created_at DATETIME2(0) NOT NULL, memo NVARCHAR(100)
);
INSERT INTO big_orders WITH (TABLOCK)
SELECT n, 'customer_' + RIGHT('000' + CAST(n % 5000 AS VARCHAR(4)), 4), CHOOSE(n % 5 + 1, N'전자', N'도서', N'의류', N'식품', N'가구'), n % 10 + 1,
       CAST((n * 37 % 100000) / 100.0 AS DECIMAL(12,2)), CHOOSE(n % 4 + 1, 'NEW', 'PAID', 'SHIPPED', 'CANCELLED'),
       DATEADD(SECOND, n * 31, CAST('2024-01-01' AS DATETIME2(0))), N'샘플 주문 #' + CAST(n AS NVARCHAR(10))
FROM ($SEQ) s WHERE n <= $N;
SELECT COUNT(*) FROM big_orders;"

oracle_sql="set heading off feedback off pagesize 0
whenever sqlerror exit failure
DROP TABLE IF EXISTS big_orders PURGE;
CREATE TABLE big_orders (
  id NUMBER(10) PRIMARY KEY, customer VARCHAR2(30) NOT NULL, category VARCHAR2(20 CHAR) NOT NULL, qty NUMBER(5) NOT NULL,
  amount NUMBER(12,2) NOT NULL, status VARCHAR2(10) NOT NULL, created_at DATE NOT NULL, memo VARCHAR2(100 CHAR)
);
INSERT /*+ APPEND */ INTO big_orders
SELECT n, 'customer_' || LPAD(MOD(n, 5000), 4, '0'), DECODE(MOD(n, 5), 0, '전자', 1, '도서', 2, '의류', 3, '식품', '가구'), MOD(n, 10) + 1,
       MOD(n * 37, 100000) / 100, DECODE(MOD(n, 4), 0, 'NEW', 1, 'PAID', 2, 'SHIPPED', 'CANCELLED'),
       DATE '2024-01-01' + n * 31 / 86400, '샘플 주문 #' || n
FROM (SELECT (a.l - 1) * 1000 + b.l AS n FROM (SELECT LEVEL l FROM dual CONNECT BY LEVEL <= 1000) a,
                                             (SELECT LEVEL l FROM dual CONNECT BY LEVEL <= 1000) b)
WHERE n <= $N;
COMMIT;
EXEC DBMS_STATS.GATHER_TABLE_STATS(USER, 'BIG_ORDERS');
SELECT COUNT(*) FROM big_orders;
exit"

# Tibero: Oracle과 같은 SQL, 단 DROP TABLE IF EXISTS 대신 블록으로 지운다.
tibero_sql=$(printf '%s\n' "$oracle_sql" | sed \
  -e "s|^DROP TABLE IF EXISTS big_orders PURGE;|BEGIN EXECUTE IMMEDIATE 'DROP TABLE big_orders PURGE'; EXCEPTION WHEN OTHERS THEN NULL; END;\\
/|" \
  -e "s|^EXEC \(DBMS_STATS.*;\)$|BEGIN \1 END;\\
/|")

run() {
  local name=$1; shift
  local t0=$SECONDS
  printf '%-11s ' "$name"
  local out
  if out=$("$@" 2>&1); then
    echo "$(echo "$out" | grep -E '^[[:space:]]*[0-9]+[[:space:]]*$' | tail -1 | tr -d ' \t')행 · $((SECONDS - t0))초"
  else
    echo "실패"; echo "$out" | tail -5 | sed 's/^/    /'; return 1
  fi
}

fail=0
echo "big_orders ${N}행 생성…"
for t in "${targets[@]}"; do
  case $t in
    mysql)   run MySQL      dc exec -T mysql mysql --default-character-set=utf8mb4 -ushop -pSample#2026 shop -N -e "$mysql_sql" || fail=1 ;;
    mariadb) run MariaDB    dc exec -T mariadb mariadb --default-character-set=utf8mb4 -ushop -pSample#2026 shop -N -e "$mysql_sql" || fail=1 ;;
    pg)      run PostgreSQL dc exec -T postgres psql -v ON_ERROR_STOP=1 -q -U shop -d shop -tA -c "$pg_sql" || fail=1 ;;
    mssql)   run "SQL Server" sh -c 'printf "%s\n" "$1" | docker compose -f docker-compose.yml exec -T mssql sh -c "cat > /tmp/big.sql && /opt/mssql-tools18/bin/sqlcmd -C -b -f 65001 -S localhost -U sa -P \"Sample#2026\" -d shop -h -1 -W -i /tmp/big.sql"' _ "$mssql_sql" || fail=1 ;;
    oracle)  run Oracle     sh -c 'printf "%s\n" "$1" | docker compose -f docker-compose.yml exec -T -e NLS_LANG=AMERICAN_AMERICA.AL32UTF8 oracle sqlplus -s "app/\"Sample#2026\"@//localhost/FREEPDB1"' _ "$oracle_sql" || fail=1 ;;
    tibero)  run Tibero     sh -c 'printf "%s\n" "$1" | docker compose -f docker-compose.yml --profile tibero exec -T tibero bash -c "source ~/.bashrc; TB_NLS_LANG=UTF8 tbsql -s app/Sample#2026"' _ "$tibero_sql" || fail=1 ;;
    *) echo "알 수 없는 대상: $t (mysql mariadb pg mssql oracle tibero)"; fail=1 ;;
  esac
done
exit $fail
