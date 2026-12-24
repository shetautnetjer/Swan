"""Check a Rust Swan build against the complete resolve graph of its own workspace."""
import json
import subprocess
import sys
from pathlib import Path

binary, metadata = sys.argv[1:]
raw = Path(metadata).read_bytes()
data = json.loads(raw)
nodes = {n['id']: n['dependencies'] for n in data['resolve']['nodes']}
assert len(nodes) > 1 and data['resolve']['root'] in nodes
assert any(n['name'] == 'swan' for n in data['packages'])
# Independent of the CLI's reverse traversal. Relax forward edges to a fixed point.
def expected(target):
    distances = {target: 0}
    while True:
        prior = distances.copy()
        for pkg, deps in nodes.items():
            for dep in deps:
                if dep in prior:
                    distances[pkg] = min(distances.get(pkg, len(nodes)), prior[dep] + 1)
        if distances == prior:
            break
    del distances[target]
    ordered = sorted(distances.items(), key=lambda pair: (pair[1], pair[0]))
    return {'changed': target, 'affected': [dict(id=k, distance=d) for k, d in ordered]}


def ask(target, buf):
    return subprocess.run([binary, 'cargo-impact', target], input=buf,
                          capture_output=True, timeout=15)


for target in sorted(nodes):
    p = ask(target, raw)
    assert p.returncode == 0, (target, p.returncode, p.stderr[:140])
    assert json.loads(p.stdout) == expected(target), target

for key, payload in [('swan', raw), ('', raw), (next(iter(nodes)), raw[:-5]),
                     (next(iter(nodes)), raw + b' ' * (32 * 1024 * 1024))]:
    p = ask(key, payload)
    assert p.returncode == 2 and not p.stdout
print(f'{len(nodes)} exact IDs checked across {sum(map(len, nodes.values()))} edges, 4 rejects')
