#!/usr/bin/env python3
"""Tests for scripts/swan-space and spaces/profiles/."""
import importlib.machinery
import importlib.util
import json
import os
import stat
import subprocess
import sys
import tarfile
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SWAN_SPACE = ROOT / "scripts" / "swan-space"


def load_swan_space():
    loader = importlib.machinery.SourceFileLoader("swan_space_mod", str(SWAN_SPACE))
    spec = importlib.util.spec_from_loader("swan_space_mod", loader)
    mod = importlib.util.module_from_spec(spec)
    loader.exec_module(mod)
    return mod


class TestSwanSpace(unittest.TestCase):
    def run_space(self, *args: str, env: dict[str, str] | None = None) -> subprocess.CompletedProcess:
        return subprocess.run(
            [str(SWAN_SPACE), *args],
            capture_output=True,
            text=True,
            env=env,
        )

    def test_doctor_json_and_human(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            stub_bin = Path(tmp) / "bin"
            stub_bin.mkdir()
            cua_stub = stub_bin / "cua"
            cua_stub.write_text("#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo \"cua 0.27.7\"; exit 0; fi\nexit 0\n", encoding="utf-8")
            cua_stub.chmod(0o755)
            env = {**os.environ, "HOME": tmp, "PATH": f"{stub_bin}:{os.environ.get('PATH', '')}"}
            r_json = self.run_space("doctor", "--json", env=env)
            self.assertEqual(r_json.returncode, 0, r_json.stderr)
            data = json.loads(r_json.stdout)
            self.assertTrue(data["cua"]["installed"])
            self.assertEqual(data["cua"]["version"], "cua 0.27.7")
            self.assertIn("kvm", data)
            self.assertIn("qemu", data)
            self.assertIn("checkpoints", data)
            self.assertIn("disk", data)
            self.assertIn("dev-firecracker", data["profiles"])
            self.assertIn("re-qemu", data["profiles"])

            r_human = self.run_space("doctor", env=env)
            self.assertEqual(r_human.returncode, 0, r_human.stderr)
            self.assertIn("cua:", r_human.stdout)
            self.assertIn("qemu:", r_human.stdout)

    def test_doctor_reports_missing_cua(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            empty_bin = Path(tmp) / "bin"
            empty_bin.mkdir()
            (empty_bin / "python3").symlink_to(sys.executable)
            env = {**os.environ, "HOME": tmp, "PATH": str(empty_bin)}
            r_json = self.run_space("doctor", "--json", env=env)
            self.assertEqual(r_json.returncode, 1, r_json.stderr)
            data = json.loads(r_json.stdout)
            self.assertFalse(data["cua"]["installed"])
            self.assertFalse(data["ok"])

    def test_build_profile_dry_run_firecracker_and_qemu(self) -> None:
        r_fc = self.run_space("build-profile", "dev-firecracker", "--dry-run", "--json")
        self.assertEqual(r_fc.returncode, 0, r_fc.stderr)
        fc = json.loads(r_fc.stdout)
        create_fc = fc["commands"][0]
        self.assertIn("--kind", create_fc)
        self.assertEqual(create_fc[create_fc.index("--kind") + 1], "microvm")
        self.assertEqual(create_fc[create_fc.index("--runtime") + 1], "firecracker")
        self.assertIn("--headless", create_fc)
        self.assertEqual(Path(fc["commands"][1][0]).name, "cua")
        self.assertEqual(fc["commands"][1][1], "spaces")
        exec_fc = fc["commands"][2][-1]
        self.assertIn("blackhole 10.0.0.0/8", exec_fc)
        self.assertIn("rustup.rs", exec_fc)
        self.assertIn("go.dev/dl/", exec_fc)
        self.assertIn("nodejs.org/dist/", exec_fc)
        self.assertIn("pyright@1.1.396", exec_fc)
        self.assertIn("/etc/profile.d/swan-toolchains.sh", exec_fc)
        self.assertIn("cargo --version", exec_fc)
        self.assertIn("go version", exec_fc)
        self.assertIn("python3 --version", exec_fc)
        self.assertIn("node --version", exec_fc)
        self.assertIn("df -h /", exec_fc)

        with tempfile.TemporaryDirectory() as tmp:
            m = Path(tmp) / "re-qemu-manifest.json"
            m.write_text(json.dumps({
                "schema_version": 2,
                "name": "re-qemu",
                "kind": "vm",
                "runtime": "qemu",
                "image": "linux",
                "headless": False,
                "forkable": True,
                "cpu": 4,
                "memory": "8GB",
                "network_bake": "default",
                "network_analysis": "none",
                "checkpoint": "greed-re-v1",
                "packages": ["binutils"],
            }), encoding="utf-8")
            r_qemu = self.run_space("build-profile", "re-qemu", "--manifest", str(m), "--dry-run", "--json")
            self.assertEqual(r_qemu.returncode, 0, r_qemu.stderr)
            qm = json.loads(r_qemu.stdout)
            create_qm = qm["commands"][0]
            self.assertEqual(create_qm[create_qm.index("--kind") + 1], "vm")
            self.assertEqual(create_qm[create_qm.index("--runtime") + 1], "qemu")
            self.assertIn("--forkable", create_qm)
            self.assertEqual(create_qm[create_qm.index("--network") + 1], "default")
            self.assertNotIn("--gpu", create_qm)

    def test_warm_dry_run_and_secret_git_exclusion(self) -> None:
        mod = load_swan_space()
        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp) / "myrepo"
            (repo / ".git").mkdir(parents=True)
            (repo / ".git" / "config").write_text("[remote \"origin\"]\n\turl = https://secret@github.com/x/y.git\n", encoding="utf-8")
            (repo / ".env").write_text("API_KEY=supersecret\n", encoding="utf-8")
            (repo / ".env.local").write_text("TOKEN=abc\n", encoding="utf-8")
            (repo / "id_rsa").write_text("PRIVATE KEY\n", encoding="utf-8")
            (repo / "cert.pem").write_text("PEM\n", encoding="utf-8")
            (repo / ".npmrc").write_text("//registry.npmjs.org/:_authToken=xyz\n", encoding="utf-8")
            (repo / "Cargo.lock").write_text("version = 3\n", encoding="utf-8")
            (repo / "src").mkdir()
            (repo / "src" / "main.rs").write_text("fn main() {}\n", encoding="utf-8")

            r = self.run_space("warm", str(repo), "--profile", "dev-firecracker", "--dry-run", "--json")
            self.assertEqual(r.returncode, 0, r.stderr)
            plan = json.loads(r.stdout)
            self.assertTrue(plan["checkpoint"].startswith("swan-warm-myrepo-"))
            self.assertNotEqual(plan["lockfile_hash"], "nolock")
            self.assertIn(".git", plan["excluded_patterns"])
            self.assertIn(".env", plan["excluded_patterns"])

            tgz = Path(tmp) / "clean.tgz"
            mod.make_clean_tarball(repo, tgz)
            with tarfile.open(tgz, "r:gz") as tf:
                names = set(tf.getnames())
            self.assertIn("src/main.rs", names)
            self.assertIn("Cargo.lock", names)
            for forbidden in (".git/config", ".env", ".env.local", "id_rsa", "cert.pem", ".npmrc"):
                self.assertNotIn(forbidden, names)
            warm_exec = plan["commands"][2][-1]
            self.assertIn('CARGO_TARGET_DIR="/tmp/v-cargo-target"', warm_exec)
            self.assertIn("cargo fetch && cargo check --all-targets;", warm_exec)
            self.assertNotIn("cargo fetch && cargo check --all-targets || true", warm_exec)
            self.assertNotIn("go mod download && go build ./... || true", warm_exec)

    def test_replace_checkpoint_guard_and_export_patch_deletions(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_p = Path(tmp)
            bin_dir = tmp_p / "bin"
            bin_dir.mkdir()
            log_file = tmp_p / "cua.log"
            guest_tgz = tmp_p / "guest.tgz"

            repo = tmp_p / "repo"
            repo.mkdir()
            (repo / "keep.txt").write_text("keep\n", encoding="utf-8")
            (repo / "drop.txt").write_text("drop\n", encoding="utf-8")
            subprocess.run(["git", "-C", str(repo), "init", "-q"], check=True)
            subprocess.run(["git", "-C", str(repo), "add", "-A"], check=True)
            subprocess.run(
                ["git", "-C", str(repo), "-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "base"],
                check=True,
            )

            guest_src = tmp_p / "guest_src"
            guest_src.mkdir()
            (guest_src / "keep.txt").write_text("keep\n", encoding="utf-8")
            (guest_src / "added.txt").write_text("added\n", encoding="utf-8")
            with tarfile.open(guest_tgz, "w:gz") as tf:
                tf.add(guest_src / "keep.txt", arcname="keep.txt")
                tf.add(guest_src / "added.txt", arcname="added.txt")

            cua = bin_dir / "cua"
            cua.write_text(
                f"""#!/usr/bin/env python3
import shutil, sys
with open({str(log_file)!r}, "a") as f:
    f.write(" ".join(sys.argv[1:]) + "\\n")
args = sys.argv[1:]
if args[:2] == ["sb", "checkpoints"] and len(args) == 2:
    print("swan-test-v4  from swan-test-v4-base (firecracker), pinned")
    print("swan-space-dev-base  from build (firecracker), pinned")
    sys.exit(0)
if args[:2] == ["sb", "cp"]:
    shutil.copyfile({str(guest_tgz)!r}, args[3])
    sys.exit(0)
sys.exit(0)
""",
                encoding="utf-8",
            )
            cua.chmod(cua.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)
            env = os.environ.copy()
            env["PATH"] = f"{bin_dir}:{env['PATH']}"

            # Existing checkpoint without --replace fails
            r_exist = subprocess.run(
                [str(SWAN_SPACE), "build-profile", "dev-firecracker"],
                capture_output=True, text=True, env=env,
            )
            self.assertNotEqual(r_exist.returncode, 0)
            self.assertIn("already exists", r_exist.stderr)

            # --replace refuses protected swan-test-* checkpoint
            r_prot = subprocess.run(
                [str(SWAN_SPACE), "build-profile", "dev-firecracker", "--checkpoint", "swan-test-v4", "--replace"],
                capture_output=True, text=True, env=env,
            )
            self.assertNotEqual(r_prot.returncode, 0)
            self.assertIn("refusing to --replace protected checkpoint", r_prot.stderr)

            # --replace allows swan-space-* checkpoint (unpin + rm before build)
            r_ok = subprocess.run(
                [str(SWAN_SPACE), "build-profile", "dev-firecracker", "--replace"],
                capture_output=True, text=True, env=env,
            )
            self.assertEqual(r_ok.returncode, 0, r_ok.stderr)
            log_text = log_file.read_text(encoding="utf-8")
            self.assertIn("sb checkpoints unpin swan-space-dev-base", log_text)
            self.assertIn("sb checkpoints rm swan-space-dev-base", log_text)

            # export-patch captures deleted files as well as added files
            patch_out = tmp_p / "out.patch"
            r_ep = subprocess.run(
                [str(SWAN_SPACE), "export-patch", "vm1", str(repo), "--out", str(patch_out)],
                capture_output=True, text=True, env=env,
            )
            self.assertEqual(r_ep.returncode, 0, r_ep.stderr)
            patch = patch_out.read_text(encoding="utf-8")
            self.assertIn("deleted file mode", patch)
            self.assertIn("drop.txt", patch)
            self.assertIn("new file mode", patch)
            self.assertIn("added.txt", patch)

    def test_fork_offline_default_and_export_patch_dry_run(self) -> None:
        r_fork = self.run_space("fork", "swan-test-v4", "my-fork", "--dry-run", "--json")
        self.assertEqual(r_fork.returncode, 0, r_fork.stderr)
        fk = json.loads(r_fork.stdout)
        self.assertTrue(fk["offline"])
        self.assertTrue(any("blackhole default" in " ".join(c) for c in fk["commands"]))

        r_online = self.run_space("fork", "swan-test-v4", "my-fork", "--online", "--dry-run", "--json")
        self.assertEqual(r_online.returncode, 0, r_online.stderr)
        self.assertFalse(json.loads(r_online.stdout)["offline"])

        r_ep = self.run_space("export-patch", "my-fork", str(ROOT), "--out", "/tmp/out.patch", "--dry-run", "--json")
        self.assertEqual(r_ep.returncode, 0, r_ep.stderr)
        ep = json.loads(r_ep.stdout)
        self.assertEqual(ep["action"], "export-patch")
        self.assertEqual(ep["out"], "/tmp/out.patch")

    def test_re_qemu_delegates_to_external_manifest_and_fails_closed_if_missing(self) -> None:
        env = os.environ.copy()
        env["SWAN_GREED_MANIFEST"] = "/nonexistent/re-qemu-manifest.json"
        r_miss = subprocess.run(
            [str(SWAN_SPACE), "build-profile", "re-qemu", "--dry-run", "--json"],
            capture_output=True, text=True, env=env,
        )
        self.assertEqual(r_miss.returncode, 2)
        self.assertIn("/nonexistent/re-qemu-manifest.json", r_miss.stderr)

        with tempfile.TemporaryDirectory() as tmp:
            tmp_p = Path(tmp)
            stage_src = tmp_p / "stage"
            stage_src.mkdir()
            (stage_src / "tool.sh").write_text("#!/bin/sh\necho ok\n", encoding="utf-8")
            manifest = tmp_p / "re-qemu-manifest.json"
            manifest.write_text(json.dumps({
                "schema_version": 2,
                "name": "re-qemu",
                "kind": "vm",
                "runtime": "qemu",
                "image": "linux",
                "headless": False,
                "forkable": True,
                "cpu": 4,
                "memory": "8GB",
                "network_bake": "default",
                "network_analysis": "none",
                "checkpoint": "greed-re-v1",
                "packages": ["binutils"],
                "python_venv": {"path": "/opt/greed-re-venv", "packages": ["pefile"]},
                "toolchains": {"node": "24", "python": True},
                "npm_global": ["rea-agents@6.10.1"],
                "host_staging": [{"name": "stage", "src_default": str(stage_src), "guest_dst": "/opt/greed", "mode": "0755"}],
                "env_profile": {"path": "/etc/profile.d/greed.sh", "exports": {"GHIDRA_HEADLESS_MAXMEM": "4G"}},
                "verify_cmd": "test -d /opt/greed",
            }), encoding="utf-8")
            r_ok = subprocess.run(
                [str(SWAN_SPACE), "build-profile", "re-qemu", "--manifest", str(manifest), "--dry-run", "--json"],
                capture_output=True, text=True,
            )
            self.assertEqual(r_ok.returncode, 0, r_ok.stderr)
            plan = json.loads(r_ok.stdout)
            self.assertEqual(plan["checkpoint"], "greed-re-v1")
            flat = " ".join(" ".join(c) for c in plan["commands"])
            self.assertIn("rea-agents@6.10.1", flat)
            self.assertIn("/opt/greed-re-venv", flat)
            self.assertIn("GHIDRA_HEADLESS_MAXMEM", flat)
            self.assertIn("sb cp", flat)
            self.assertIn("sb checkpoint", flat)

    def test_qemu_bake_preserves_slirp_10_0_2_0_24_and_enforces_host_egress(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            manifest = Path(tmp) / "re-qemu-manifest.json"
            manifest.write_text(json.dumps({
                "schema_version": 2,
                "name": "re-qemu",
                "kind": "vm",
                "runtime": "qemu",
                "image": "linux",
                "headless": False,
                "forkable": True,
                "cpu": 4,
                "memory": "8GB",
                "network_bake": "default",
                "network_analysis": "none",
                "checkpoint": "greed-re-v1",
                "packages": ["binutils"],
            }), encoding="utf-8")
            r = self.run_space("build-profile", "re-qemu", "--manifest", str(manifest), "--dry-run", "--json")
            self.assertEqual(r.returncode, 0, r.stderr)
            plan = json.loads(r.stdout)
            flat = "\n".join(" ".join(c) for c in plan["commands"])
            self.assertNotIn("blackhole 10.0.0.0/8", flat)
            self.assertIn("spaces egress local:", flat)
            self.assertIn("--deny 172.16.0.0/12", flat)

    def test_fork_offline_enforces_host_egress_deny_all(self) -> None:
        r = self.run_space("fork", "greed-re-v1", "test-vm", "--offline", "--dry-run", "--json")
        self.assertEqual(r.returncode, 0, r.stderr)
        fk = json.loads(r.stdout)
        self.assertTrue(any(Path(c[0]).name == "cua" and c[1:4] == ["spaces", "egress", "local:test-vm"] and "--deny" in c and "all" in c for c in fk["commands"]))
        self.assertTrue(any("blackhole default" in " ".join(c) for c in fk["commands"]))

    def test_replace_allows_greed_re_prefix_and_refuses_swan_test(self) -> None:
        mod = load_swan_space()
        with tempfile.TemporaryDirectory() as tmp:
            tmp_p = Path(tmp)
            bin_dir = tmp_p / "bin"
            bin_dir.mkdir()
            log_file = tmp_p / "cua.log"
            cua = bin_dir / "cua"
            cua.write_text(
                f"""#!/usr/bin/env python3
import sys
with open({str(log_file)!r}, "a") as f:
    f.write(" ".join(sys.argv[1:]) + "\\n")
if sys.argv[1:3] == ["sb", "checkpoints"] and len(sys.argv) == 3:
    print("greed-re-v1  from build (qemu), pinned")
    print("swan-test-v4  from build (firecracker), pinned")
sys.exit(0)
""",
                encoding="utf-8",
            )
            cua.chmod(cua.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)
            self.assertEqual(mod.prepare_checkpoint_slot(str(cua), "swan-test-v4", True), 2)
            self.assertIsNone(mod.prepare_checkpoint_slot(str(cua), "greed-re-v1", True))
            log_text = log_file.read_text(encoding="utf-8")
            self.assertIn("sb checkpoints unpin greed-re-v1", log_text)
            self.assertIn("sb checkpoints rm greed-re-v1", log_text)

    def test_schema_v2_rejects_unpinned_npm_global_and_secret_staging(self) -> None:
        mod = load_swan_space()
        with self.assertRaises(ValueError):
            mod.validate_profile({
                "schema_version": 2,
                "name": "bad-npm",
                "kind": "microvm",
                "runtime": "firecracker",
                "npm_global": ["rea-agents"],
            })
        with self.assertRaises(ValueError):
            mod.validate_profile({
                "schema_version": 2,
                "name": "bad-stage",
                "kind": "microvm",
                "runtime": "firecracker",
                "host_staging": [{"name": "sec", "src_default": "/tmp/.env", "guest_dst": "/opt/x"}],
            })


if __name__ == "__main__":
    unittest.main()
