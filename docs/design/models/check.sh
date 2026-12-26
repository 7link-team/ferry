#!/usr/bin/env bash
# The failover rules must hold in every explored order of failures, and the
# model must notice each rule that is taken away.
set -euo pipefail
cd "$(dirname "$0")"
out=$(mktemp -d)
trap 'rm -rf "$out"' EXIT
rustc -O --edition 2021 -o "$out/failover" failover.rs
"$out/failover" "" 1 0 3 1
broken() {
  local status=0
  "$out/failover" "$@" > "$out/$1.txt" || status=$?
  if [ "$status" != 1 ]; then echo "without '$1' the model found nothing (exit $status)"; return 1; fi
  echo "caught without $1: $(sed -n 1p "$out/$1.txt")"
}
for rule in one-report leaving-barrier leaving-first report-floor activation-barrier keep-old-copy new-round step-down; do broken "$rule" 1 0 3 1; done
for rule in durable-refusal open-barrier listed-only; do broken "$rule" 1 1 3 0; done
broken lineage 2 0 3 0
