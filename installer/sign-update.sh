#!/usr/bin/env bash
# Writes the signed description of an installer. Retrace installs nothing without one.
#
#   UPDATE_SIGNING_KEY="$(cat key.pem)" installer/sign-update.sh VERSION INSTALLER OUTPUT [PUBLIC_KEY_FILE]
set -euo pipefail
umask 077

version="$1" installer="$2" output="$3"
public_file="${4:-$(dirname "$0")/update-key.pub}"

fail() {
    echo "sign-update: $1" >&2
    exit 1
}

hex() {
    od -An -v -tx1 | tr -d ' \n'
}

[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || fail "'$version' is not a version such as 0.3.0"
[ -s "$installer" ] || fail "there is no installer at '$installer'"
[ -n "${UPDATE_SIGNING_KEY:-}" ] || fail "UPDATE_SIGNING_KEY is not set"

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
printf '%s\n' "$UPDATE_SIGNING_KEY" | tr -d '\r' >"$work/key.pem"

openssl pkey -in "$work/key.pem" -pubout -outform DER -out "$work/public.der" 2>/dev/null ||
    fail "UPDATE_SIGNING_KEY is not a private key"
public="$(tail -c 32 "$work/public.der" | hex)"
expected="$(grep -v '^#' "$public_file" | tr -d '[:space:]' || true)"
[ "$public" = "$expected" ] || fail "UPDATE_SIGNING_KEY does not belong to $public_file"

{
    echo "retrace-update 1"
    echo "version $version"
    echo "size $(wc -c <"$installer" | tr -d ' ')"
    echo "sha256 $(sha256sum "$installer" | cut -d ' ' -f 1)"
} >"$work/text"
openssl pkeyutl -sign -rawin -inkey "$work/key.pem" -in "$work/text" -out "$work/signature"
{
    cat "$work/text"
    echo "signature $(hex <"$work/signature")"
} >"$output"
chmod 644 "$output"
