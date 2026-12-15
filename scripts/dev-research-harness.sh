#!/bin/sh
set -eu
# Only the acknowledged running Dev release may supply the local research CLI.
base=${0%/*}
[ -d "$base" ] && [ ! -L "$base" ] || exit 1
manifest="$base/versions.json"
[ -f "$manifest" ] && [ ! -L "$manifest" ] || exit 1
id=$(/usr/bin/plutil -extract current.id raw -o - "$manifest")
case "$id" in ''|*[!0-9a-f]*) exit 1;; esac
[ "${#id}" = 32 ] || exit 1
bin="$base/$id/secretaire"
[ ! -L "$base/$id" ] && [ -f "$bin" ] && [ ! -L "$bin" ] && [ -x "$bin" ] || exit 1
expected=$(/usr/bin/plutil -extract current.hashes.secretaire raw -o - "$manifest")
actual=$(/usr/bin/openssl dgst -sha256 <"$bin")
[ "${actual##* }" = "$expected" ] || { echo 'Dev binary hash mismatch' >&2; exit 1; }
exec "$bin" research-harness "$@"
