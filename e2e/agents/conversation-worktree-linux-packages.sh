#!/usr/bin/env bash
# Invoked by Run e2e scripts for the exact signed Linux x64 release pair.
set -euo pipefail

mode=$1
directory=$2
tag=${FERRY_RELEASE_TAG:?}
deb="Ferry_${tag#v}_amd64.deb"
runner=ferry-runner-x86_64-unknown-linux-gnu

if [[ "$mode" == verify ]]; then
  (
    cd "$directory"
    for asset in "$deb" "$runner"; do
      checksum=$(awk -v asset="$asset" '$2 == asset || $2 == "*" asset { print $1 }' SHA256SUMS.txt)
      [[ "$checksum" =~ ^[a-f0-9]{64}$ ]]
      printf '%s  %s\n' "$checksum" "$asset" | sha256sum --check --strict
    done
  )
  node --input-type=module - "$directory" "$deb" "$runner" <<'JS'
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { verifySignature } from './.github/scripts/runner-manifest.mjs';

const [directory, deb, runner] = process.argv.slice(2);
const { FERRY_RELEASE_TAG: tag, GITHUB_REPOSITORY: repository } = process.env;
const { plugins: { updater: { pubkey } } } = JSON.parse(readFileSync('desktop/tauri.conf.json', 'utf8'));
const read = name => readFileSync(join(directory, name));
function readSigned(name) {
  const bytes = read(name);
  verifySignature(bytes, read(`${name}.sig`).toString('utf8'), pubkey);
  return bytes;
}
readSigned(deb);
const catalog = JSON.parse(readSigned('runner-update.json'));
assert.equal(catalog.schema, 1);
assert.equal(`v${catalog.version}`, tag);
const entry = catalog.targets['x86_64-unknown-linux-gnu'];
const binary = read(runner);
assert.equal(entry.url, `https://github.com/${repository}/releases/download/${tag}/${runner}`);
assert.equal(entry.size, binary.length);
assert.equal(entry.sha256, createHash('sha256').update(binary).digest('hex'));
console.log(`PASS ${tag} installer signature and signed Linux x64 Runner catalog entry`);
JS
  exit
fi

[[ "$mode" == install && "$GITHUB_ACTIONS" == true && $(dpkg --print-architecture) == amd64 ]]
previous=$3
previous_tag=${PREVIOUS_RELEASE:?}
previous_deb="$previous/Ferry_${previous_tag#v}_amd64.deb"
candidate_deb="$directory/$deb"
package=$(dpkg-deb -f "$candidate_deb" Package)
[[ "$package" == "$(dpkg-deb -f "$previous_deb" Package)" ]]
candidate_version=$(dpkg-deb -f "$candidate_deb" Version)
previous_version=$(dpkg-deb -f "$previous_deb" Version)
dpkg --compare-versions "$candidate_version" gt "$previous_version"
if dpkg-query -s "$package" >/dev/null 2>&1; then
  echo "::error::$package already exists before the disposable package test"
  exit 1
fi

evidence="$RUNNER_TEMP/e2e/conversation-worktree-release"
mkdir -p "$evidence"
: > "$evidence/package-matrix.log"
probe=$(mktemp -d "$RUNNER_TEMP/worktree-package.XXXXXX")
pid=
cleanup() {
  if [[ -n "$pid" ]]; then
    kill "$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
  fi
  cat "$evidence/package-matrix.log"
  rm -r -- "$probe"
  sudo dpkg --purge "$package" >/dev/null
}
trap cleanup EXIT

dpkg-deb -x "$candidate_deb" "$directory/package"
chmod +x "$directory/$runner"

install_and_probe() {
  local phase=$1 archive=$2 version=$3 expected=$4 snapshot=$5 server port
  local -a servers
  sudo apt-get install -y --allow-downgrades "$archive"
  [[ "$(dpkg-query -W -f='${db:Status-Status} ${Version}' "$package")" == "installed $version" ]]
  mapfile -t servers < <(dpkg-query -L "$package" | awk '/\/ferry-server$/')
  [[ ${#servers[@]} -eq 1 && -x "${servers[0]}" ]]
  server=${servers[0]}
  cmp "$server" "$snapshot$server"
  sha256sum "$server"

  port=$(node -e 'const server = require("node:net").createServer(); server.listen(0, "127.0.0.1", () => { console.log(server.address().port); server.close(); });')
  FERRY_BIND="127.0.0.1:$port" FERRY_DATA_DIR="$probe/$phase" \
    "$server" > "$evidence/installed-$phase.log" 2>&1 &
  pid=$!
  for attempt in {1..30}; do
    kill -0 "$pid"
    if curl --fail --silent --max-time 1 "http://127.0.0.1:$port/api/status" |
        jq -e --arg version "$expected" '.version == $version' >/dev/null; then
      kill "$pid"
      wait "$pid" || true
      pid=
      echo "PASS $phase: $package $version, installed sidecar bytes and loopback status"
      return
    fi
    sleep 1
  done
  echo "::error::$phase did not report $expected from the installed sidecar"
  return 1
}

{
  sudo apt-get update
  install_and_probe fresh "$candidate_deb" "$candidate_version" "${tag#v}" "$directory/package"
  sudo dpkg --purge "$package"
  install_and_probe baseline "$previous_deb" "$previous_version" "${previous_tag#v}" "$previous/package"
  install_and_probe upgrade "$candidate_deb" "$candidate_version" "${tag#v}" "$directory/package"
  install_and_probe rollback "$previous_deb" "$previous_version" "${previous_tag#v}" "$previous/package"
} > "$evidence/package-matrix.log" 2>&1

mapfile -t servers < <(find "$directory/package" -type f -name ferry-server -executable)
[[ ${#servers[@]} -eq 1 ]]
printf 'FERRY_BINARY=%s\nFERRY_RUNNER_BINARY=%s\n' "${servers[0]}" "$directory/$runner" >> "$GITHUB_ENV"
