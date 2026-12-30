#!/usr/bin/env bash
set -euo pipefail

mode=$1
assets=$2
receipt=$3
sha=$4
tag=$5
artifact=$6
previous_tag=$7

# This release has a signed OCI index but predates signed cluster catalogs.
[[ "$previous_tag" == v0.20.0-alpha ]]
readonly previous_sha=318d04ec7dd69e7202a5034714bf97605dbb1213
readonly previous_index=sha256:a693d2f130c819bb8fe81b0cefbf8765c3e5ca73c4c1b5f4c7f0c41d52cb6fb5
readonly previous_manifest=sha256:b46268b2a808ea98cba3b180d8232b5242c97181d2041fb41a20509938e57657
readonly repository="ghcr.io/${GITHUB_REPOSITORY,,}-server"
readonly previous_image="$repository@$previous_index"
server_image=$(jq -er '.cluster.server_image' "$assets/cluster-update.json")
[[ "$server_image" =~ ^"$repository"@sha256:[a-f0-9]{64}$ ]]
checksums_sha256=$(sha256sum "$assets/SHA256SUMS.txt" | cut -d ' ' -f 1)
runner_sha256=$(sha256sum "$assets/ferry-runner-aarch64-unknown-linux-gnu" | cut -d ' ' -f 1)

arm64_manifest() {
  docker buildx imagetools inspect "$1" --raw |
    jq -er '[.manifests[] | select(.platform.os == "linux" and .platform.architecture == "arm64") | .digest]
      | if length == 1 then .[0] | select(test("^sha256:[a-f0-9]{64}$")) else empty end'
}

if [[ "$mode" == accept ]]; then
  [[ "$RUNNER_OS" == Linux && "$RUNNER_ARCH" == ARM64 && "$(node -p process.arch)" == arm64 ]]
  [[ "$server_image" == "$SERVER_IMAGE" ]]
  [[ "$FERRY_BINARY" = /* && "$RUNNER_RELEASE_CANDIDATE" = /* && "$RUNNER_RELEASE_BASELINE" = /* ]]
  verify_image() {
    cosign verify "$1" \
      --certificate-identity "$GITHUB_SERVER_URL/$GITHUB_REPOSITORY/.github/workflows/server-image.yml@$2" \
      --certificate-github-workflow-sha "$3" \
      --certificate-oidc-issuer https://token.actions.githubusercontent.com > /dev/null
  }
  verify_image "$previous_image" "refs/tags/$previous_tag" "$previous_sha"
  verify_image "$server_image" "$GITHUB_REF" "$sha"
  [[ "$(arm64_manifest "$previous_image")" == "$previous_manifest" ]]
  server_manifest=$(arm64_manifest "$server_image")

  previous_server="$RUNNER_TEMP/ferry-native-release/baseline/ferry-server"
  container=$(docker create --platform linux/arm64 "$repository@$previous_manifest")
  trap 'docker rm "$container" >/dev/null' EXIT
  docker cp "$container:/usr/local/bin/ferry-server" "$previous_server"
  chmod +x "$previous_server"
  for binary in "$FERRY_BINARY" "$previous_server" "$RUNNER_RELEASE_CANDIDATE" "$RUNNER_RELEASE_BASELINE"; do
    LC_ALL=C readelf -h "$binary" | grep -E 'Machine:[[:space:]]+AArch64$'
  done
  FERRY_RUNNER_BINARY="$RUNNER_RELEASE_CANDIDATE" \
    npm run e2e -- conversation-worktree-release -- \
      --old-server "$previous_server" --old-runner "$RUNNER_RELEASE_BASELINE" --require-default-enabled

  matrix="$FERRY_E2E_OUTPUT/conversation-worktree-release/matrix.json"
  jq -e --arg current "${tag#v}" --arg previous "${previous_tag#v}" \
    --arg runner_sha256 "$runner_sha256" '
    .requireDefaultEnabled == true and .candidateVersion == $current and .previousVersion == $previous
      and .candidateRunner.sha256 == $runner_sha256 and (.cases | unique | length >= 8)
  ' "$matrix" >/dev/null
  jq --arg sha "$sha" --arg tag "$tag" --arg artifact "$artifact" \
    --arg checksums_sha256 "$checksums_sha256" --arg previous_tag "$previous_tag" \
    --arg server_image "$server_image" --arg server_manifest "$server_manifest" \
    --arg previous_image "$previous_image" --arg previous_manifest "$previous_manifest" '
    {
      sha: $sha, tag: $tag, artifact: $artifact, checksums_sha256: $checksums_sha256,
      previous_tag: $previous_tag, arch: "arm64", default_enabled: true,
      server_image: $server_image, server_manifest: $server_manifest,
      previous_image: $previous_image, previous_manifest: $previous_manifest,
      server_sha256: .candidateServer.sha256, previous_server_sha256: .previousServer.sha256,
      runner_sha256: .candidateRunner.sha256, previous_runner_sha256: .previousRunner.sha256
    }
  ' "$matrix" > "$receipt"
elif [[ "$mode" != verify ]]; then
  exit 2
fi

jq -e --arg sha "$sha" --arg tag "$tag" --arg artifact "$artifact" \
  --arg checksums_sha256 "$checksums_sha256" --arg previous_tag "$previous_tag" \
  --arg server_image "$server_image" --arg previous_image "$previous_image" \
  --arg previous_manifest "$previous_manifest" --arg runner_sha256 "$runner_sha256" '
  .sha == $sha and .tag == $tag and .artifact == $artifact and .checksums_sha256 == $checksums_sha256
    and .previous_tag == $previous_tag and .arch == "arm64" and .default_enabled == true
    and .server_image == $server_image and (.server_manifest | test("^sha256:[a-f0-9]{64}$"))
    and .previous_image == $previous_image and .previous_manifest == $previous_manifest
    and .runner_sha256 == $runner_sha256
    and ([.server_sha256, .previous_server_sha256, .previous_runner_sha256] | all(test("^[a-f0-9]{64}$")))
    and .server_sha256 != .previous_server_sha256 and .runner_sha256 != .previous_runner_sha256
' "$receipt" >/dev/null

if [[ "$mode" == verify ]]; then
  [[ "$(jq -er .server_manifest "$receipt")" == "$(arm64_manifest "$server_image")" ]]
fi
