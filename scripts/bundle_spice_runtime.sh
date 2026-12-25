#!/usr/bin/env bash
# Stage libngspice and trusted XSPICE codemodels into Tauri bundle resources
# with a strict SHA-256 manifest (`manifest.sha256.json`) for zero-setup distribution.
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
OUT_DIR="${1:-$ROOT_DIR/apps/probio-desktop/src-tauri/resources/spice}"
CM_OUT="$OUT_DIR/ngspice"

# What an earlier run left would no longer match the manifest.
find "$OUT_DIR" -type f ! -name README.md -delete 2>/dev/null || true
mkdir -p "$CM_OUT"

find_libngspice() {
  for cand in \
    "${PROBIO_LIBNGSPICE:-}" \
    "/Applications/KiCad/KiCad.app/Contents/PlugIns/sim/libngspice.0.dylib" \
    "/Applications/KiCad.app/Contents/PlugIns/sim/libngspice.0.dylib" \
    "/Applications/KiCad/KiCad.app/Contents/PlugIns/sim/libngspice.dylib" \
    "/Applications/KiCad.app/Contents/PlugIns/sim/libngspice.dylib" \
    "/opt/homebrew/lib/libngspice.dylib" \
    "/usr/local/lib/libngspice.dylib" \
    "/usr/lib/x86_64-linux-gnu/libngspice.so.0" \
    "/usr/lib/libngspice.so.0" \
    "/usr/lib/libngspice.so"; do
    if [[ -n "$cand" && -f "$cand" ]]; then
      echo "$cand"
      return 0
    fi
  done
  return 1
}

find_codemodel_dir() {
  for cand in \
    "${PROBIO_XSPICE_DIR:-}" \
    "/Applications/KiCad/KiCad.app/Contents/PlugIns/sim/ngspice" \
    "/Applications/KiCad.app/Contents/PlugIns/sim/ngspice" \
    "/opt/homebrew/lib/ngspice" \
    "/usr/local/lib/ngspice" \
    "/usr/lib/x86_64-linux-gnu/ngspice" \
    "/usr/lib/ngspice"; do
    if [[ -n "$cand" && -d "$cand" ]]; then
      echo "$cand"
      return 0
    fi
  done
  return 1
}

sha256_file() {
  if command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$1" | awk '{print $1}'
  else
    sha256sum "$1" | awk '{print $1}'
  fi
}

LIB_SRC="$(find_libngspice)" || {
  echo "error: libngspice not found; install KiCad or ngspice or set PROBIO_LIBNGSPICE" >&2
  exit 1
}
CM_SRC="$(find_codemodel_dir)" || {
  echo "error: XSPICE codemodels directory not found; set PROBIO_XSPICE_DIR" >&2
  exit 1
}

LIB_NAME="$(basename "$LIB_SRC")"
cp -L "$LIB_SRC" "$OUT_DIR/$LIB_NAME"
chmod u+w "$OUT_DIR/$LIB_NAME"
case "$LIB_NAME" in
  *.dylib)
    # It must not name the folder it was built in. A changed library has to be signed again.
    install_name_tool -id "@rpath/$LIB_NAME" "$OUT_DIR/$LIB_NAME"
    codesign --force --sign - "$OUT_DIR/$LIB_NAME"
    ;;
  *.dll)
    # The libraries it needs itself are beside it.
    cp -n "$(dirname "$LIB_SRC")"/*.dll "$OUT_DIR/"
    ;;
esac
LIB_SHA="$(sha256_file "$OUT_DIR/$LIB_NAME")"

CM_JSON=""
for cm in digital.cm analog.cm spice2poly.cm table.cm xtradev.cm xtraevt.cm; do
  if [[ -f "$CM_SRC/$cm" ]]; then
    cp -L "$CM_SRC/$cm" "$CM_OUT/$cm"
    CM_SHA="$(sha256_file "$CM_OUT/$cm")"
    if [[ -n "$CM_JSON" ]]; then
      CM_JSON="$CM_JSON,"
    fi
    CM_JSON="$CM_JSON
    { \"filename\": \"$cm\", \"sha256\": \"$CM_SHA\" }"
  fi
done

cat > "$OUT_DIR/manifest.sha256.json" <<EOF
{
  "schema_version": 1,
  "libngspice": {
    "filename": "$LIB_NAME",
    "sha256": "$LIB_SHA"
  },
  "codemodels": [$CM_JSON
  ]
}
EOF

echo "Staged verified SPICE runtime in $OUT_DIR ($LIB_NAME + XSPICE codemodels)"
