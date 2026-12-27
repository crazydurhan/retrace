#!/usr/bin/env bash
# Checks a signed description that was made elsewhere by sign-update.sh, and writes it for the
# release. It fails if the description does not fit the installer.
#
#   UPDATE_DESCRIPTION="$(cat signed.txt)" installer/check-update.sh VERSION INSTALLER OUTPUT [PUBLIC_KEY_FILE]
set -euo pipefail

version="$1" installer="$2" output="$3"
public_file="${4:-$(dirname "$0")/update-key.pub}"

fail() {
    echo "check-update: $1" >&2
    exit 1
}

# Writes the bytes that hexadecimal digits stand for.
unhex() {
    [[ "$1" =~ ^([0-9a-f]{2})+$ ]] || fail "'$1' is not hexadecimal"
    printf '%b' "$(sed 's/../\\x&/g' <<<"$1")"
}

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

{
    echo "retrace-update 1"
    echo "version $version"
    echo "size $(wc -c <"$installer" | tr -d ' ')"
    echo "sha256 $(sha256sum "$installer" | cut -d ' ' -f 1)"
} >"$work/text"

description="$(tr -d '\r' <<<"${UPDATE_DESCRIPTION:-}")"
signature="${description##*signature }"
[ "$description" = "$(cat "$work/text")"$'\n'"signature $signature" ] ||
    fail "the description is for another installer or version"
unhex "$signature" >"$work/signature"

# What comes before the 32 bytes of the key in its usual file format.
key="$(grep -v '^#' "$public_file" | tr -d '[:space:]')"
unhex "302a300506032b6570032100$key" >"$work/public.der"
openssl pkeyutl -verify -rawin -pubin -keyform DER -inkey "$work/public.der" \
    -in "$work/text" -sigfile "$work/signature" >/dev/null ||
    fail "the signature is wrong"

printf '%s\n' "$description" >"$output"
