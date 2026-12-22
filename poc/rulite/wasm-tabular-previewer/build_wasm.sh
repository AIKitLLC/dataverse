#!/usr/bin/env bash
# Reproducibly rebuild pkg-web/ from pinned AIKitLLC/rul-sqlite commit
# 51e2ce9ec78bc003a97ba8c9ca7770ad9a7b92cf (v0.3.0) and verify the
# <= 133,000-byte gzip -9 WASM budget.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
RUL_SQLITE_REV="51e2ce9ec78bc003a97ba8c9ca7770ad9a7b92cf"
TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

echo "Cloning AIKitLLC/rul-sqlite @ ${RUL_SQLITE_REV}..."
git clone --quiet https://github.com/AIKitLLC/rul-sqlite "${TMP_DIR}/rul-sqlite"
git -C "${TMP_DIR}/rul-sqlite" checkout --quiet "${RUL_SQLITE_REV}"

echo "Building rul-sqlite-wasm (--target web, +simd128)..."
bash "${TMP_DIR}/rul-sqlite/wasm/build.sh"

echo "Checking WASM size budget (<= 419,000 raw / <= 133,000 gzip -9)..."
python3 "${TMP_DIR}/rul-sqlite/wasm/check_size.py" \
  "${TMP_DIR}/rul-sqlite/wasm/pkg-web/rul_sqlite_wasm_bg.wasm"

mkdir -p "${SCRIPT_DIR}/pkg-web"
cp \
  "${TMP_DIR}/rul-sqlite/wasm/pkg-web/rul_sqlite_wasm.js" \
  "${TMP_DIR}/rul-sqlite/wasm/pkg-web/rul_sqlite_wasm_bg.wasm" \
  "${TMP_DIR}/rul-sqlite/wasm/pkg-web/rul_sqlite_wasm.d.ts" \
  "${TMP_DIR}/rul-sqlite/wasm/pkg-web/rul_sqlite_wasm_bg.wasm.d.ts" \
  "${SCRIPT_DIR}/pkg-web/"

echo "Updated ${SCRIPT_DIR}/pkg-web/"
