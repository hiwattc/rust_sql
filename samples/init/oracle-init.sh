#!/bin/bash
# Run by gvenzl/oracle-free on the container's first start: loads the shop schema into APP (FREEPDB1).
set -euo pipefail
printf 'WHENEVER SQLERROR EXIT FAILURE\n@/init/oracle.sql\nEXIT\n' |
  NLS_LANG=AMERICAN_AMERICA.AL32UTF8 sqlplus -s "${APP_USER}/\"${APP_USER_PASSWORD}\"@//localhost/FREEPDB1" >/dev/null
echo "shop 적재 완료"
