#!/usr/bin/env bash
# Builds bin/swan (Rust), bin/spread-wings (wings/ submodule), bin/swan-flatten,
# bin/eggshell, and (when Goose is present) the dev test runner bin/swan-check.
set -euo pipefail
cd "$(dirname "$0")/.."
GOOSE=${GOOSE:-.tools/goose/goose-v2026.3-linux-x64/goose}
export GOOSE_HOME=${GOOSE_HOME:-$PWD/.tools/goose-home}
mkdir -p bin build
# cargo from PATH, else rustup's default home (used by bin/swan, bin/spread-wings, and bin/swan-flatten).
CARGO=$(command -v cargo || true)
[ -n "$CARGO" ] || { [ -x "$HOME/.cargo/bin/cargo" ] && CARGO="$HOME/.cargo/bin/cargo"; }
[ -n "$CARGO" ] || { echo "build.sh: cargo (Rust) is required for bin/swan, bin/spread-wings, and bin/swan-flatten; install rustup" >&2; exit 1; }
rust_target=${SWAN_RUST_TARGET_DIR:-$PWD/build/rust}
CARGO_TARGET_DIR="$rust_target" "$CARGO" build --release --locked --quiet --manifest-path rust/Cargo.toml
install -m 755 "$rust_target/release/swan" bin/swan
# Spread-Wings (the wings/ submodule, pinned to a commit): the broad map
# beside Swan's exact one. Built from its Rust sources and installed beside
# bin/swan, where Swan looks for it first.
if [ ! -f wings/Cargo.toml ]; then
    echo "build.sh: wings/ is empty; run: git submodule update --init wings" >&2; exit 1
fi
if [ ! -f bin/spread-wings ] || [ -n "$(find -L wings/src wings/Cargo.toml wings/Cargo.lock -newer bin/spread-wings -print -quit)" ]; then
    wings_target=${SWAN_WINGS_TARGET_DIR:-$PWD/build/spread-wings}
    CARGO_TARGET_DIR="$wings_target" "$CARGO" build --release --locked --quiet --manifest-path wings/Cargo.toml
    install -m 755 "$wings_target/release/spread-wings" bin/spread-wings
fi
# Swan's dev test runner (tests/check/): built only when Goose is present, never shipped.
if [ -x "$GOOSE" ]; then
    "$GOOSE" build tests/check/check.goose -o bin/swan-check
fi
# the egg-shell sealing runner sits beside the swan binary (swan_home/bin)
install -m 755 eggshell/eggshell bin/eggshell
# the SCIP flattener (native/swan-flatten, Rust) is required: Swan has no other.
if true; then
    # SWAN_FLATTEN_PROFILE=quick builds faster for trying changes (no LTO); release is what ships.
    flatten_profile=${SWAN_FLATTEN_PROFILE:-release}
    # Cargo puts the built-in dev and test profiles in target/debug.
    case "$flatten_profile" in dev|test) flatten_dir=debug ;; *) flatten_dir=$flatten_profile ;; esac
    CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$PWD/build/swan-flatten} "$CARGO" build --profile "$flatten_profile" --quiet --manifest-path native/swan-flatten/Cargo.toml
    install -m 755 "${CARGO_TARGET_DIR:-$PWD/build/swan-flatten}/$flatten_dir/swan-flatten" bin/swan-flatten
fi
