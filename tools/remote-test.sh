#!/usr/bin/env bash
# Run a command on a GitHub Actions runner (remote-test.yml) and wait for it.
# Usage: tools/remote-test.sh [--ref REF] [--label TEXT] -- COMMAND...
set -euo pipefail

REPO="pikkoos/pikko-os"
WORKFLOW="remote-test.yml"
ref=""
label=""

usage() {
  echo "usage: $0 [--ref REF] [--label TEXT] -- COMMAND..." >&2
  exit 2
}

while [ $# -gt 0 ]; do
  case "$1" in
    --ref) [ $# -ge 2 ] || usage; ref="$2"; shift 2 ;;
    --label) [ $# -ge 2 ] || usage; label="$2"; shift 2 ;;
    --) shift; break ;;
    *) usage ;;
  esac
done
[ $# -gt 0 ] || usage
command="$*"

if [ -z "$ref" ]; then
  ref="$(git rev-parse --abbrev-ref HEAD)"
  if [ "$ref" = "HEAD" ]; then
    echo "detached HEAD: pass --ref" >&2
    exit 2
  fi
  git fetch --quiet origin "$ref" 2>/dev/null || true
  if ! git rev-parse --verify --quiet "origin/$ref" >/dev/null; then
    echo "branch '$ref' is not on origin. Push it first (this script never pushes)." >&2
    exit 1
  fi
  if [ -n "$(git rev-list "origin/$ref..HEAD")" ]; then
    echo "branch '$ref' has commits not on origin. Push first (this script never pushes)." >&2
    exit 1
  fi
fi

token="rt-$(date +%s)-$$"
full_label="$token${label:+ $label}"

gh workflow run "$WORKFLOW" --repo "$REPO" \
  -f ref="$ref" -f command="$command" -f label="$full_label"

run_id=""
for _ in $(seq 1 30); do
  sleep 4
  run_id="$(gh run list --repo "$REPO" --workflow "$WORKFLOW" --branch main --limit 20 \
    --json databaseId,createdAt,displayTitle \
    --jq "[.[] | select(.displayTitle | contains(\"$token\"))][0].databaseId // empty")"
  [ -n "$run_id" ] && break
done
if [ -z "$run_id" ]; then
  echo "could not find the dispatched run (token $token)" >&2
  exit 1
fi

echo "Run: https://github.com/$REPO/actions/runs/$run_id"

status=0
gh run watch "$run_id" --repo "$REPO" --exit-status >/dev/null || status=$?

echo "--- last 200 lines of the run step"
gh run view "$run_id" --repo "$REPO" --log 2>/dev/null | grep 'Run command' | tail -n 200 || true
echo "--- exit status: $status (artifacts: gh run download $run_id --repo $REPO)"
exit "$status"
