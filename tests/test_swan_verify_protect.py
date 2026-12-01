#!/usr/bin/env python3
"""Tests for scripts/swan-verify --protect-tests, --allow-test-edits, --protect-glob, --checkpoint, and --offline."""
import json
import os
import stat
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SWAN_VERIFY = ROOT / "scripts" / "swan-verify"


def make_stub_cua(bin_dir: Path, log_file: Path) -> None:
    cua = bin_dir / "cua"
    cua.write_text(
        f"""#!/usr/bin/env python3
import json, os, sys
with open({str(log_file)!r}, "a") as f:
    f.write(" ".join(sys.argv[1:]) + "\\n")
args = sys.argv[1:]
if args[:2] == ["sb", "checkpoints"]:
    print("swan-test-v4  from swan-test-v4-base (firecracker), pinned")
    print("warm-repo-abc  from dev (firecracker), pinned")
    sys.exit(0)
if args[:2] == ["spaces", "egress"] and os.environ.get("STUB_EGRESS_FAIL") == "1":
    print("egress failed", file=sys.stderr)
    sys.exit(1)
if args[:2] == ["sb", "exec"] and "verify_guest.py" in args[-1]:
    print(json.dumps({{
        "verdict": "pass",
        "languages": ["python"],
        "new": [],
        "fixed": [],
        "already_failing": 0,
        "timed_out": [],
        "unjudged": [],
        "steps": {{"base": {{}}, "head": {{}}}},
        "closed_networks": ["10.0.0.0/8"],
        "offline": "--offline" in args[-1],
        "guest_free_disk_bytes": 20 * 1024**3,
        "guest_free_disk_gb": 20.0,
        "base_result": {{"steps": {{}}, "failures": {{}}, "packages": []}}
    }}))
    sys.exit(0)
sys.exit(0)
""",
        encoding="utf-8",
    )
    cua.chmod(cua.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)


def init_temp_repo(repo: Path) -> None:
    (repo / "src").mkdir(parents=True, exist_ok=True)
    (repo / "tests").mkdir(parents=True, exist_ok=True)
    (repo / "src" / "app.py").write_text("def add(a, b):\n    return a + b\n", encoding="utf-8")
    (repo / "test_app.py").write_text("from src.app import add\ndef test_add():\n    assert add(1, 2) == 3\n", encoding="utf-8")
    (repo / "tests" / "integration.py").write_text("def test_int():\n    assert True\n", encoding="utf-8")
    (repo / "Cargo.toml").write_text('[package]\nname = "demo"\nversion = "0.1.0"\n', encoding="utf-8")
    (repo / "custom.check").write_text("ok\n", encoding="utf-8")
    subprocess.run(["git", "-C", str(repo), "init", "-q"], check=True)
    subprocess.run(["git", "-C", str(repo), "add", "-A"], check=True)
    subprocess.run(
        ["git", "-C", str(repo), "-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "base"],
        check=True,
    )


class TestSwanVerifyProtect(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory()
        self.tmp_path = Path(self.tmp.name)
        self.repo = self.tmp_path / "repo"
        self.repo.mkdir()
        init_temp_repo(self.repo)
        self.bin_dir = self.tmp_path / "bin"
        self.bin_dir.mkdir()
        self.cua_log = self.tmp_path / "cua.log"
        make_stub_cua(self.bin_dir, self.cua_log)
        self.env = os.environ.copy()
        self.env["PATH"] = f"{self.bin_dir}:{self.env['PATH']}"
        self.env["XDG_CACHE_HOME"] = str(self.tmp_path / "cache")

    def tearDown(self) -> None:
        self.tmp.cleanup()

    def run_verify(self, *extra_args: str) -> subprocess.CompletedProcess:
        return subprocess.run(
            [str(SWAN_VERIFY), str(self.repo), "--no-cache", *extra_args],
            capture_output=True,
            text=True,
            env=self.env,
        )

    def test_modified_test_fails_closed_before_vm(self) -> None:
        (self.repo / "test_app.py").write_text("def test_add():\n    assert True\n", encoding="utf-8")
        r = self.run_verify("--protect-tests")
        self.assertEqual(r.returncode, 1, r.stderr)
        data = json.loads(r.stdout)
        self.assertEqual(data["verdict"], "fail")
        self.assertEqual(data["protected_edits"], [{"path": "test_app.py", "status": "M"}])
        self.assertFalse(self.cua_log.exists(), "cua should not be invoked when --protect-tests fails closed")

    def test_deleted_test_in_tests_dir_and_cargo_toml_fail_closed(self) -> None:
        (self.repo / "tests" / "integration.py").unlink()
        (self.repo / "Cargo.toml").write_text('[package]\nname = "demo"\nversion = "0.2.0"\n', encoding="utf-8")
        r = self.run_verify("--protect-tests")
        self.assertEqual(r.returncode, 1, r.stderr)
        data = json.loads(r.stdout)
        edits = {(e["path"], e["status"]) for e in data["protected_edits"]}
        self.assertIn(("tests/integration.py", "D"), edits)
        self.assertIn(("Cargo.toml", "M"), edits)

    def test_custom_protect_glob_fails_closed(self) -> None:
        (self.repo / "custom.check").write_text("weakened\n", encoding="utf-8")
        r = self.run_verify("--protect-tests", "--protect-glob", "*.check")
        self.assertEqual(r.returncode, 1, r.stderr)
        data = json.loads(r.stdout)
        self.assertEqual(data["protected_edits"], [{"path": "custom.check", "status": "M"}])

    def test_allowlisted_test_proceeds(self) -> None:
        (self.repo / "test_app.py").write_text("def test_add():\n    assert 1 + 1 == 2\n", encoding="utf-8")
        manifest = self.tmp_path / "allow.txt"
        manifest.write_text("# allow test_app.py edit\ntest_app.py\n", encoding="utf-8")
        r = self.run_verify("--protect-tests", "--allow-test-edits", str(manifest))
        self.assertEqual(r.returncode, 0, r.stderr)
        data = json.loads(r.stdout)
        self.assertEqual(data["verdict"], "pass")
        self.assertTrue(self.cua_log.exists())

    def test_untouched_tests_and_new_test_file_pass(self) -> None:
        (self.repo / "src" / "app.py").write_text("def add(a, b):\n    return a + b + 0\n", encoding="utf-8")
        (self.repo / "test_new.py").write_text("def test_new():\n    assert True\n", encoding="utf-8")
        r = self.run_verify("--protect-tests", "--checkpoint", "warm-repo-abc", "--offline")
        self.assertEqual(r.returncode, 0, r.stderr)
        data = json.loads(r.stdout)
        self.assertEqual(data["verdict"], "pass")
        self.assertTrue(data["offline"])
        log_text = self.cua_log.read_text(encoding="utf-8")
        self.assertIn("sb fork warm-repo-abc", log_text)
        self.assertIn("--checkpoint warm-repo-abc", log_text)
        self.assertIn("--offline", log_text)

    def test_swan_verify_applies_host_egress_before_cp_and_fails_closed_offline(self) -> None:
        (self.repo / "src" / "app.py").write_text("def add(a, b):\n    return a + b + 0\n", encoding="utf-8")
        r = self.run_verify("--offline")
        self.assertEqual(r.returncode, 0, r.stderr)
        lines = self.cua_log.read_text(encoding="utf-8").splitlines()
        egress_idx = next(i for i, l in enumerate(lines) if l.startswith("spaces egress local:") and "--deny all" in l)
        cp_idx = next(i for i, l in enumerate(lines) if l.startswith("sb cp "))
        self.assertLess(egress_idx, cp_idx)

        self.cua_log.unlink()
        self.env["STUB_EGRESS_FAIL"] = "1"
        r_fail = self.run_verify("--offline")
        self.assertEqual(r_fail.returncode, 2, r_fail.stderr)
        lines_fail = self.cua_log.read_text(encoding="utf-8").splitlines()
        self.assertFalse(any(l.startswith("sb cp ") for l in lines_fail))


if __name__ == "__main__":
    unittest.main()
