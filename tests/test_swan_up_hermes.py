#!/usr/bin/env python3
"""Tests for swan-up connect_hermes stale-path rewiring."""

import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

REPO = Path(__file__).resolve().parent.parent
SWAN_UP = REPO / "scripts" / "swan-up"


class SwanUpHermesTests(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="swan-up-hermes-"))
        self.addCleanup(lambda: shutil.rmtree(self.tmp, ignore_errors=True))

        # Fake hermes CLI that reports swan as registered when config.yaml has it.
        self.bin_dir = self.tmp / "bin"
        self.bin_dir.mkdir()
        hermes = self.bin_dir / "hermes"
        hermes.write_text(
            "#!/usr/bin/env bash\n"
            "set -euo pipefail\n"
            "if [ \"${1:-}\" = \"plugins\" ] && [ \"${2:-}\" = \"enable\" ]; then\n"
            "  exit 0\n"
            "fi\n"
            "if [ \"${1:-}\" = \"mcp\" ] && [ \"${2:-}\" = \"list\" ]; then\n"
            "  cfg=\"${HERMES_HOME}/config.yaml\"\n"
            "  if [ -f \"$cfg\" ] && grep -q '^  swan:' \"$cfg\"; then\n"
            "    echo '  swan  stdio'\n"
            "  fi\n"
            "  exit 0\n"
            "fi\n"
            "exit 1\n"
        )
        hermes.chmod(0o755)

        # Minimal Swan prefix with the Hermes plugin.
        self.root = self.tmp / "swan-root"
        self.prefix = self.root / "versions" / "abcdef123456"
        plugin_dir = self.prefix / "integrations" / "hermes" / "swan"
        plugin_dir.mkdir(parents=True)
        (plugin_dir / "plugin.yaml").write_text("name: swan\n")
        (plugin_dir / "__init__.py").write_text("# stub\n")
        self.maps = self.root / "maps"
        self.maps.mkdir()
        self.target_bin = self.root / "current" / "bin" / "swan"

        # Hermes home with default config + a profile pointing at a stale Swan path.
        self.hermes_home = self.tmp / "hermes-home"
        self.hermes_home.mkdir()
        (self.hermes_home / "config.yaml").write_text("model: test\n")
        self.profile = self.hermes_home / "profiles" / "work"
        self.profile.mkdir(parents=True)
        self.profile_cfg = self.profile / "config.yaml"
        self.profile_cfg.write_text(
            "model: test\n"
            "mcp_servers:\n"
            "  swan:\n"
            "    command: /old/tools/Swan/bin/swan\n"
            "    args:\n"
            "      - serve\n"
            "      - --maps\n"
            "      - /old/maps\n"
            "    enabled: true\n"
            "    disabled_tools:\n"
            "      - find_unused_symbols\n"
            "  other:\n"
            "    command: /usr/bin/other\n"
        )

    def test_connect_hermes_rewires_stale_swan_command(self):
        env = dict(os.environ)
        env["PATH"] = f"{self.bin_dir}:{env.get('PATH', '')}"
        env["SWAN_HERMES_HOME"] = str(self.hermes_home)
        env["PREFIX"] = str(self.prefix)

        # Source swan-up functions without running its top-level dispatch.
        lib = self.tmp / "swan-up-lib.sh"
        lines = SWAN_UP.read_text().splitlines()
        body = []
        for line in lines:
            if line.startswith('case "${1:-}" in'):
                break
            body.append(line)
        lib.write_text("\n".join(body) + "\n")

        res = subprocess.run(
            [
                "bash",
                "-c",
                f'source "{lib}" && connect_hermes "{self.target_bin}" "{self.maps}" "{self.root}"',
            ],
            env=env,
            capture_output=True,
            text=True,
            check=True,
        )
        cfg = self.profile_cfg.read_text()
        self.assertIn(f"command: {self.target_bin}", cfg, f"stdout={res.stdout}\ncfg=\n{cfg}")
        self.assertIn(f"- {self.maps}", cfg, f"stdout={res.stdout}\ncfg=\n{cfg}")
        self.assertNotIn("/old/tools/Swan/bin/swan", cfg)
        self.assertNotIn("/old/maps", cfg)
        # User tool-filter keys and other servers are preserved.
        self.assertIn("enabled: true", cfg)
        self.assertIn("disabled_tools:", cfg)
        self.assertIn("- find_unused_symbols", cfg)
        self.assertIn("command: /usr/bin/other", cfg)


if __name__ == "__main__":
    unittest.main()
