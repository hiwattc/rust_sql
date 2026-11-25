#!/usr/bin/env bash
# Builds bridge/dist/jdbc-bridge.jar (Java 11 bytecode, no dependencies). Needs a JDK 11+.
set -euo pipefail
cd "$(dirname "$0")/../bridge"
rm -rf build && mkdir -p build dist
javac --release 11 -encoding UTF-8 -d build $(find src -name '*.java')
printf 'Main-Class: sqltree.bridge.Main\n' > build/MANIFEST.MF
jar --create --file dist/jdbc-bridge.jar --manifest build/MANIFEST.MF -C build sqltree
echo "built bridge/dist/jdbc-bridge.jar"
