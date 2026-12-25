#!/usr/bin/env bash
# Installs what package.sh built, as a user would, and simulates a board with it. It must do that
# with only what the installer brought, so what the build used is put out of reach.
set -euo pipefail

cd "$(dirname "$0")/.."
board="$PWD/crates/probio-sim/tests/everyday_parts.kicad_sch"
work="$(mktemp -d)"
cp "$board" "$work/board.kicad_sch"
built="$(ls -d target/*/release/bundle | head -1)"
built="$PWD/$built"
unset PROBIO_LIBNGSPICE PROBIO_XSPICE_DIR
cd "$work"

try() {
  echo "== $*"
  "$@" doctor | tee doctor.txt
  if grep -q "not found$\|MISSING\|target/" doctor.txt; then
    echo "Error: $1 uses what was here before, or misses something: $(tr -s ' \n' ' ' < doctor.txt)"
    exit 1
  fi
  "$@" review board.kicad_sch > said.txt || { cat said.txt; exit 1; }
  # A regulator that is simulated, and the current through it.
  grep "BUCK  4.99. V, 99.9. mA" said.txt || { cat said.txt; echo "Error: not what it should say"; exit 1; }
}

case "$(uname)" in
  Darwin)
    hdiutil attach -nobrowse -readonly -mountpoint "$work/image" "$built"/dmg/*.dmg < /dev/null > /dev/null
    cp -R "$work/image/Probio.app" "$work/"
    hdiutil detach "$work/image" > /dev/null
    codesign --verify --deep --strict "$work/Probio.app"
    in_app="$work/Probio.app/Contents/MacOS/probio"
    try "$in_app"
    # Also as a Mac with an Intel processor runs it, where that is possible.
    if lipo -archs "$in_app" | grep -q x86_64 && arch -x86_64 /usr/bin/true 2> /dev/null; then
      try arch -x86_64 "$in_app"
    fi
    ;;
  Linux)
    sudo apt-get install -y "$built"/deb/*.deb > /dev/null
    try /usr/bin/probio
    chmod +x "$built"/appimage/*.AppImage
    "$built"/appimage/*.AppImage --appimage-extract > /dev/null
    try "$work/squashfs-root/usr/bin/probio"
    ;;
  *)
    setup="$(cygpath -w "$(ls "$built"/nsis/*.exe | head -1)")"
    powershell -Command "Start-Process -Wait -FilePath '$setup' -ArgumentList '/S'"
    ls "$LOCALAPPDATA/Probio"
    try "$(cygpath "$LOCALAPPDATA")/Probio/probio.exe"
    ;;
esac
echo "It works."
