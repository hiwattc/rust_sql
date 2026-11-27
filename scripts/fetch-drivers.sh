#!/usr/bin/env bash
# Stages the JDBC drivers that go into the installer: bridge/dist/drivers/<kind>/*.jar.
# The list (kind → Maven Central paths) is read from src-tauri/src/drivers.rs, so versions live in
# one place. Each jar is checked against Maven's SHA-1; already-staged jars are not downloaded again.
# Only drivers with a Maven path are bundled (open licenses + Oracle's free-use terms); Tibero's
# jar is not redistributable and stays out — users add it through 드라이버 관리 > jar 추가.
set -euo pipefail
cd "$(dirname "$0")/.."
MAVEN=https://repo1.maven.org/maven2/
OUT=bridge/dist/drivers
CACHE="${SQLTREE_DRIVER_CACHE:-$HOME/.cache/sqltree-drivers}"
mkdir -p "$OUT" "$CACHE"

# "kind path" lines from the DRIVERS table.
list=$(awk '
  /^pub const DRIVERS/ { on = 1 }
  on && /^\];/ { on = 0 }
  on && /kind: "/ { match($0, /kind: "[a-z]+"/); kind = substr($0, RSTART + 7, RLENGTH - 8) }
  on && /maven: / { m = 1 }
  on && m && /\.jar"/ { while (match($0, /"[^"]+\.jar"/)) { print kind, substr($0, RSTART + 1, RLENGTH - 2); $0 = substr($0, RSTART + RLENGTH) } }
  on && /\]/ { m = 0 }
' src-tauri/src/drivers.rs)
[ -n "$list" ] || { echo "drivers.rs에서 드라이버 목록을 찾지 못했습니다" >&2; exit 1; }

sha1() { if command -v sha1sum >/dev/null; then sha1sum "$1" | cut -d' ' -f1; else shasum -a 1 "$1" | cut -d' ' -f1; fi; }

# Only what the catalog lists: a fresh folder each time (old versions and stray jars drop out).
rm -rf "$OUT.tmp" && mkdir -p "$OUT.tmp"
while read -r kind path; do
  name=${path##*/}
  cached="$CACHE/$name"
  want=$(curl -fsSL "$MAVEN$path.sha1" | tr -dc '0-9a-f' | cut -c1-40)
  if [ ! -f "$cached" ] || [ "$(sha1 "$cached")" != "$want" ]; then
    echo "받는 중: $name"
    curl -fsSL -o "$cached.part" "$MAVEN$path"
    got=$(sha1 "$cached.part")
    [ "$got" = "$want" ] || { echo "체크섬 불일치: $name ($got != $want)" >&2; rm -f "$cached.part"; exit 1; }
    mv "$cached.part" "$cached"
  fi
  mkdir -p "$OUT.tmp/$kind"
  cp "$cached" "$OUT.tmp/$kind/"
  echo "$name  ${MAVEN}${path}" >> "$OUT.tmp/$kind/SOURCES.txt"
done <<< "$list"
cp scripts/drivers-NOTICE.txt "$OUT.tmp/NOTICE.txt"
cp -R scripts/licenses "$OUT.tmp/licenses"
rm -rf "$OUT" && mv "$OUT.tmp" "$OUT"
echo "드라이버 준비: $OUT ($(find "$OUT" -name '*.jar' | wc -l | tr -d ' ')개, $(du -sh "$OUT" | cut -f1))"
