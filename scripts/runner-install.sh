#!/bin/sh
# Download verified release bytes, then use the native service installer.
set -eu
fail() { finish failed; printf '%s\n' "$*" >&2; exit 1; }

# Progress: on a terminal the current step is redrawn in place on one line;
# elsewhere (CI, log file, TERM=dumb) only state changes print a plain line.
# The last three steps are shown by the Runner's own service installer.
step=0
steps=6
title=
job=
live=
# Descriptor 4 stays the terminal where standard output is captured below;
# 3 reads the release metadata.
if [ -t 1 ] && [ "${TERM:-dumb}" != dumb ]; then live=1; exec 4>&1; fi
elapsed() { echo $(($(date +%s) - started)); }
draw() {
    width=$(stty size <&4 2>/dev/null) || width=
    width=${width#* }
    case "$width" in ''|0|*[!0-9]*) width=80 ;; esac
    # One column short of the edge, so that the line never wraps.
    printf "\\r%.$((width - 1))s\\033[K" "[$step/$steps] $title: $1"
}
begin() {
    step=$((step + 1))
    title=$1
    started=$(date +%s)
    if [ -n "$live" ]; then draw '0s'; else printf '[%s/%s] %s...\n' "$step" "$steps" "$title"; fi
}
# Print the final state of the current step, if one is open.
finish() {
    [ -n "$title" ] || return 0
    [ -z "$live" ] || printf '\r\033[K'
    printf '[%s/%s] %s: %s (%ss)\n' "$step" "$steps" "$title" "$1" "$(elapsed)"
    title=
}
server=
name=ferry-runner-agent
# --user installs a systemd --user unit / LaunchAgent for the invoking user
# instead of a machine service: no sudo, that user's identity and PATH.
user=
while [ "$#" -gt 0 ]; do
    case "$1" in
        --server) [ "$#" -ge 2 ] || fail 'Missing --server value'; server=$2; shift 2 ;;
        --name) [ "$#" -ge 2 ] || fail 'Missing --name value'; name=$2; shift 2 ;;
        --user) user=--user; shift ;;
        *) fail 'Usage: runner-install.sh --server URL [--name SERVICE] [--user]' ;;
    esac
done
case "$server" in http://?*|https://?*) ;; *) fail '--server must be an HTTP(S) URL' ;; esac
case "$server" in *'?'*|*'#'*|*'@'*|*[[:space:]]*) fail 'Invalid server URL' ;; esac
# Metadata authenticity relies on the authenticated server connection. Plain
# HTTP is allowed only for explicit loopback development/native CI endpoints.
case "$server" in
    http://*)
        authority=${server#http://}
        authority=${authority%%/*}
        case "$authority" in
            localhost|127.0.0.1|'[::1]') ;;
            localhost:*|127.0.0.1:*|'[::1]:'*)
                port=${authority##*:}
                case "$port" in ''|*[!0-9]*) fail 'Invalid loopback port' ;; esac
                [ "${#port}" -le 5 ] && [ "$port" -gt 0 ] && [ "$port" -le 65535 ] || fail 'Invalid loopback port'
                ;;
            *) fail 'Remote servers require HTTPS; HTTP is allowed only on localhost, 127.0.0.1 or [::1]' ;;
        esac
        ;;
esac
case "$name" in ''|[!a-zA-Z0-9]*|*[!a-zA-Z0-9._-]*) fail 'Invalid service name' ;; esac
[ "${#name}" -le 80 ] || fail 'Service name exceeds 80 characters'
[ -n "${FERRY_TOKEN:-}" ] || fail 'Set FERRY_TOKEN to the enrolment token first'
case "$FERRY_TOKEN" in *[!a-zA-Z0-9._~-]*) fail 'Invalid enrolment token' ;; esac
# Reconstruct only validated options; sudo receives no token in its argv.
if [ -z "$user" ] && [ "$(id -u)" != 0 ]; then
    exec sudo --preserve-env=FERRY_TOKEN /bin/sh "$0" --server "$server" --name "$name"
fi
case "$(uname -s)/$(uname -m)" in
    Linux/x86_64) target=x86_64-unknown-linux-gnu ;;
    Linux/aarch64|Linux/arm64) target=aarch64-unknown-linux-gnu ;;
    Darwin/x86_64) target=x86_64-apple-darwin ;;
    Darwin/arm64|Darwin/aarch64) target=aarch64-apple-darwin ;;
    *) fail 'Unsupported operating system or CPU architecture' ;;
esac
command -v curl >/dev/null 2>&1 || fail 'curl is required'
umask 077
cleanup() {
    [ -z "$job" ] || kill "$job" 2>/dev/null || :
    finish failed
    rm -rf "$stage"
}
stage=$(mktemp -d /private/tmp/ferry-runner-install.XXXXXXXX 2>/dev/null || mktemp -d /tmp/ferry-runner-install.XXXXXXXX)
trap cleanup EXIT
trap 'exit 1' HUP INT TERM
printf 'Authorization: Bearer %s\n' "$FERRY_TOKEN" > "$stage/auth"
bytes() { if [ -f "$1" ]; then wc -c < "$1" | tr -d ' '; else echo 0; fi; }
mib() { tenths=$(($1 / 104858)); echo "$((tenths / 10)).$((tenths % 10))"; }
# fetch FILE SIZE CURL-ARGUMENTS...: retries temporary failures. SIZE is empty
# for metadata; with a size, a retry continues the partial file, and only
# attempts that add no data count towards the limit.
attempts=10
fetch() {
    file=$1
    size=$2
    shift 2
    attempt=1
    saved=0
    while :; do
        code=0
        curl --fail --silent --show-error --write-out '%{http_code}' --output "$file" \
            ${resume:+--continue-at -} "$@" > "$stage/http" 2> "$stage/error" &
        job=$!
        while [ -n "$live" ] && kill -0 "$job" 2>/dev/null; do
            detail="$(elapsed)s, attempt $attempt/$attempts"
            [ -z "$size" ] || detail="$(mib "$(bytes "$file")") / $(mib "$size") MiB, $detail"
            draw "$detail"
            sleep 1
        done
        wait "$job" || code=$?
        job=
        [ "$code" != 0 ] || return 0
        http=$(cat "$stage/http")
        reason=
        IFS= read -r reason < "$stage/error" || :
        retry=
        resume=
        case "$code/$http" in
            22/408|22/429|22/5??) retry=1 ;;
            # An expired download link is renewed by starting from the release URL.
            22/401|22/403) [ -z "$size" ] || retry=1 ;;
            # The server cannot continue a partial file: start over.
            33/*) rm -f "$file"; retry=1 ;;
            5/*|6/*|7/*|16/*|18/*|28/*|35/*|52/*|55/*|56/*|92/*) retry=1 ;;
        esac
        if [ -n "$size" ]; then
            have=$(bytes "$file")
            [ "$have" -lt "$size" ] || return 0
            [ "$have" = 0 ] || resume=1
            if [ "$have" -gt "$saved" ]; then attempt=0; fi
            saved=$have
        fi
        if [ -z "$retry" ] || [ "$attempt" -ge "$attempts" ]; then
            finish "failed${retry:+, attempt $attempt/$attempts}"
            cat "$stage/error" >&2
            exit "$code"
        fi
        attempt=$((attempt + 1))
        delay=$((attempt * 2 - 2))
        [ "$delay" -ge 2 ] || delay=2
        [ "$delay" -le 10 ] || delay=10
        if [ -z "$live" ]; then
            printf '[%s/%s] %s: %s; attempt %s/%s in %ss\n' "$step" "$steps" "$title" "$reason" "$attempt" "$attempts" "$delay"
            sleep "$delay"
        else
            while [ "$delay" -gt 0 ]; do
                draw "attempt $attempt/$attempts in ${delay}s; $reason"
                sleep 1
                delay=$((delay - 1))
            done
        fi
    done
}
resume=
begin 'Check release information'
# Do not redirect this authenticated request to another origin.
fetch "$stage/metadata" '' \
    --max-filesize 8192 --proto '=http,https' --header "@$stage/auth" \
    "${server%/}/api/runners/install/$target"
[ "$(wc -c < "$stage/metadata" | tr -d ' ')" -le 8192 ] || fail 'Installation metadata is too large'
# Exactly four newline-terminated lines; no shell evaluation of metadata.
[ "$(wc -l < "$stage/metadata" | tr -d ' ')" = 4 ] || fail 'Invalid installation metadata'
exec 3< "$stage/metadata"
IFS= read -r version <&3
IFS= read -r url <&3
IFS= read -r expected_hash <&3
IFS= read -r expected_size <&3
extra=
if IFS= read -r extra <&3 || [ -n "$extra" ]; then fail 'Invalid installation metadata'; fi
exec 3<&-
case "$version" in ''|*[!a-zA-Z0-9.+-]*) fail 'Invalid release version' ;; esac
case "$url" in https://?*) ;; *) fail 'Artifact URL must use HTTPS' ;; esac
case "$url" in *[[:space:]]*) fail 'Invalid artifact URL' ;; esac
[ "${#expected_hash}" = 64 ] || fail 'Invalid SHA256'
case "$expected_hash" in *[!0-9a-f]*) fail 'Invalid SHA256' ;; esac
case "$expected_size" in ''|0*|*[!0-9]*) fail 'Invalid artifact size' ;; esac
# curl's byte count uses a signed 64-bit representation, not a product size ceiling.
[ "${#expected_size}" -le 19 ] && [ "$expected_size" -le 9223372036854775807 ] 2>/dev/null || fail 'Invalid artifact size'
finish "Runner $version"
begin 'Download Runner'
resume=
fetch "$stage/ferry-runner" "$expected_size" --location --max-redirs 5 \
    --max-filesize "$expected_size" --proto '=https' --proto-redir '=https' \
    "$url"
finish "$(mib "$(bytes "$stage/ferry-runner")") MiB"
begin 'Verify size and SHA256'
actual_size=$(wc -c < "$stage/ferry-runner" | tr -d ' ')
[ "$actual_size" = "$expected_size" ] || fail 'Artifact size mismatch; nothing installed'
if command -v sha256sum >/dev/null 2>&1; then
    actual_hash=$(sha256sum "$stage/ferry-runner")
else
    actual_hash=$(shasum -a 256 "$stage/ferry-runner")
fi
actual_hash=${actual_hash%% *}
[ "$actual_hash" = "$expected_hash" ] || fail 'Artifact SHA256 mismatch; nothing installed'
chmod 700 "$stage/ferry-runner"
finish ok
printf 'Installing Runner %s as %s%s…\n' "$version" "$name" "${user:+ for the current user}"
FERRY_INSTALL_STEP=$step "$stage/ferry-runner" service install --server "$server" --name "$name" --rebind $user
