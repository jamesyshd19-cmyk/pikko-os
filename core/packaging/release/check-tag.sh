#!/bin/sh
# Refuses a release whose tag doesn't match the workspace version:
#   check-tag.sh "$GITHUB_REF_NAME" core/Cargo.toml >> "$GITHUB_OUTPUT"
# Full releases are vX.Y.Z; vX.Y.Z-suffix tags are pre-releases (published on
# GitHub only, never to the apt repository, the Homebrew tap or the Mac updater).
# Prints version=... and prerelease=true|false.
set -eu
[ $# -eq 2 ] || { echo "usage: $0 TAG CARGO_TOML" >&2; exit 2; }
tag=$1 toml=$2
version=$(awk '
    /^\[/ { in_pkg = ($0 == "[workspace.package]") }
    in_pkg && /^version[ \t]*=/ { v = $0; sub(/^[^"]*"/, "", v); sub(/".*$/, "", v); print v; exit }
' "$toml")
[ -n "$version" ] || { echo "no [workspace.package] version in $toml" >&2; exit 1; }
if [ "$tag" != "v$version" ]; then
    echo "The tag $tag doesn't match the workspace version $version (expected v$version)." >&2
    exit 1
fi
if echo "$version" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+$'; then
    prerelease=false
elif echo "$version" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+-[0-9A-Za-z.]+$'; then
    prerelease=true
else
    echo "Not a release version: $version (use X.Y.Z, or X.Y.Z-suffix for a pre-release)." >&2
    exit 1
fi
echo "version=$version"
echo "prerelease=$prerelease"
