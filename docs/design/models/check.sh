#!/usr/bin/env bash
# The failover rules must hold in every explored order of failures, and the
# model must notice each rule that is taken away.
set -euo pipefail
cd "$(dirname "$0")"
out=$(mktemp -d)
trap 'rm -rf "$out"' EXIT
rustc -O --edition 2021 -o "$out/failover" failover.rs
"$out/failover" "" 2 2 3 1
for rule in one-report removal-barrier stale-history report-floor durable-refusal open-barrier join-refusal; do
  status=0
  "$out/failover" "$rule" 2 1 3 1 > "$out/$rule.txt" || status=$?
  if [ "$status" != 1 ]; then echo "without '$rule' the model found nothing (exit $status)"; exit 1; fi
  echo "caught without $rule: $(sed -n 1p "$out/$rule.txt")"
done
