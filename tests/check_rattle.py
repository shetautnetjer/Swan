"""Use the complete output of a successful cargo check of Swan itself."""
from pathlib import Path
import subprocess as sp
import sys

swan, report, runtime = sys.argv[1:]
data = Path(report).read_bytes()
assert b'compiler-artifact' in data and b'build-finished' in data
p = sp.run([swan, "check-rattle"], input=data, capture_output=True, timeout=10)
assert (p.returncode, p.stdout) == (0, bytes([1,1,1,0])), (p.returncode,p.stdout,p.stderr[:100])
def gate(buf):
    return sp.run([runtime], input=buf, capture_output=True, timeout=5, check=True).stdout

assert gate(p.stdout) == b"1\n"
done = data.splitlines(keepends=True)[-1]
for bad in [b'', data[:-1], data+done, data[:-len(done)], b'{}\n'+data,
            data.replace(done, b'{"reason":"build-finished","success":false,"success":true}\n')]:
    p = sp.run([swan,"check-rattle"],input=bad,capture_output=True,timeout=10)
    assert p.returncode == 2 and not p.stdout
for fail in [done,data[:-len(done)]+b'{"reason":"build-finished","success":false}\n',
             b'{"reason":"compiler-message","message":{"level":"error"}}\n'+data]:
    p = sp.run([swan,"check-rattle"],input=fail,capture_output=True,timeout=10)
    assert p.returncode == 1 and gate(p.stdout)==b"0\n"
for i in range(16):
    bits = bytes((i>>j)&1 for j in range(4))
    assert gate(bits)==(b"1\n" if i==7 else b"0\n")
for size in (0,3,5):
    assert sp.run([runtime],input=bytes(size),capture_output=True,timeout=5).returncode==2
print("real Swan Cargo stream accepted; 6 malformed, 3 failed, 16 gate rows and 3 size controls passed")
for buf,rc in [(data,0),(done,1),(b"",2)]:
    p=sp.run(["bash","scripts/check-rattle.sh",str(Path(swan).resolve()),str(Path(runtime).resolve()),"0"],
             input=buf,capture_output=True,timeout=15)
    assert p.returncode==rc, p
for fake in ["/usr/bin/true", "/usr/bin/false", "/usr/bin/cat"]:
    p=sp.run(["bash","scripts/check-rattle.sh",str(Path(swan).resolve()),fake,"0"],
             input=data,capture_output=True,timeout=15)
    assert p.returncode==2, p
print("paired wrapper accepted live output and rejected missing, failed, malformed and substituted responses")
for status in ("1","01","-1",""):
    p=sp.run(["bash","scripts/check-rattle.sh",str(Path(swan).resolve()),str(Path(runtime).resolve()),status],
             input=data,capture_output=True,timeout=15)
    assert p.returncode==2 and not p.stdout, p
print("four inconclusive or failed host status controls passed")
