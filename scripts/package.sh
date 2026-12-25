#!/usr/bin/env bash
# Builds the installer of Probio for this computer. Everything it needs is inside: the program that
# simulates, ngspice and the command line. On a Mac with both Rust targets it runs on both kinds.
#   package.sh      (first: build_ngspice.sh, or set PROBIO_LIBNGSPICE and PROBIO_XSPICE_DIR)
set -euo pipefail

TAURI_CLI=2.13.1
cd "$(dirname "$0")/.."
desktop=apps/probio-desktop/src-tauri
ngspice="$PWD/target/ngspice/lib"
if [[ -z "${PROBIO_LIBNGSPICE:-}" && -d "$ngspice" ]]; then
  PROBIO_LIBNGSPICE="$(ls "$ngspice"/libngspice.0.dylib "$ngspice"/libngspice.so.0 2>/dev/null | head -1 || true)"
  export PROBIO_LIBNGSPICE PROBIO_XSPICE_DIR="$ngspice/ngspice"
fi
# Builds that are not for an installer use the ngspice of this computer.
clean_up() {
  find "$desktop/resources/spice" -type f ! -name README.md -delete
  rm -rf target/debug/spice target/release/spice
}
trap clean_up EXIT
scripts/bundle_spice_runtime.sh

host="$(rustc -vV | sed -n 's/^host: //p')"
targets=("$host") bundle="$host"
if [[ "$(uname)" == Darwin ]]; then
  export MACOSX_DEPLOYMENT_TARGET=12.0
  libraries="$(rustc --print sysroot)/lib/rustlib"
  if [[ -d "$libraries/x86_64-apple-darwin" && -d "$libraries/aarch64-apple-darwin" ]]; then
    targets=(aarch64-apple-darwin x86_64-apple-darwin) bundle=universal-apple-darwin
  fi
fi

exe=""; [[ "$host" == *windows* ]] && exe=.exe
mkdir -p "$desktop/binaries"
for name in probio-sim-worker probio; do
  package=$name; [[ $name == probio ]] && package=probio-cli
  made=()
  for target in "${targets[@]}"; do
    cargo build --release --locked --target "$target" -p "$package"
    cp "target/$target/release/$name$exe" "$desktop/binaries/$name-$target$exe"
    made+=("$desktop/binaries/$name-$target$exe")
  done
  if [[ "$bundle" == universal* ]]; then
    lipo -create -output "$desktop/binaries/$name-$bundle" "${made[@]}"
  fi
done

(cd "$desktop" &&
  npx --yes "@tauri-apps/cli@$TAURI_CLI" build --config tauri.installer.json --target "$bundle" "$@")

# The tool that makes the AppImage changes every library it finds, and Probio does not load one that
# is not as it was. Put them back: an AppImage is a program with a squashfs image after it.
for image in "$PWD/target/$bundle/release/bundle/appimage"/*.AppImage; do
  [[ -f "$image" ]] || continue
  parts="$(mktemp -d)"
  start="$("$image" --appimage-offset)"
  head -c "$start" "$image" > "$parts/new"
  packed="$(unsquashfs -s -o "$start" "$image" | sed -n 's/^Compression //p')"
  unsquashfs -q -o "$start" -d "$parts/root" "$image" > /dev/null
  spice="$parts/root/usr/lib/Probio/spice"
  [[ -d "$spice" ]] || { echo "Error: the AppImage has no $spice"; exit 1; }
  cp -R "$desktop/resources/spice/." "$spice/"
  mksquashfs "$parts/root" "$parts/files" -root-owned -noappend -quiet -no-progress -comp "$packed"
  cat "$parts/files" >> "$parts/new"
  chmod +x "$parts/new"
  mv "$parts/new" "$image"
  rm -r "$parts"
done
find "target/$bundle/release/bundle" -maxdepth 2 \( -name "*.dmg" -o -name "*.deb" -o -name "*.AppImage" -o -name "*.exe" \) -exec ls -lh {} +
