#!/bin/sh
# Checks that release.yml fails closed: a tag that doesn't match the version
# stops the run, and nothing is published as Latest without a clear verdict.
# Run from anywhere: sh core/packaging/release/workflow-test.sh
set -eu
root=$(cd "$(dirname "$0")/../../.." && pwd)
wf="$root/.github/workflows/release.yml"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
fail() { echo "FAIL: $*"; exit 1; }

# 1. Every run step uses bash with -eo pipefail (GitHub's "shell: bash").
awk '/^defaults:/ { d = 1; next } d && /^  run:/ { r = 1; next } d && r && /^    shell: bash[ \t]*$/ { ok = 1 } /^[a-z]/ { d = 0; r = 0 } END { exit !ok }' "$wf" \
    || fail "release.yml has no top-level defaults.run.shell: bash"

# 2. The tag check step, run exactly as written, stops on a mismatch and
#    writes no outputs; on a match it writes version and prerelease.
cmd=$(awk '/^      - id: check[ \t]*$/ { f = 1; next } f && /^        run: / { sub(/^        run: /, ""); print; exit }' "$wf")
[ -n "$cmd" ] || fail "no single-line run for the 'check' step"
version=$(sh "$root/core/packaging/release/check-tag.sh" "v$(awk -F'"' '/^\[workspace.package\]/ { p = 1 } p && /^version/ { print $2; exit }' "$root/core/Cargo.toml")" "$root/core/Cargo.toml" | sed -n 's/^version=//p')
run_step() {
    : > "$work/out"
    (cd "$root" && GITHUB_REF_NAME=$1 GITHUB_OUTPUT="$work/out" RUNNER_TEMP="$work" bash -e -o pipefail -c "$cmd") >/dev/null 2>&1
}
if run_step v999.0.0; then fail "a mismatched tag passed the check step"; fi
[ ! -s "$work/out" ] || fail "a mismatched tag still wrote outputs: $(cat "$work/out")"
run_step "v$version" || fail "the matching tag v$version failed the check step"
if ! grep -qx "version=$version" "$work/out" || ! grep -qx "prerelease=false" "$work/out"; then
    fail "outputs: $(cat "$work/out")"
fi

# 3. Jobs that publish only run with a version from the check.
for job in publish bump-tap; do
    awk -v job="  $job:" '$0 == job { f = 1; next } f && /^  [a-z]/ { exit } f && /^    if: .*needs\.version\.outputs\.version != '\'''\''/ { ok = 1 } END { exit !ok }' "$wf" \
        || fail "job $job is not guarded by needs.version.outputs.version != ''"
done

# 4. The release kind comes from release-kind.sh, which refuses anything unclear.
# shellcheck disable=SC2016 # the literal text of the workflow step
grep -q 'sh core/packaging/release/release-kind.sh "$PRERELEASE"' "$wf" || fail "attach step does not use release-kind.sh"
kind="$root/core/packaging/release/release-kind.sh"
[ "$(sh "$kind" false)" = "--latest" ] || fail "false should give --latest"
[ "$(sh "$kind" true)" = "--prerelease" ] || fail "true should give --prerelease"
for bad in "" TRUE yes 0 "false "; do
    if sh "$kind" "$bad" >/dev/null 2>&1; then fail "release-kind accepted '$bad'"; fi
done
echo "WORKFLOW TEST OK"
