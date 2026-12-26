#!/bin/bash
# tools-sigmaos.sh - Interconnect tool for SigmaOS component
set -eu
cmd="${1:-info}"
here=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
case "$cmd" in
  info) echo "dpkg-parsechangelog: Debian changelog parser (JSON/deb822)" ;;
  test) cargo test --offline ;;
  build) cargo build --offline ;;
  status) git -C "$here" status --porcelain | head ;;
  *) echo "usage: $0 {info|test|build|status}" >&2; exit 2 ;;
esac
