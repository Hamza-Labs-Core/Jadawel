#!/usr/bin/env bash
# SPDX-License-Identifier: MPL-2.0
# Runs the tests just as they are given and ends with their exit code. If any of
# them fail, what they said comes once more at the end, where the log is read
# first: there can be thousands of lines after the test that failed.
set -uo pipefail

log=$(mktemp "$RUNNER_TEMP/tests.XXXXXX")
"$@" 2>&1 | tee "$log"
status=${PIPESTATUS[0]}
if [ "$status" -ne 0 ]; then
  echo
  echo "===== What failed (exit code $status) ====="
  # From the list of failures of each test program to its result.
  awk '
    { sub(/\r$/, "") }
    /^failures:$/ { shown = 1 }
    shown || /^test result: FAILED/ || /process didn.t exit successfully/ { print }
    /^test result: / { shown = 0 }
  ' "$log" | tail -n 1500
  echo "===== The last lines ====="
  tail -n 30 "$log"
fi
exit "$status"
