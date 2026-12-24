#!/usr/bin/env bash
# Build the proved predicate in a scratch directory. Caller supplies trusted tools.
set -euo pipefail
cd "$(dirname "$0")/.."
compiler=$(realpath "${1:?supply a trusted Rattle checkout}")
dest=$(realpath -m "${2:?supply a new output directory}")
[[ $(git -C "$compiler" rev-parse HEAD) == 3237c1496bb7566637d2bacf51c67d8c984d4e56 ]]
[[ -z $(git -C "$compiler" status --porcelain) ]]
case "${3:-cargo}" in
    cargo) source_dir=integrations/rattle ;;
    refs) source_dir=integrations/rattle-refs ;;
    *) echo "expected cargo or refs" >&2; exit 2 ;;
esac
mkdir "$dest"
cp -R "$source_dir" "$dest/source"
cd "$dest/source"
"${BAZEL:-bazel}" build --jobs=2 --override_module="rattle=$compiler/rattle" //:dispatch
cmp bazel-bin/dispatch bazel-bin/dispatch.verdict
install -m 755 bazel-bin/dispatch "$dest/clean"
cp bazel-bin/dispatch.theorem "$dest/clean.theorem"
cd "$dest"
sha256sum clean clean.theorem source/src/main.rt source/proofs/Lib.antt > SHA256SUMS
