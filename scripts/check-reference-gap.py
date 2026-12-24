"""Ask a pinned Rattle executable if Rust reference evidence needs broadening.

Input is a trusted Swan refs array, captured at a known revision. The gate
checks the supplied flags only. It cannot certify symbol identity or coverage.
"""
import json
from pathlib import Path
import subprocess
import sys


def evidence(data):
    if not isinstance(data, list) or len(data) != 1:
        return bytes(4)
    hit = data[0]
    symbol = hit["symbol"]
    refs = hit["references"]
    sites = hit["macro_candidates"]
    if not isinstance(refs, list) or not isinstance(sites, list):
        return bytes(4)
    unique = (symbol["kind"] == "function" and symbol["relative_path"].endswith(".rs"))
    fresh = all(r.get("stale", False) is False for r in [symbol, *refs])
    scanned = hit["macro_scan"] == "checked"
    uncertain = bool(sites) or any(r.get("by_name", False) is not False for r in refs)
    return bytes((unique, fresh, scanned, uncertain))


def main():
    if len(sys.argv) != 2 or not Path(sys.argv[1]).is_absolute():
        return 2
    limit = 16 * 1024 * 1024
    raw = sys.stdin.buffer.read(limit + 1)
    if len(raw) > limit:
        return 2
    row = evidence(json.loads(raw))
    gate = subprocess.run([sys.argv[1]], input=row, capture_output=True, timeout=5, check=True)
    # Disagreement, malformed output and missing evidence cannot authorize narrowing.
    expected = row == bytes((1, 1, 1, 0))
    if gate.stdout != (b"1\n" if expected else b"0\n"):
        return 2
    print("no observed gap" if expected else "broaden")
    return 0 if expected else 1


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (OSError, ValueError, TypeError, KeyError, AttributeError, RecursionError,
            subprocess.SubprocessError):
        sys.exit(2)
