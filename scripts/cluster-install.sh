#!/bin/sh
set -eu
fail() { printf '%s\n' "$*" >&2; exit 1; }

[ "$#" -ge 2 ] || fail 'Usage: cluster-install.sh OWNER/REPOSITORY vVERSION [start options]'
repository=$1
tag=$2
shift 2
printf '%s\n' "$repository" | grep -Eq '^[A-Za-z0-9_-]+/[A-Za-z0-9_.-]+$' || fail 'Use OWNER/REPOSITORY'
printf '%s\n' "$tag" | grep -Eq '^v[0-9]+\.[0-9]+\.[0-9]+(-[A-Za-z0-9.-]+)?$' || fail 'Use a versioned release tag'
for arg do
    case "$arg" in --join|--join=*|--token|--token=*|--foreground|--foreground=*) fail 'Use this installer for the first host as a system service' ;; esac
done
[ "$(id -u)" -eq 0 ] || fail 'Run the installer as root'
command -v curl >/dev/null || fail 'curl is required'
command -v node >/dev/null || fail 'Node.js is required to verify the release signature'

case "$(uname -s)/$(uname -m)" in
    Linux/x86_64) target=x86_64-unknown-linux-gnu ;;
    Linux/aarch64|Linux/arm64) target=aarch64-unknown-linux-gnu ;;
    *) fail 'This installation requires Linux on amd64 or arm64' ;;
esac

checkout=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
umask 077
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
trap 'exit 1' HUP INT TERM
release="https://github.com/$repository/releases/download/$tag"
artifact="ferry-runner-$target"
fetch() {
    curl --fail --silent --show-error --location --max-redirs 5 \
        --proto '=https' --proto-redir '=https' --output "$stage/$1" "$release/$1"
}

fetch runner-update.json
fetch runner-update.json.sig
fetch "$artifact"

node --input-type=module - "$checkout" "$stage" "$target" "$(printf '%s' "$tag" | cut -c2-)" "$artifact" <<'JS'
import { createHash } from 'node:crypto';
import { readFileSync, statSync } from 'node:fs';
import { pathToFileURL } from 'node:url';
const [, , checkout, stage, target, version, artifact] = process.argv;
const { verifySignature } = await import(pathToFileURL(checkout + '/.github/scripts/runner-manifest.mjs'));
const config = JSON.parse(readFileSync(checkout + '/desktop/tauri.conf.json', 'utf8'));
const bytes = readFileSync(stage + '/runner-update.json');
verifySignature(bytes, readFileSync(stage + '/runner-update.json.sig', 'utf8'), config.plugins.updater.pubkey);
const catalog = JSON.parse(bytes);
const expected = catalog.targets?.[target];
const path = stage + '/' + artifact;
if (catalog.schema !== 1 || catalog.version !== version || !expected ||
    statSync(path).size !== expected.size ||
    createHash('sha256').update(readFileSync(path)).digest('hex') !== expected.sha256) {
  throw new Error('The signed release does not match this platform, version or binary');
}
JS

chmod 700 "$stage/$artifact"
"$stage/$artifact" cluster start "$@"
