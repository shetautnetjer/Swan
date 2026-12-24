#!/usr/bin/env bash
# Trusted absolute binaries only. Never run code supplied by a mapped repo.
set -euo pipefail
if [[ $# != 3 || $1 != /* || $2 != /* ]]; then
    echo "usage: check-rattle.sh /path/to/rust-swan /path/to/proved-gate CARGO_EXIT < cargo.jsonl" >&2
    exit 2
fi
[[ "$3" == 0 ]] || exit 2
umask 077
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
rc=0
timeout 30 "$1" check-rattle > "$dir/row" || rc=$?
[[ $rc == 0 || $rc == 1 ]] || exit 2
[[ $(wc -c < "$dir/row") == 4 ]] || exit 2
timeout 5 "$2" < "$dir/row" > "$dir/verdict" || exit 2
if [[ $rc == 1 ]]; then
    printf '0\n' | cmp -s - "$dir/verdict" || exit 2
    echo rejected
    exit 1
fi
printf '1\n' | cmp -s - "$dir/verdict" || exit 2
echo accepted
