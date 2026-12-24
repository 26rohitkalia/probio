#!/bin/bash
# report-failures.sh <title> <command...>
# Runs the command. If it fails, shows what failed on the run's page, readable without the log.
set -uo pipefail
title=$1; shift
"$@" 2>&1 | tee failures.log && exit 0
report=$(grep -aE "panicked at|FAIL|^error|✗|Error:" -A6 failures.log | grep -avE "^--$|RUST_BACKTRACE|\.\.\. ok$|^PASS" | cut -c1-600 | head -c 12000)
[ -n "$report" ] || report=$(tail -30 failures.log | cut -c1-600)
# awk, as macOS's old bash handles quotes in replacements differently.
report=$(printf '%s\n' "$report" | tr -d '\r' | sed 's/%/%25/g' | awk '{printf "%s%%0A", $0}')
printf '%s\n' "::error title=$title::$report"
exit 1
