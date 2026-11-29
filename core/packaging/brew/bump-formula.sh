#!/bin/sh
# Rewrites the Homebrew formula for a new Pikko release:
#   bump-formula.sh path/to/Formula/pikko.rb 0.3.0 SHA256SUMS-macos.txt
# Sets the version, both download URLs and both sha256 sums (from the
# release's SHA256SUMS-macos.txt), and makes sure the service block has
# `keep_alive true` so launchd restarts agentd after it exits for an update.
# The formula is only replaced if every value was found and valid.
set -eu

[ $# -eq 3 ] || { echo "usage: $0 FORMULA VERSION SHA256SUMS" >&2; exit 2; }
formula=$1 version=$2 sums=$3
base="https://github.com/pikkoos/pikko-os/releases/download"

echo "$version" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?$' \
    || { echo "not a release version: $version" >&2; exit 1; }

sum_for() {
    awk -v want="pikko-$version-$1.tar.gz" '
        { name = $2; sub(/^\.\//, "", name); sub(/^\*/, "", name) }
        name == want { print $1; found = 1; exit }
        END { if (!found) exit 1 }' "$sums"
}
arm=$(sum_for aarch64-apple-darwin) || { echo "no sum for the Apple Silicon build of $version" >&2; exit 1; }
intel=$(sum_for x86_64-apple-darwin) || { echo "no sum for the Intel build of $version" >&2; exit 1; }
for s in "$arm" "$intel"; do
    echo "$s" | grep -Eq '^[0-9a-f]{64}$' || { echo "not a sha256 sum: $s" >&2; exit 1; }
done

tmp="$formula.bump.$$"
trap 'rm -f "$tmp"' EXIT
awk -v v="$version" -v base="$base" -v arm="$arm" -v intel="$intel" '
    function flush_service(   i, keep) {
        keep = 0
        for (i = 1; i <= n; i++) if (svc[i] ~ /^[ \t]*keep_alive[ \t]/) keep = 1
        for (i = 1; i <= n; i++) {
            print svc[i]
            if (!keep && svc[i] ~ /^    run /) { print "    keep_alive true"; keep = 1; added = 1 }
        }
        if (!keep) { print "    keep_alive true"; added = 1 }
        n = 0
    }
    in_service {
        if ($0 ~ /^  end[ \t]*$/) { flush_service(); in_service = 0; print; next }
        svc[++n] = $0; next
    }
    /^  service do[ \t]*$/ { in_service = 1; services++; print; next }
    /^  version "/ { print "  version \"" v "\""; versions++; next }
    /^    on_arm do/ { block = "aarch64-apple-darwin"; sum = arm }
    /^    on_intel do/ { block = "x86_64-apple-darwin"; sum = intel }
    block != "" && /^      url "/ {
        print "      url \"" base "/v" v "/pikko-" v "-" block ".tar.gz\""; urls++; next
    }
    block != "" && /^      sha256 "/ { print "      sha256 \"" sum "\""; sums++; next }
    block != "" && /^    end/ { block = "" }
    { print }
    END {
        if (versions != 1 || urls != 2 || sums != 2 || services != 1) {
            printf "formula shape not recognised (version %d, url %d, sha256 %d, service %d)\n", \
                versions, urls, sums, services > "/dev/stderr"
            exit 1
        }
    }' "$formula" > "$tmp"
mv "$tmp" "$formula"
trap - EXIT
echo "Formula set to pikko $version"
