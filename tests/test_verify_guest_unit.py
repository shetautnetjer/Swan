#!/usr/bin/env python3
"""Unit tests for scripts/verify_guest.py workspace scoping, cargo env, and language selection."""
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "scripts"))

import verify_guest  # noqa: E402


class TestVerifyGuestUnit(unittest.TestCase):
    def test_rust_workspace_respects_default_members_and_omits_all_features(self) -> None:
        with tempfile.TemporaryDirectory() as d:
            tree = Path(d)
            (tree / "Cargo.toml").write_text(
                '[workspace]\nmembers = ["crates/a", "crates/py-ext"]\ndefault-members = ["crates/a"]\n',
                encoding="utf-8",
            )
            whole_steps = verify_guest.steps_for("rust", tree, packages=[])
            check_cmd = dict((name, cmd) for name, cmd, *_ in whole_steps)["cargo check"]
            self.assertEqual(check_cmd, ["cargo", "check", "--all-targets", "--message-format=json"])
            self.assertNotIn("--workspace", check_cmd)

            pkg_steps = verify_guest.steps_for("rust", tree, packages=["a"])
            pkg_check = dict((name, cmd) for name, cmd, *_ in pkg_steps)["cargo check"]
            self.assertIn("-p", pkg_check)
            self.assertIn("a", pkg_check)
            self.assertNotIn("--all-features", pkg_check)

            whole_all = verify_guest.steps_for("rust", tree, packages=[], all_features=True)
            whole_all_check = dict((name, cmd) for name, cmd, *_ in whole_all)["cargo check"]
            self.assertIn("--all-features", whole_all_check)
            self.assertNotIn("--workspace", whole_all_check)

    def test_rust_workspace_all_features_without_default_members(self) -> None:
        with tempfile.TemporaryDirectory() as d:
            tree = Path(d)
            (tree / "Cargo.toml").write_text('[workspace]\nmembers = ["crates/a"]\n', encoding="utf-8")
            steps = verify_guest.steps_for("rust", tree, packages=[], all_features=True)
            check_cmd = dict((name, cmd) for name, cmd, *_ in steps)["cargo check"]
            self.assertIn("--workspace", check_cmd)
            self.assertIn("--all-features", check_cmd)

    def test_base_cache_matches_checks_all_features(self) -> None:
        cached = {"packages": [], "langs": ["rust"], "all_features": False}
        self.assertTrue(verify_guest.base_cache_matches(cached, [], ["rust"], False))
        self.assertFalse(verify_guest.base_cache_matches(cached, [], ["rust"], True))

    def test_cargo_env_disables_debug_and_incremental(self) -> None:
        env = verify_guest.configure_cargo_env({})
        self.assertEqual(env["CARGO_PROFILE_DEV_DEBUG"], "0")
        self.assertEqual(env["CARGO_INCREMENTAL"], "0")
        self.assertEqual(env["CARGO_TARGET_DIR"], "/tmp/v-cargo-target")

    def test_polyglot_rust_change_ignores_unrelated_deep_test_py(self) -> None:
        with tempfile.TemporaryDirectory() as d:
            tree = Path(d)
            (tree / "Cargo.toml").write_text('[package]\nname = "demo"\nversion = "0.1.0"\n', encoding="utf-8")
            (tree / "crates" / "a" / "src").mkdir(parents=True)
            (tree / "crates" / "a" / "src" / "lib.rs").write_text("pub fn f() {}\n", encoding="utf-8")
            (tree / "testing" / "helper").mkdir(parents=True)
            (tree / "testing" / "helper" / "test_foo.py").write_text("def test_x(): pass\n", encoding="utf-8")
            langs = verify_guest.languages(tree, changed=["crates/a/src/lib.rs"])
            self.assertEqual(langs, ["rust"])


if __name__ == "__main__":
    unittest.main()
