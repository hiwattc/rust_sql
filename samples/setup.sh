#!/usr/bin/env bash
# Starts the 5 sample DBs and waits until all are healthy and loaded, then prints row counts.
#   samples/setup.sh          시작 (이미 떠 있으면 상태 확인만)
#   samples/setup.sh reset    전부 지우고 처음부터 (볼륨 포함)
set -euo pipefail
cd "$(dirname "$0")"
dc() { docker compose -f docker-compose.yml "$@"; }
if [ "${1:-}" = reset ]; then dc down -v --remove-orphans; fi
echo "시작… (처음엔 이미지 다운로드로 몇 분 걸립니다)"
dc up -d --wait --wait-timeout 600 mysql mariadb postgres mssql oracle
dc up mssql-init --exit-code-from mssql-init 2>&1 | grep -E "적재|건너뜀|rror" || true

echo; echo "== 행 수 (customers/products/orders/order_items) =="
Q="SELECT (SELECT COUNT(*) FROM customers),(SELECT COUNT(*) FROM products),(SELECT COUNT(*) FROM orders),(SELECT COUNT(*) FROM order_items)"
printf 'MySQL      '; dc exec -T mysql mysql -ushop -pSample#2026 shop -N -e "$Q" 2>/dev/null | tr '\t' ' '
printf 'MariaDB    '; dc exec -T mariadb mariadb -ushop -pSample#2026 shop -N -e "$Q" 2>/dev/null | tr '\t' ' '
printf 'PostgreSQL '; dc exec -T postgres psql -U shop -d shop -tA -F' ' -c "$Q"
printf 'SQL Server '; dc exec -T mssql /opt/mssql-tools18/bin/sqlcmd -C -S localhost -U sa -P 'Sample#2026' -d shop -h -1 -W -s' ' -Q "SET NOCOUNT ON; $Q"
printf 'Oracle     '; printf "set heading off feedback off pagesize 0\n%s FROM dual;\nexit\n" "$Q" |
  dc exec -T oracle sqlplus -s 'app/"Sample#2026"@//localhost/FREEPDB1' | tr -s ' \t\n' ' '; echo
echo "(정상: 12 10 40 72)"
