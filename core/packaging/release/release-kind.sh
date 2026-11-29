#!/bin/sh
# Turns the tag check's prerelease output into the gh release flag:
# "false" -> --latest, "true" -> --prerelease, anything else is refused, so an
# unclear verdict never publishes a release as Latest.
set -eu
case "${1-}" in
    false) echo "--latest" ;;
    true) echo "--prerelease" ;;
    *) echo "Unclear prerelease value '${1-}'; refusing to publish." >&2; exit 1 ;;
esac
