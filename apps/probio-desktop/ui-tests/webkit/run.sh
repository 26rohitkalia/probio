#!/bin/bash
# Check the desktop UI in WebKit with real schematics and a stand-in simulator (macOS only, no installs).
#   run.sh                  all checks
#   run.sh sheets labels    only these files from checks/
#   SHOTS=dir run.sh visual also save screenshots
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
repo="$(cd "$here/../../../.." && pwd)"
tmp="$(mktemp -d)"
server=
trap '[ -z "$server" ] || { kill "$server"; wait "$server"; } 2>/dev/null || true; rm -rf "$tmp"' EXIT

boards="$repo/crates/probio-sim/tests/wild_kicad_corpus"
cargo build -q -p probio-desktop --example dump_schematic --example share_page --manifest-path "$repo/Cargo.toml"
dump="${CARGO_TARGET_DIR:-$repo/target}/debug/examples/dump_schematic"
while read -r name source; do "$dump" "$source" > "$tmp/doc_$name.json"; done <<LIST
rc rc-mosfet
buck buck-12v-5v
esp $boards/06_olimex_esp32_poe/ESP32-PoE_Rev_M2.kicad_sch
hub $boards/05_kicad_stickhub/StickHub.kicad_sch
amp $boards/03_kicad_complex_hierarchy/ampli_ht.kicad_sch
hier $boards/03_kicad_complex_hierarchy/complex_hierarchy.kicad_sch
mixer $boards/04_kicad_multichannel_mixer/multichannel_mixer.kicad_sch
LIST

"$(dirname "$dump")/share_page" "$boards/03_kicad_complex_hierarchy/complex_hierarchy.kicad_sch" > "$tmp/doc_shared.html"

swiftc -O "$here/harness.swift" -o "$tmp/harness"
python3 "$here/serve.py" "$here/../../ui" "$tmp" "$tmp/port" & server=$!
until [ -s "$tmp/port" ]; do sleep 0.1; done

[ $# -gt 0 ] || set -- $(cd "$here/checks" && ls ./*.js | sed 's#^\./##; s#\.js$##')
[ -z "${SHOTS:-}" ] || mkdir -p "$SHOTS"
status=0
# One at a time: hidden windows competing for the CPU slow animations enough to fail checks.
for check in "$@"; do
  "$tmp/harness" "$(cat "$tmp/port")" "$here/helpers.js" "$here/checks/$check.js" ${SHOTS:+"$SHOTS"} || status=1
done
exit $status
