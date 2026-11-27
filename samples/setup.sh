#!/usr/bin/env bash
# Starts the 5 sample DBs and waits until all are healthy and loaded, then prints row counts.
#   samples/setup.sh          시작 (이미 떠 있으면 상태 확인만). tibero/license.xml 이 있으면 Tibero도
#   samples/setup.sh reset    전부 지우고 처음부터 (볼륨 포함)
#   samples/setup.sh tibero   Tibero만 (라이선스 필요: samples/tibero/README.md)
set -euo pipefail
cd "$(dirname "$0")"
dc() { docker compose -f docker-compose.yml --profile tibero "$@"; }

TB_IMAGE=tiberoofficial/tibero:7.2.6
TB_JAR=tibero7-jdbc-8.jar

# sqltree's user driver folder (drivers/<kind>/).
driver_dir() {
  case "$(uname -s)" in
    Darwin) echo "$HOME/Library/Application Support/com.sqltree.app/drivers" ;;
    MINGW*|MSYS*|CYGWIN*) echo "${APPDATA}/com.sqltree.app/drivers" ;;
    *) echo "${XDG_DATA_HOME:-$HOME/.local/share}/com.sqltree.app/drivers" ;;
  esac
}

# The JDBC driver ships inside the image's install archive (no license needed for this).
tibero_driver() {
  local dir; dir="$(driver_dir)/tibero"
  if [ -f "$dir/$TB_JAR" ]; then echo "Tibero JDBC 드라이버: 이미 있음 ($dir)"; return; fi
  mkdir -p "$dir"
  docker run --rm --platform linux/amd64 --entrypoint tar "$TB_IMAGE" -xzOf /tmp/tibero.tar.gz "tibero7/client/lib/jar/$TB_JAR" > "$dir/$TB_JAR.part"
  mv "$dir/$TB_JAR.part" "$dir/$TB_JAR"
  echo "Tibero JDBC 드라이버 설치: $dir/$TB_JAR"
}

tibero() {
  tibero_driver
  if [ ! -s tibero/license.xml ]; then
    echo "Tibero: samples/tibero/license.xml 이 없습니다."
    echo "  TechNet(https://technet.tmax.co.kr)에서 호스트명 'sqltree-tibero' 로 데모 라이선스를 받아 그 위치에 두세요."
    echo "  자세한 순서: samples/tibero/README.md"
    return 1
  fi
  echo "Tibero 시작… (처음엔 이미지 다운로드와 DB 생성으로 몇 분 걸립니다)"
  if ! dc up -d --wait --wait-timeout 1200 tibero; then
    echo "Tibero가 뜨지 않았습니다. 최근 로그:"; dc logs --tail 30 tibero
    echo "(라이선스 호스트명이 sqltree-tibero 인지, 만료되지 않았는지 확인하세요)"
    return 1
  fi
  dc exec -T tibero bash /init/tibero-init.sh
  printf 'Tibero     '
  printf "set heading off feedback off pagesize 0\n%s FROM dual;\nexit\n" "$Q" |
    dc exec -T tibero bash -c 'source ~/.bashrc; TB_NLS_LANG=UTF8 tbsql -s "app/Sample#2026"' | tr -s ' \t\n' ' '; echo
}

Q="SELECT (SELECT COUNT(*) FROM customers),(SELECT COUNT(*) FROM products),(SELECT COUNT(*) FROM orders),(SELECT COUNT(*) FROM order_items)"
if [ "${1:-}" = tibero ]; then tibero; if [ -s tibero/license.xml ]; then tibero || true; fi
echo "(정상: 12 10 40 72)"; exit; fi
if [ "${1:-}" = reset ]; then dc down -v --remove-orphans; fi
echo "시작… (처음엔 이미지 다운로드로 몇 분 걸립니다)"
dc up -d --wait --wait-timeout 600 mysql mariadb postgres mssql oracle
dc up mssql-init --exit-code-from mssql-init 2>&1 | grep -E "적재|건너뜀|rror" || true

echo; echo "== 행 수 (customers/products/orders/order_items) =="
printf 'MySQL      '; dc exec -T mysql mysql -ushop -pSample#2026 shop -N -e "$Q" 2>/dev/null | tr '\t' ' '
printf 'MariaDB    '; dc exec -T mariadb mariadb -ushop -pSample#2026 shop -N -e "$Q" 2>/dev/null | tr '\t' ' '
printf 'PostgreSQL '; dc exec -T postgres psql -U shop -d shop -tA -F' ' -c "$Q"
printf 'SQL Server '; dc exec -T mssql /opt/mssql-tools18/bin/sqlcmd -C -S localhost -U sa -P 'Sample#2026' -d shop -h -1 -W -s' ' -Q "SET NOCOUNT ON; $Q"
printf 'Oracle     '; printf "set heading off feedback off pagesize 0\n%s FROM dual;\nexit\n" "$Q" |
  dc exec -T oracle sqlplus -s 'app/"Sample#2026"@//localhost/FREEPDB1' | tr -s ' \t\n' ' '; echo
if [ -s tibero/license.xml ]; then tibero || true; fi
echo "(정상: 12 10 40 72)"
