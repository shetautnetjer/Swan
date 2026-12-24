"""Run in the test VM with a separately built, trusted refs predicate."""
import itertools
import json
from pathlib import Path
import subprocess
import sys

binary = str(Path(sys.argv[1]).resolve())
for bits in itertools.product((0, 1), repeat=4):
    result = subprocess.run([binary], input=bytes(bits), capture_output=True, check=True, timeout=5)
    assert result.stdout == (b"1\n" if bits == (1, 1, 1, 0) else b"0\n")
for size in (0, 3, 5):
    assert subprocess.run([binary], input=bytes(size), timeout=5).returncode == 2


def check(data, rc):
    result = subprocess.run([sys.executable, "scripts/check-reference-gap.py", binary],
                            input=json.dumps(data).encode(), capture_output=True, timeout=8)
    assert result.returncode == rc, result


one = dict(symbol=dict(kind="function", relative_path="src/main.rs"),
           references=[], macro_scan="checked", macro_candidates=[])
check([one], 0)
check([one, one], 1)
check([], 1)
check([{**one, "macro_scan": "partial"}], 1)
check([{**one, "macro_candidates": [{"by_name": True}]}], 1)
check([{**one, "references": [{"stale": True}]}], 1)
check([{**one, "references": [{"by_name": True}]}], 1)
check([{}], 2)
print("16 Boolean rows, 3 size controls and 8 report cases passed")
