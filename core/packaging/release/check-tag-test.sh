#!/bin/sh
# Tests check-tag.sh. Run: sh core/packaging/release/check-tag-test.sh
set -eu
here=$(cd "$(dirname "$0")" && pwd)
check="$here/check-tag.sh"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
fail() { echo "FAIL: $*"; exit 1; }
toml() { printf '[workspace]\nmembers = ["a"]\n\n[workspace.package]\nversion = "%s"\nedition = "2024"\n' "$1" > "$work/Cargo.toml"; }

toml 0.3.0
out=$(sh "$check" v0.3.0 "$work/Cargo.toml") || fail "v0.3.0 refused"
[ "$out" = "$(printf 'version=0.3.0\nprerelease=false')" ] || fail "full release output: $out"

toml 0.3.0-rc.1
out=$(sh "$check" v0.3.0-rc.1 "$work/Cargo.toml") || fail "v0.3.0-rc.1 refused"
[ "$out" = "$(printf 'version=0.3.0-rc.1\nprerelease=true')" ] || fail "prerelease output: $out"

toml 0.3.0
for bad in v0.3.1 0.3.0 v0.3.0-rc.1 v0.3 v0.3.0.1 'v0.3.0 ' vv0.3.0; do
    if sh "$check" "$bad" "$work/Cargo.toml" >/dev/null 2>&1; then fail "tag '$bad' accepted for 0.3.0"; fi
done
toml '0.3.0+build'
if sh "$check" 'v0.3.0+build' "$work/Cargo.toml" >/dev/null 2>&1; then fail "build metadata accepted"; fi
echo "CHECK TAG TEST OK"
