#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Verify scripts/build-deb.sh produces a valid sigmaos-dpkg-parsechangelog .deb.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

DEB="$("${ROOT}/scripts/build-deb.sh" --debug --output="$WORK" | tail -1)"
[ -f "$DEB" ] || { echo "FAIL: missing $DEB" >&2; exit 1; }

check_field() {
    local want="$1" got
    got="$(dpkg-deb --field "$DEB" "$2")"
    [ "$got" = "$want" ] || { echo "FAIL: $2: want '$want' got '$got'" >&2; exit 1; }
}

check_field "sigmaos-dpkg-parsechangelog" Package
check_field "0.1.0-1" Version
case "$(dpkg-deb --field "$DEB" Architecture)" in
    amd64|arm64|all) ;;
    *) echo "FAIL: unexpected Architecture" >&2; exit 1 ;;
esac

dpkg-deb -x "$DEB" "$WORK/root"
[ -x "$WORK/root/usr/bin/sigmaos-dpkg-parsechangelog" ] \
    || { echo "FAIL: binary missing/not executable" >&2; exit 1; }
[ ! -e "$WORK/root/usr/bin/dpkg-parsechangelog" ] \
    || { echo "FAIL: package ships /usr/bin/dpkg-parsechangelog (collides with dpkg-dev)" >&2; exit 1; }
[ -f "$WORK/root/usr/share/doc/sigmaos-dpkg-parsechangelog/copyright" ] \
    || { echo "FAIL: copyright missing" >&2; exit 1; }
[ -f "$WORK/root/usr/share/doc/sigmaos-dpkg-parsechangelog/changelog.Debian.gz" ] \
    || { echo "FAIL: changelog.Debian.gz missing" >&2; exit 1; }

printf 'sigmaos-dpkg-parsechangelog (0.1.0) unstable; urgency=medium\n\n  * test entry.\n\n -- SigmaOS <sigmaos@localhost>  Mon, 01 Jan 2024 00:00:00 +0000\n' \
    > "$WORK/changelog"
"$WORK/root/usr/bin/sigmaos-dpkg-parsechangelog" --file "$WORK/changelog" \
    >/dev/null || { echo "FAIL: packaged binary failed on changelog" >&2; exit 1; }

echo "PASS: sigmaos-dpkg-parsechangelog .deb builds and parses changelogs"
