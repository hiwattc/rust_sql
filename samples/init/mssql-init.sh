#!/bin/bash
# Creates the shop database on the sample SQL Server once (skipped when the tables already exist).
set -euo pipefail
SQL=(/opt/mssql-tools18/bin/sqlcmd -C -S mssql -U sa -P "$SA_PASSWORD" -b)
if [ "$("${SQL[@]}" -h -1 -W -Q "SET NOCOUNT ON; SELECT CASE WHEN DB_ID('shop') IS NOT NULL AND OBJECT_ID('shop.dbo.customers') IS NOT NULL THEN 1 ELSE 0 END")" = "1" ]; then
  echo "shop 이미 있음 — 건너뜀"; exit 0
fi
"${SQL[@]}" -Q "IF DB_ID('shop') IS NOT NULL DROP DATABASE shop; CREATE DATABASE shop"
"${SQL[@]}" -f 65001 -i /init/mssql.sql -o /dev/null
echo "shop 적재 완료"
