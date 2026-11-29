#!/bin/sh
# Tests verify-formula.sh with local file:// downloads.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
verify="$here/verify-formula.sh"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
fail() { echo "FAIL: $*"; exit 1; }
sum() { if command -v sha256sum >/dev/null; then sha256sum "$1" | cut -d' ' -f1; else shasum -a 256 "$1" | cut -d' ' -f1; fi; }
printf 'arm' > "$work/arm.tar.gz"; printf 'intel' > "$work/intel.tar.gz"
formula() {
    cat > "$work/pikko.rb" <<RB
class Pikko < Formula
  on_macos do
    on_arm do
      url "file://$work/arm.tar.gz"
      sha256 "$1"
    end
    on_intel do
      url "file://$work/intel.tar.gz"
      sha256 "$2"
    end
  end
end
RB
}
formula "$(sum "$work/arm.tar.gz")" "$(sum "$work/intel.tar.gz")"
sh "$verify" "$work/pikko.rb" >/dev/null || fail "matching sums refused"
formula "$(sum "$work/intel.tar.gz")" "$(sum "$work/intel.tar.gz")"
if sh "$verify" "$work/pikko.rb" >/dev/null 2>&1; then fail "wrong arm sum accepted"; fi
formula "$(sum "$work/arm.tar.gz")" "$(sum "$work/intel.tar.gz")"
rm "$work/intel.tar.gz"
if sh "$verify" "$work/pikko.rb" >/dev/null 2>&1; then fail "missing download accepted"; fi
printf 'class Pikko < Formula\nend\n' > "$work/pikko.rb"
if sh "$verify" "$work/pikko.rb" >/dev/null 2>&1; then fail "formula without downloads accepted"; fi
echo "VERIFY FORMULA TEST OK"
