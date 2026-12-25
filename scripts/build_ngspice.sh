#!/usr/bin/env bash
# Builds the ngspice library and its code models for the installers of Probio, from the source its
# makers release. On a Mac they are for both kinds of processor and for macOS 12, whatever this one
# has. Then bundle_spice_runtime.sh puts them where the installer takes them from.
#   build_ngspice.sh [folder]
set -euo pipefail

VERSION=47
SHA=894e649651f1838a14095e5a5439e7d3aa63e87ede14d283173fda4fcdef675f
ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
OUT="${1:-$ROOT_DIR/target/ngspice}"
rm -rf "$OUT"
mkdir -p "$OUT/work"
OUT="$(cd "$OUT" && pwd)"

cd "$OUT/work"
curl -sSfL --retry 3 -o source.tar.gz \
  "https://downloads.sourceforge.net/project/ngspice/ng-spice-rework/$VERSION/ngspice-$VERSION.tar.gz"
if command -v shasum >/dev/null; then sum="shasum -a 256"; else sum=sha256sum; fi
echo "$SHA  source.tar.gz" | $sum -c -
tar xzf source.tar.gz
cd "ngspice-$VERSION"

for_all=""
if [[ "$(uname)" == Darwin ]]; then
  export MACOSX_DEPLOYMENT_TARGET=12.0
  for_all="-arch arm64 -arch x86_64"
fi
CFLAGS="-O2 $for_all" CXXFLAGS="-O2 $for_all" LDFLAGS="$for_all" \
  ./configure --prefix="$OUT" --with-ngshared --enable-cider --disable-openmp \
  --disable-dependency-tracking > configure.txt
make -j"$(getconf _NPROCESSORS_ONLN)" > make.txt 2>&1 || { tail -40 make.txt; exit 1; }
make install > install.txt
cd "$OUT" && rm -r work
ls -l lib lib/ngspice
