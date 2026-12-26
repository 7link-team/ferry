#!/usr/bin/env bash
# The failover rules must hold in every explored order of failures, and the
# model must notice each rule that is taken away. Bounds: writes, crashes,
# epochs, destroyed hosts. Needs about 3 GB of memory per process.
set -euo pipefail
cd "$(dirname "$0")"
out=$(mktemp -d)
trap 'rm -rf "$out"' EXIT
rustc -O --edition 2021 -o "$out/failover" failover.rs
export out
check() {
  local expected=$1 rule=$2 status=0; shift 2
  "$out/failover" "$rule" "$@" > "$out/$rule$1$2$3$4.txt" || status=$?
  sed -n 1p "$out/$rule$1$2$3$4.txt" | cut -c1-200
  # A search that ends early proves nothing.
  if [ "$expected" = 0 ] && [ "$(grep -oE '[0-9]+ states' "$out/$rule$1$2$3$4.txt" | cut -d' ' -f1)" -lt 3000000 ]; then
    echo "too few states at $*"; return 1
  fi
  [ "$status" = "$expected" ] || { echo "rules without '$rule' at $*: exit $status, expected $expected"; return 1; }
}
export -f check
{
  for bounds in "1 0 3 1" "1 1 3 0" "2 0 3 0"; do echo "0 none $bounds"; done
  for rule in cancel-leaving new-round step-down one-report leaving-barrier leaving-first report-floor activation-barrier keep-old-copy; do echo "1 $rule 1 0 3 1"; done
  for rule in durable-refusal open-barrier listed-only; do echo "1 $rule 1 1 3 0"; done
  for rule in record-before-promotion record-before-receiving; do echo "1 $rule 2 1 3 0"; done
  echo "1 lineage 2 0 3 0"
  echo "1 attempt-number 2 0 2 0"
} | xargs -P "${JOBS:-3}" -I{} bash -c 'check {}'
