"""Check local SDK resolution with real wkg and no registry access."""

import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from check_wit_release import check_sdk
from prepare_wit import prepare


class PrepareWitTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        root = Path(temporary.name)
        self.contract = root / "local contract"
        self.contract.mkdir()
        self.world = self.contract / "world.wit"
        self.world.write_text("package tarantool:tarantool@0.4.0;\nworld guest {}\n")
        self.sdk = root / "sdk"
        runtime = self.sdk / "wit/runtime"
        runtime.mkdir(parents=True)
        (runtime / "host.wit").write_text("package docs:adder@0.1.3;\ninterface zlib {}\n")
        self.imports = self.sdk / "wit/sdk.wit"
        self.imports.write_text(
            "package example:sdk;\nworld example {\n"
            "  include tarantool:tarantool/guest@0.4.0;\n"
            "  import docs:adder/zlib@0.1.3;\n}\n"
        )
        (self.sdk / "wkg.toml").write_text('[overrides]\n"docs:adder" = { path = "wit/runtime" }\n')
        (self.sdk / "wkg.lock").write_text("version = 1\npackages = []\n")
        config = root / "config.toml"
        config.write_text("")
        env = patch.dict(os.environ, WKG_CONFIG_FILE=str(config), WKG_CACHE_DIR=str(root / "cache"))
        env.start()
        self.addCleanup(env.stop)

    def test_local_edits_preserve_published_files_and_other_overrides(self):
        originals = {p: p.read_bytes() for p in self.sdk.glob("wkg.*")}
        deps = self.sdk / "wit/deps"
        for edit in ("", "// next change\n"):
            self.world.write_text(self.world.read_text() + edit)
            prepare(self.sdk, self.contract, "auto")
            self.assertEqual((deps / "tarantool-tarantool-0.4.0/world.wit").read_bytes(),
                             self.world.read_bytes())
            self.assertTrue((deps / "docs-adder-0.1.3/host.wit").is_file())
            for path, data in originals.items():
                self.assertEqual(path.read_bytes(), data)

    @patch("prepare_wit.subprocess.run")
    def test_registry_for_previous_version_and_release(self, run):
        prepare(self.sdk, self.contract, "registry")
        self.assertEqual(run.call_args.kwargs["cwd"], self.sdk)
        run.reset_mock()
        self.imports.write_text(self.imports.read_text().replace("@0.4.0", "@0.3.0"))
        prepare(self.sdk, self.contract, "auto")
        self.assertEqual(run.call_args.kwargs["cwd"], self.sdk)

    def test_mixed_versions(self):
        self.imports.write_text(self.imports.read_text().replace(
            "docs:adder/zlib@0.1.3", "tarantool:tarantool/types@0.3.0",
        ))
        with self.assertRaisesRegex(ValueError, "multiple Tarantool WIT versions"):
            prepare(self.sdk, self.contract, "auto")

    def test_release_requires_published_lock_and_portable_manifest(self):
        (self.sdk / "wkg.lock").write_text(
            '[[packages]]\nname = "tarantool:tarantool"\nregistry = "ghcr.io"\n'
            '[[packages.versions]]\nrequirement = "=0.4.0"\nversion = "0.4.0"\n'
            'digest = "sha256:expected"\n'
        )
        check_sdk(self.sdk, "0.4.0", "sha256:expected")
        with self.assertRaisesRegex(ValueError, "must pin"):
            check_sdk(self.sdk, "0.4.0", "sha256:changed")
        with self.assertRaisesRegex(ValueError, "must pin"):
            check_sdk(self.sdk, "0.5.0", "sha256:expected")
        (self.sdk / "wkg.toml").write_text(
            '[overrides]\n"tarantool:tarantool" = { path = "../local contract" }\n'
        )
        with self.assertRaisesRegex(ValueError, "overrides"):
            check_sdk(self.sdk, "0.4.0", "sha256:expected")


if __name__ == "__main__":
    unittest.main()
