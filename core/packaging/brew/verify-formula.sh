#!/bin/sh
# Downloads every url in a Homebrew formula and checks it against the sha256
# on the next line, so the tap is never pointed at a file that doesn't match.
#   verify-formula.sh path/to/Formula/pikko.rb
set -eu
[ $# -eq 1 ] || { echo "usage: $0 FORMULA" >&2; exit 2; }
formula=$1
pairs=$(awk '
    /^[ \t]*url "/ { u = $0; sub(/^[^"]*"/, "", u); sub(/".*$/, "", u); next }
    /^[ \t]*sha256 "/ && u != "" { s = $0; sub(/^[^"]*"/, "", s); sub(/".*$/, "", s); print u " " s; u = "" }
' "$formula")
[ -n "$pairs" ] || { echo "no downloads found in $formula" >&2; exit 1; }
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
sha() { if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d' ' -f1; }
echo "$pairs" | while read -r url want; do
    curl -fsSL --retry 3 -o "$dir/file" "$url" || { echo "couldn't download $url" >&2; exit 1; }
    got=$(sha "$dir/file")
    [ "$got" = "$want" ] || { echo "sha256 mismatch for $url: formula $want, file $got" >&2; exit 1; }
    echo "ok $url"
done
