#!/bin/bash
# Loads the shop schema into APP once (run by samples/setup.sh inside the Tibero container).
# The SQL is the Oracle sample's: Tibero accepts the same syntax.
set -euo pipefail
source ~/.bashrc 2>/dev/null || true
export TB_SID="${TB_SID:-tibero}" TB_NLS_LANG=UTF8
login="app/Sample#2026"
n=$(printf "set heading off feedback off pagesize 0\nSELECT COUNT(*) FROM user_tables WHERE table_name = 'CUSTOMERS';\nexit\n" | tbsql -s "$login" | tr -dc '0-9')
if [ "${n:-0}" != "0" ]; then
  echo "shop 이미 적재됨 (건너뜀)"
  exit 0
fi
{ echo "WHENEVER SQLERROR EXIT FAILURE"; cat /init/oracle.sql; echo "exit"; } | tbsql -s "$login" >/tmp/shop-load.log 2>&1 || { tail -20 /tmp/shop-load.log; exit 1; }
echo "shop 적재 완료"
