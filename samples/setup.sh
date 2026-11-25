#!/usr/bin/env bash
# Loads the sample data into SQL Server and Oracle (they have no init folder). Run after `up -d`.
set -euo pipefail
cd "$(dirname "$0")"
C="docker compose -f docker-compose.yml"
echo "SQL Server 대기…"
until $C exec -T mssql /opt/mssql-tools18/bin/sqlcmd -C -S localhost -U sa -P 'Sample#2026' -Q "SELECT 1" >/dev/null 2>&1; do sleep 2; done
$C exec -T mssql /opt/mssql-tools18/bin/sqlcmd -C -S localhost -U sa -P 'Sample#2026' -Q "IF DB_ID('shop') IS NULL CREATE DATABASE shop"
$C exec -T mssql /opt/mssql-tools18/bin/sqlcmd -C -S localhost -U sa -P 'Sample#2026' -f 65001 -b -i /init/mssql.sql >/dev/null && echo "SQL Server 완료"
echo "Oracle 대기…"
until $C logs oracle 2>&1 | grep -q "DATABASE IS READY TO USE"; do sleep 3; done
printf 'WHENEVER SQLERROR EXIT FAILURE\n@/init/oracle.sql\nEXIT\n' | $C exec -T -e NLS_LANG=AMERICAN_AMERICA.AL32UTF8 oracle sqlplus -s 'app/"Sample#2026"@FREEPDB1' >/dev/null && echo "Oracle 완료"
