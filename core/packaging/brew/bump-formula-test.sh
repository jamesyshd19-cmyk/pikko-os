#!/bin/sh
# Tests bump-formula.sh against fixtures. Run: sh core/packaging/brew/bump-formula-test.sh
set -eu
here=$(cd "$(dirname "$0")" && pwd)
bump="$here/bump-formula.sh"
data="$here/testdata"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
fail() { echo "FAIL: $*"; exit 1; }

# 1. A formula without keep_alive is bumped and gains it.
cp "$data/pikko-0.2.0.rb" "$work/pikko.rb"
sh "$bump" "$work/pikko.rb" 0.3.0 "$data/SHA256SUMS-macos.txt" || fail "bump failed"
diff -u "$data/pikko-0.3.0.expected.rb" "$work/pikko.rb" || fail "bumped formula differs"

# 2. Bumping again changes nothing and never adds a second keep_alive.
sh "$bump" "$work/pikko.rb" 0.3.0 "$data/SHA256SUMS-macos.txt" || fail "second bump failed"
diff -u "$data/pikko-0.3.0.expected.rb" "$work/pikko.rb" || fail "second bump changed the formula"
[ "$(grep -c 'keep_alive true' "$work/pikko.rb")" = 1 ] || fail "keep_alive duplicated"

# 3. A version missing from the sums file is refused and the formula is untouched.
cp "$data/pikko-0.2.0.rb" "$work/pikko.rb"
if sh "$bump" "$work/pikko.rb" 0.4.0 "$data/SHA256SUMS-macos.txt" 2>/dev/null; then fail "missing sums accepted"; fi
cmp -s "$data/pikko-0.2.0.rb" "$work/pikko.rb" || fail "formula changed after a refused bump"

# 4. Odd versions and odd sums are refused.
if sh "$bump" "$work/pikko.rb" '0.3.0"; system "x' "$data/SHA256SUMS-macos.txt" 2>/dev/null; then fail "odd version accepted"; fi
printf 'nothex  ./pikko-0.3.0-aarch64-apple-darwin.tar.gz\n2222222222222222222222222222222222222222222222222222222222222222  ./pikko-0.3.0-x86_64-apple-darwin.tar.gz\n' > "$work/bad.txt"
if sh "$bump" "$work/pikko.rb" 0.3.0 "$work/bad.txt" 2>/dev/null; then fail "odd sum accepted"; fi
cmp -s "$data/pikko-0.2.0.rb" "$work/pikko.rb" || fail "formula changed after a refused bump"

# 5. The real tap formula shape (keep_alive already there) bumps cleanly.
sed 's#^    run \[opt_bin/"agentd"\]$#&\
    keep_alive true#' "$data/pikko-0.2.0.rb" > "$work/pikko.rb"
sh "$bump" "$work/pikko.rb" 0.3.0 "$data/SHA256SUMS-macos.txt" || fail "bump of a keep_alive formula failed"
diff -u "$data/pikko-0.3.0.expected.rb" "$work/pikko.rb" || fail "keep_alive formula bumped wrongly"

echo "BUMP FORMULA TEST OK"
