#!/usr/bin/env python3
"""The verify gate's guest side (docs/superpowers/specs/2026-11-27-verify-gate.md): runs inside the throwaway microVM.

verify_guest.py <base-dir> <head-dir> [--timeout S] [--skip-base FILE] [--checkpoint NAME] [--offline]

Closes the private networks (and all outbound network when --offline is set), then for each language found in <head-dir> runs the repo's own build, type check and
tests in <base-dir> and in <head-dir>, and prints one JSON object: what fails in head and not in base (new), what failed
in base and not in head (fixed), and how many failed in both. The repo is trusted here: its build scripts run, its
dependencies are fetched. --skip-base reads base results saved by an earlier run (a cache on the host) instead.
"""
import argparse, json, os, re, shutil, subprocess, sys, time
from pathlib import Path

# Private, link-local and shared address space: a blackhole route each, so nothing in the repo reaches the LAN or the
# tailnet. The guest's own link to its resolver is a more specific route and still works; so does the public internet.
PRIVATE = ["10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16", "169.254.0.0/16", "100.64.0.0/10"]
PRIVATE6 = ["fc00::/7"]
SWAN = Path("/home/cua/Work/Swan")
LOW_DISK_BYTES = 12 * 1024 * 1024 * 1024


def close_private_networks(offline: bool = False) -> list[str]:
    done = []
    for net in PRIVATE:
        r = subprocess.run(["sudo", "-n", "ip", "route", "replace", "blackhole", net], capture_output=True, text=True)
        if r.returncode == 0:
            done.append(net)
    for net in PRIVATE6:
        r = subprocess.run(["sudo", "-n", "ip", "-6", "route", "replace", "blackhole", net], capture_output=True, text=True)
        if r.returncode == 0:
            done.append(net)
    if offline:
        for cmd, label in (
            (["sudo", "-n", "ip", "route", "replace", "blackhole", "default"], "0.0.0.0/0"),
            (["sudo", "-n", "ip", "-6", "route", "replace", "blackhole", "default"], "::/0"),
        ):
            r = subprocess.run(cmd, capture_output=True, text=True)
            if r.returncode == 0:
                done.append(label)
    return done


def run(cmd: list[str], cwd: Path, timeout: int, env: dict | None = None) -> tuple[int | None, str, float]:
    """Exit status (None when out of time), output, seconds."""
    t0 = time.time()
    try:
        r = subprocess.run(cmd, cwd=cwd, capture_output=True, text=True, timeout=timeout, env=env)
        return r.returncode, r.stdout + r.stderr, time.time() - t0
    except subprocess.TimeoutExpired as e:
        out = (e.stdout or b"").decode("utf8", "replace") if isinstance(e.stdout, bytes) else (e.stdout or "")
        return None, out, time.time() - t0
    except FileNotFoundError as e:
        return 127, str(e), time.time() - t0


def configure_cargo_env(env: dict[str, str]) -> dict[str, str]:
    env["CARGO_PROFILE_DEV_DEBUG"] = "0"
    env["CARGO_INCREMENTAL"] = "0"
    env.setdefault("CARGO_TARGET_DIR", "/tmp/v-cargo-target")
    return env


def has_default_members(tree: Path) -> bool:
    toml = tree / "Cargo.toml"
    if not toml.exists():
        return False
    text = toml.read_text(errors="replace")
    m = re.search(r"^\[workspace\](?:(?!^\[).)*?^default-members\s*=", text, re.M | re.S)
    return m is not None


def _is_python_change(path: str) -> bool:
    name = Path(path).name
    return path.endswith(".py") or name in ("pyproject.toml", "setup.py", "requirements.txt", "pytest.ini", "setup.cfg")


def languages(tree: Path, changed: list[str] | None = None) -> list[str]:
    found = []
    if (tree / "Cargo.toml").exists():
        found.append("rust")
    if (tree / "go.mod").exists():
        found.append("go")
    if (tree / "tsconfig.json").exists():
        found.append("typescript")
    has_root_py = any((tree / f).exists() for f in ("pyproject.toml", "setup.py", "requirements.txt", "pytest.ini", "setup.cfg"))
    if has_root_py or (changed is not None and any(_is_python_change(f) for f in changed)) or (
        changed is None and any(p for p in tree.glob("**/test_*.py") if "node_modules" not in p.parts)
    ):
        found.append("python")
    return found


# Each step: a name, how to run it, and how its output becomes failures: (kind, key, line, text). The key is what
# makes two failures the same in base and head (a test's name; an error's file and message, not its line, which
# moves when lines above it change).

def rust_check(out: str):
    for line in out.splitlines():
        try:
            m = json.loads(line)
        except ValueError:
            continue
        msg = m.get("message") or {}
        if m.get("reason") != "compiler-message" or msg.get("level") != "error":
            continue
        span = next((s for s in msg.get("spans", []) if s.get("is_primary")), (msg.get("spans") or [{}])[0])
        f = span.get("file_name", "")
        yield "error", f"{f}: {msg.get('message', '')}", span.get("line_start"), msg.get("rendered") or msg.get("message", "")


def rust_test(out: str):
    for m in re.finditer(r"^test (\S+) \.\.\. FAILED$", out, re.M):
        yield "test", m.group(1), None, test_output(out, m.group(1))


def go_errors(out: str):
    for m in re.finditer(r"^(?:\./)?(\S+\.go):(\d+):(?:\d+:)? (.+)$", out, re.M):
        yield "error", f"{m.group(1)}: {m.group(3)}", int(m.group(2)), m.group(0)


def go_test(out: str):
    for line in out.splitlines():
        try:
            m = json.loads(line)
        except ValueError:
            continue
        if m.get("Action") == "fail" and m.get("Test"):
            yield "test", f"{m.get('Package', '')}.{m['Test']}", None, ""
        elif m.get("Action") == "fail" and not m.get("Test") and m.get("Package"):
            yield "test", f"{m['Package']} (package)", None, ""


def ts_errors(out: str):
    for m in re.finditer(r"^(.+?)\((\d+),\d+\): error (TS\d+): (.+)$", out, re.M):
        yield "error", f"{m.group(1)}: {m.group(3)} {m.group(4)}", int(m.group(2)), m.group(0)


def pyright_errors(tree: Path):
    """pyright names files by absolute path; the key takes them relative to the tree, so base and head agree."""
    def parse(out: str):
        try:
            diags = json.loads(out[out.index("{"):]).get("generalDiagnostics", [])
        except ValueError:
            return
        for d in diags:
            if d.get("severity") == "error":
                f = d.get("file", "")
                f = os.path.relpath(f, tree) if os.path.isabs(f) else f
                yield "error", f"{f}: {d.get('message', '')}", (d.get("range", {}).get("start", {}).get("line", -1) + 1), d.get("message", "")
    return parse


def pytest_failures(out: str):
    for m in re.finditer(r"^(?:FAILED|ERROR) (\S+)", out, re.M):
        yield "test", m.group(1), None, test_output(out, m.group(1).split("::")[-1])


def whole(name: str):
    """A step judged only by its exit status (npm test): one failure, named by the step."""
    def parse(out: str):
        yield "test", name, None, "\n".join(out.strip().splitlines()[-15:])
    return parse


def test_output(out: str, name: str) -> str:
    i = out.find(name, out.find("FAILURES") if "FAILURES" in out else 0)
    return out[i:i + 800] if i >= 0 else ""


def changed_files(base: Path, head: Path) -> list[str]:
    """Files that differ between the two trees (added, removed or changed), relative to them."""
    r = subprocess.run(["diff", "-rq", str(base), str(head)], capture_output=True, text=True)
    out = []
    for line in r.stdout.splitlines():
        m = re.match(r"^Files (.+) and (.+) differ$", line) or re.match(r"^Only in (.+): (.+)$", line)
        if not m:
            continue
        p = m.group(1) if line.startswith("Files") else os.path.join(m.group(1), m.group(2))
        for root in (str(base), str(head)):
            if p.startswith(root + "/") or p == root:
                out.append(os.path.relpath(p, root))
    return out


def rust_packages(tree: Path, changed: list[str]) -> list[str]:
    """The workspace packages that hold a changed file: the nearest Cargo.toml above it with a [package] name. Empty
    means a single-package repo or a change outside every package: then the whole workspace is judged."""
    names = set()
    for f in changed:
        d = (tree / f).parent
        while d != tree.parent:
            toml = d / "Cargo.toml"
            if toml.exists():
                m = re.search(r'^\[package\][^\[]*?^name\s*=\s*"([^"]+)"', toml.read_text(errors="replace"), re.M | re.S)
                if m:
                    names.add(m.group(1))
                    break
            d = d.parent
    return sorted(names)


def steps_for(lang: str, tree: Path, packages: list[str] = (), all_features: bool = False):
    if lang == "rust":
        # A workspace's crates can need features the others do not (relate tests each crate on its own), so only the
        # crates the change touches are built and tested. Omit --workspace when default-members is defined.
        if packages:
            scope = [a for p in packages for a in ("-p", p)]
        elif has_default_members(tree):
            scope = []
        else:
            scope = ["--workspace"]
        if all_features:
            scope = [*scope, "--all-features"]
        return [("cargo check", ["cargo", "check", *scope, "--all-targets", "--message-format=json"], rust_check, False),
                ("cargo test", ["cargo", "test", *scope, "--no-fail-fast"], rust_test, True)]
    if lang == "go":
        return [("go build", ["go", "build", "./..."], go_errors, False),
                ("go vet", ["go", "vet", "./..."], go_errors, False),
                ("go test", ["go", "test", "-json", "./..."], go_test, True)]
    if lang == "typescript":
        tsc = tree / "node_modules/.bin/tsc"
        cmd = [str(tsc)] if tsc.exists() else [str(SWAN / "tools/node_modules/.bin/tsc")]
        out = [("tsc", cmd + ["--noEmit", "-p", "."], ts_errors, False)]
        pkg = json.loads((tree / "package.json").read_text()) if (tree / "package.json").exists() else {}
        if (pkg.get("scripts") or {}).get("test"):
            out.append(("npm test", ["npm", "test", "--silent"], whole("npm test"), True))
        return out
    if lang == "python":
        out = []
        pyright = SWAN / "tools/node_modules/.bin/pyright"
        if not pyright.exists():
            which_pr = shutil.which("pyright")
            pyright = Path(which_pr) if which_pr else None
        if pyright is not None:
            out.append(("pyright", [str(pyright), "--outputjson", "."], pyright_errors(tree), False))
        venv_py = Path("/tmp/verify-venv/bin/python")
        py_bin = str(venv_py) if venv_py.exists() else sys.executable
        out.append(("pytest", [py_bin, "-m", "pytest", "-q", "-rfE"], pytest_failures, True))
        return out
    return []


def prepare(lang: str, tree: Path, timeout: int, offline: bool = False) -> str | None:
    """Fetch what the repo needs (trusted: this is the throwaway VM). A message when it could not."""
    if lang == "rust":
        # The checkpoint's toolchains live in root-owned /opt/rust: the repo's pinned one (rust-toolchain.toml) is
        # installed by rustup on first use, and warm checkpoints may also hold root-owned /tmp/v-cargo-target or /root/.cargo.
        uid_gid = f"{os.getuid()}:{os.getgid()}"
        target_dir = os.environ.get("CARGO_TARGET_DIR", "/tmp/v-cargo-target")
        for d in ("/opt/rust/rustup", "/opt/rust/cargo", target_dir):
            if os.path.isdir(d) and not os.access(d, os.W_OK):
                subprocess.run(["sudo", "-n", "chown", "-R", uid_gid, d], capture_output=True)
        if subprocess.run(["sudo", "-n", "test", "-d", "/root/.rustup/toolchains"], capture_output=True).returncode == 0:
            subprocess.run(["sudo", "-n", "chmod", "a+rx", "/root"], capture_output=True)
            subprocess.run(["sudo", "-n", "chown", "-R", uid_gid, "/root/.rustup"], capture_output=True)
            os.environ["RUSTUP_HOME"] = "/root/.rustup"
        elif os.path.isdir("/opt/rust/rustup/toolchains"):
            os.environ.setdefault("RUSTUP_HOME", "/opt/rust/rustup")
        if os.path.isdir("/opt/rust/cargo/bin") and "/opt/rust/cargo/bin" not in os.environ.get("PATH", ""):
            os.environ["PATH"] = f"/opt/rust/cargo/bin:{os.environ.get('PATH', '')}"
        if not (Path.home() / ".cargo" / "registry").exists() and (
            subprocess.run(["sudo", "-n", "test", "-d", "/root/.cargo/registry"], capture_output=True).returncode == 0
        ):
            subprocess.run(["sudo", "-n", "chmod", "a+rx", "/root"], capture_output=True)
            subprocess.run(["sudo", "-n", "chown", "-R", uid_gid, "/root/.cargo"], capture_output=True)
            os.environ["CARGO_HOME"] = "/root/.cargo"
            if os.path.isdir("/root/.cargo/bin") and "/root/.cargo/bin" not in os.environ.get("PATH", ""):
                os.environ["PATH"] = f"/root/.cargo/bin:{os.environ.get('PATH', '')}"
    if offline:
        return None
    if lang == "typescript" and (tree / "package.json").exists() and not (tree / "node_modules").exists():
        code, out, _ = run(["npm", "install", "--no-audit", "--no-fund", "--silent"], tree, timeout)
        if code != 0:
            return f"npm install failed: {out.strip().splitlines()[-1:] or ''}"
    if lang == "python":
        venv = Path("/tmp/verify-venv")
        if not venv.exists():
            run(["python3", "-m", "venv", str(venv)], tree, timeout)
            run([str(venv / "bin/pip"), "install", "-q", "pytest"], tree, timeout)
        for spec in (["-r", "requirements.txt"] if (tree / "requirements.txt").exists() else []), \
                (["-e", "."] if any((tree / f).exists() for f in ("pyproject.toml", "setup.py")) else []):
            if spec:
                run([str(venv / "bin/pip"), "install", "-q", *spec], tree, timeout)
    return None


def judge(tree: Path, langs: list[str], timeout: int, packages: list[str] = (), offline: bool = False, all_features: bool = False) -> dict:
    """Every step's result in one tree: its failures by key, and how it ended."""
    result = {"steps": {}, "failures": {}}
    for lang in langs:
        note = prepare(lang, tree, timeout, offline=offline)
        for name, cmd, parse, is_test in steps_for(lang, tree, packages, all_features=all_features):
            code, out, secs = run(cmd, tree, timeout)
            fails = list(parse(out)) if code is not None else []
            ended = "timeout" if code is None else "ok" if code == 0 else "failed"
            if code not in (None, 0) and not fails:
                # It failed and named nothing the parser knows: one failure for the whole step, with its last lines.
                fails = [("step", name, None, "\n".join(out.strip().splitlines()[-15:]))]
            result["steps"][name] = {"lang": lang, "ended": ended, "exit": code, "seconds": round(secs, 1), **({"note": note} if note else {})}
            for kind, key, line, text in fails:
                result["failures"][f"{name}\t{key}"] = {"step": name, "kind": kind, "key": key, "line": line, "text": text[:1500]}
    return result


def base_cache_matches(base_r: dict | None, packages: list[str], langs: list[str], all_features: bool) -> bool:
    return (
        base_r is not None
        and base_r.get("packages", []) == packages
        and base_r.get("langs", []) == langs
        and bool(base_r.get("all_features", False)) == bool(all_features)
    )


def main() -> int:
    ap = argparse.ArgumentParser(add_help=False)
    ap.add_argument("base")
    ap.add_argument("head")
    ap.add_argument("--timeout", type=int, default=600)
    ap.add_argument("--skip-base", default=None)
    ap.add_argument("--checkpoint", default="")
    ap.add_argument("--offline", action="store_true")
    ap.add_argument("--lang", action="append", default=[])
    ap.add_argument("--cargo-all-features", action="store_true")
    ap.add_argument("--host-egress-applied", action="store_true")
    ns = ap.parse_args()
    timeout = ns.timeout
    skip_base = ns.skip_base
    checkpoint = ns.checkpoint
    offline = ns.offline
    base, head = Path(ns.base), Path(ns.head)
    closed = close_private_networks(offline=offline)
    if offline:
        os.environ["CARGO_NET_OFFLINE"] = "true"
        os.environ["GOPROXY"] = "off"
        os.environ["NPM_CONFIG_OFFLINE"] = "true"
        os.environ["PIP_NO_INDEX"] = "1"
    # Room for a large repo's two builds: only remove Swan's own .tools when running on a legacy swan-test-*
    # checkpoint and free disk is low. Both trees share one cargo target folder so the second build compiles only
    # what differs.
    free_bytes = shutil.disk_usage("/tmp").free
    if checkpoint.startswith("swan-test-") and free_bytes < LOW_DISK_BYTES:
        shutil.rmtree(SWAN / ".tools", ignore_errors=True)
        free_bytes = shutil.disk_usage("/tmp").free
    configure_cargo_env(os.environ)
    changed = changed_files(base, head)
    langs = ns.lang if ns.lang else languages(head, changed=changed)
    if not langs:
        print(json.dumps({"verdict": "error", "why": "no language the gate knows (Rust, Go, TypeScript, Python) in this tree",
                          "guest_free_disk_bytes": free_bytes, "guest_free_disk_gb": round(free_bytes / (1024**3), 2)}))
        return 2
    packages = rust_packages(head, changed) if "rust" in langs else []
    base_r = json.loads(Path(skip_base).read_text()) if skip_base else None
    if not base_cache_matches(base_r, packages, langs, ns.cargo_all_features):
        base_r = judge(base, langs, timeout, packages, offline=offline, all_features=ns.cargo_all_features)
    base_r["packages"] = packages
    base_r["langs"] = langs
    base_r["all_features"] = bool(ns.cargo_all_features)
    # Both trees share one cargo target folder, and cargo decides what to rebuild by file times: so every head file
    # is made newer than the base build just finished. Without it a type error passed (2026-11-27). Dependencies,
    # fingerprinted by content, stay compiled.
    now = time.time()
    for p in head.rglob("*"):
        if p.is_file() and not p.is_symlink():
            os.utime(p, (now, now))
    head_r = judge(head, langs, timeout, packages, offline=offline, all_features=ns.cargo_all_features)
    new = [v for k, v in head_r["failures"].items() if k not in base_r["failures"]]
    fixed = [v for k, v in base_r["failures"].items() if k not in head_r["failures"]]
    timed_out = [s for s, v in head_r["steps"].items() if v["ended"] == "timeout"]
    # A step that failed in both trees and named nothing (it could not run: a toolchain, a dependency) judged
    # nothing. It is reported; the verdict is an error only when no step judged anything.
    unjudged = sorted({v["step"] for k, v in head_r["failures"].items() if v["kind"] == "step" and k in base_r["failures"]})
    # A language none of whose steps judged anything is one the gate cannot vouch for: the verdict says so, even when
    # another language passed (relate's Rust could not build while its Python helper scripts type checked).
    blind = sorted({v["lang"] for v in head_r["steps"].values()} - {v["lang"] for s, v in head_r["steps"].items()
                                                                  if s not in unjudged and s not in timed_out})
    verdict = "fail" if new else "error" if timed_out or blind else "pass"
    why = f"could not judge {', '.join(blind) or 'it'}: {', '.join(timed_out + unjudged)} did not run in either tree" if verdict == "error" else None
    print(json.dumps({"verdict": verdict, "languages": langs, "new": new, "fixed": fixed,
                      "already_failing": len(set(base_r["failures"]) & set(head_r["failures"])),
                      "timed_out": timed_out, "unjudged": unjudged, **({"why": why} if why else {}),
                      "steps": {"base": base_r["steps"], "head": head_r["steps"]},
                      "closed_networks": closed, "host_egress_applied": ns.host_egress_applied, "offline": offline,
                      "guest_free_disk_bytes": free_bytes, "guest_free_disk_gb": round(free_bytes / (1024**3), 2),
                      "base_result": base_r}))
    return 1 if verdict == "fail" else 2 if verdict == "error" else 0


if __name__ == "__main__":
    sys.exit(main())
