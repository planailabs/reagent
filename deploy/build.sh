#!/usr/bin/env bash
# The release: reagent-local for Linux (static) and Macs (arm64), then reagent (a
# static musl binary) with the web UI and those in it. Where it is: the last line.
# Others (an Intel Mac's: cargo build --release -p reagent-local there) go into the
# server's <data>/local/ as reagent-local-<arch>-<linux|macos>.
set -euo pipefail
cd "$(dirname "$0")/.."
export CARGO_INCREMENTAL=0
mkdir -p dist/local
# shellcheck disable=SC2016
nix develop .#release -c sh -c '
  set -e
  # One at a time: together, cargo gives each the features of all (and a Mac the frameworks it is built without).
  for t in $REAGENT_LOCAL_TARGETS; do
    cargo zigbuild --release -q -p reagent-local --target "$t"
    cp "target/$t/release/reagent-local" "dist/local/reagent-local-${t%%-*}-$(case "$t" in *darwin) echo macos;; *) echo linux;; esac)"
  done
' sh >&2
nix develop -c sh -c '
  set -e
  (cd webui && npm ci --no-audit --no-fund >/dev/null && npm run build >/dev/null)
  cargo build --release -q -p reagent --target "$REAGENT_MUSL_TARGET"
  echo "$PWD/target/$REAGENT_MUSL_TARGET/release/reagent"
'
