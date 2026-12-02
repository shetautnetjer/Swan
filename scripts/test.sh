#!/usr/bin/env bash
# Builds Swan, maps the tiny-ts fixture, drives the MCP server end to end,
# and checks that a refresh after edits equals a fresh build.
set -euo pipefail
cd "$(dirname "$0")/.."
# Reject leaked host home paths (/home/<user>/, /Users/<user>/) in tracked or new files.
python3 - <<'PY'
import os, re, subprocess, sys
pat = re.compile(rb'(?:^|[^A-Za-z0-9_./$}-])/(?:home|Users)/([A-Za-z0-9._-]+)/')
if os.path.exists(".git"):
    files = [
        raw.decode("utf-8", "replace")
        for raw in subprocess.check_output(["git", "ls-files", "-z", "-c", "-o", "--exclude-standard"]).split(b"\0")
        if raw
    ]
else:
    skip_dirs = {".git", ".tools", "bin", "data", "build", "target", "node_modules", "__pycache__", "lsp", "wings"}
    files = []
    for root, dirs, names in os.walk("."):
        dirs[:] = [d for d in dirs if d not in skip_dirs]
        for n in names:
            files.append(os.path.join(root, n).removeprefix("./"))
hits = []
for p in sorted(files):
    if p == "scripts/test.sh" or not os.path.isfile(p):
        continue
    with open(p, "rb") as f:
        data = f.read()
    if b"\0" in data[:8192]:
        continue
    for lineno, line in enumerate(data.splitlines(), 1):
        for m in pat.finditer(line):
            if m.group(1) != b"cua":
                hits.append(f"{p}:{lineno}: {m.group(0).decode('utf-8', 'replace').strip()}")
if hits:
    print("path-hygiene: host home paths found:\n" + "\n".join(hits), file=sys.stderr)
    sys.exit(1)
PY
# The fixtures are ours: let indexers and servers run their build files
# (the trust suite, tests/check/trust_suite.goose, checks what happens without it).
export SWAN_TRUST_BUILD=1
scripts/build.sh >/dev/null
scripts/index-repo.sh fixtures/tiny-ts data/tiny-ts >/dev/null
# Suites ported to Goose (tests/check/) run to the end; the result counts at the end.
check_failed=0
bin/swan-check mcp maps || check_failed=1
tests/refresh_check.sh
tests/cosmetic_check.sh
tests/layer_check.sh
tests/pieces_check.sh
# The installer's, the packager's and the map-locking tests (Python, 2 s).
py_out=$(python3 -m unittest discover -s tests -p 'test_*.py' 2>&1) || check_failed=1
echo "$py_out" | tail -3
if ! command -v cargo >/dev/null 2>&1 && [ -x "$HOME/.cargo/bin/cargo" ]; then
    PATH="$HOME/.cargo/bin:$PATH"; export PATH
fi
mkdir -p build/rust/release/bin
ln -sfn "$PWD/bin/eggshell" build/rust/release/bin/eggshell
ln -sfn "$PWD/bin/spread-wings" build/rust/release/bin/spread-wings
ln -sfn "$PWD/bin/swan-flatten" build/rust/release/bin/swan-flatten
rm -rf build/rust/release/.tools build/rust/release/tools
ln -s "$PWD/.tools" build/rust/release/.tools
ln -s "$PWD/tools" build/rust/release/tools
env -u SWAN_TRUST_BUILD CARGO_TARGET_DIR=$PWD/build/rust cargo test --release --manifest-path rust/Cargo.toml || check_failed=1
bin/swan-check rust split agnostic diag kotlin game live trust edit lang structural pypatch || check_failed=1
# The Goose suites ran to the end; fail now if any of their checks did.
[ "$check_failed" -eq 0 ]
