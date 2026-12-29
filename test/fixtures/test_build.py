"""Exercise the fixture CLI without Docker or a network connection."""

import shutil
import subprocess
import sys
import tempfile
import tomllib
import unittest
from pathlib import Path

from build import HERE, ROOT, fixtures, select


class FixtureTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.src = self.root / "test/fixtures"
        shutil.copytree(HERE, self.src)
        shutil.copytree(ROOT / "wit", self.root / "wit")
        contract = Path("third-party/tarantool-wit/wit")
        self.tarantool = self.root / contract
        shutil.copytree(ROOT / contract, self.tarantool)
        shutil.copyfile(ROOT / "wkg.lock", self.root / "wkg.lock")
        self.dist = self.root / "target/test-fixtures/dist"

    def build(self, *args, error=False):
        result = subprocess.run(
            [sys.executable, self.src / "build.py", *args],
            cwd=self.root,
            capture_output=True,
            text=True,
        )
        self.assertEqual(result.returncode != 0, error, result.stdout + result.stderr)
        return result.stderr if error else result.stdout

    def test_matrix(self):
        items = dict(fixtures())
        core = set(select(items, ["core"]))
        abi = set(select(items, ["abi"]))
        self.assertEqual(
            abi,
            {f"{name}-{lang}" for name in ("bridge", "values") for lang in ("go", "js", "python")},
        )
        self.assertTrue({"bridge-c", "values-c", "command-c", "exit-preview2"} <= core)
        self.assertFalse(core & abi)
        self.assertEqual(core | abi, set(items))

    def test_wit(self):
        self.build("--check-wit")
        self.assertFalse(list(self.dist.glob("*.wasm")))

    def test_wasi_digest(self):
        lock = self.root / "wkg.lock"
        packages = tomllib.loads(lock.read_text())["packages"]
        cli = next(p for p in packages if p["name"] == "wasi:cli")
        lock.write_text(lock.read_text().replace(cli["versions"][0]["digest"], "sha256:bad"))
        self.assertIn("differs from wkg.lock", self.build("--check-wit", "index-c", error=True))

    def test_stale_tarantool(self):
        source = self.tarantool / "index.wit"
        source.write_text(source.read_text() + "\n// changed\n")
        error = self.build("--check-wit", "bridge-c", error=True)
        self.assertIn("index.wit differs from", error)

    def test_new_tarantool_file(self):
        (self.tarantool / "new.wit").write_text("interface added {}\n")
        error = self.build("--check-wit", "bridge-c", error=True)
        self.assertIn("run just wit-fetch", error)

    def test_tarantool_version(self):
        (prepared,) = (self.root / "wit/deps").glob("tarantool-tarantool-*")
        prepared.rename(prepared.with_name("tarantool-tarantool-0.0.0"))
        error = self.build("--check-wit", "bridge-c", error=True)
        self.assertIn("run just wit-fetch", error)

    def test_stale_wasi(self):
        path = self.src / "wat/exit-preview2.wat"
        path.write_text(path.read_text().replace("@0.2.", "@0.1."))
        error = self.build("--check-wit", "exit-preview2", error=True)
        self.assertIn("imports wasi:cli/exit@0.1.", error)

    def test_preview1_adapter(self):
        path = self.src / "command/world.wit"
        path.write_text(path.read_text().replace("@0.2.3", "@0.2.4"))
        error = self.build("--check-wit", "command-c", error=True)
        self.assertIn("exports wasi:cli/run@0.2.4, expected 0.2.3", error)

    def test_wat_interfaces(self):
        path = self.src / "wat/probe.wat"
        for interface in (
            "tarantool:tarantool/database@0.0.0",
            "docs:adder/lua-callback@0.0.0",
            "wasi:cli/missing@0.2.12",
            "wasi:cli/run@0.2.12",
        ):
            with self.subTest(interface=interface):
                path.write_text(f'(component (import "{interface}" (instance)))')
                for args in (["--check-wit"], []):
                    error = self.build(*args, "probe", error=True)
                    self.assertIn(f"imports {interface}, expected", error)

    def test_removed_fixture(self):
        self.build("counter", "limits", "start")
        (self.src / "wat/counter.wat").unlink()
        removed = self.dist / "counter.wasm"
        stamp = self.dist.parent / "stamps/counter"
        untracked = self.dist / "local.wasm"
        untracked.touch()

        self.build("--check-wit")
        self.assertTrue(removed.exists())
        self.assertTrue(stamp.exists())

        self.build("limits")
        self.assertFalse(removed.exists())
        self.assertFalse(stamp.exists())
        self.assertTrue(untracked.exists())
        self.assertEqual(self.build("start"), "cached start\n")

    def test_cache(self):
        # SDK integration builds counter without fetching host WIT.
        shutil.rmtree(self.root / "wit")
        self.build("counter", "limits")
        self.assertEqual(self.build("counter", "limits"), "cached counter\ncached limits\n")
        source = self.src / "wat/counter.wat"
        source.write_text(source.read_text() + "\n;; changed\n")
        log = self.build("counter", "limits")
        self.assertIn("built counter", log)
        self.assertIn("cached limits", log)
        output = self.dist / "counter.wasm"
        expected = output.read_bytes()
        output.write_bytes(b"corrupt")
        self.assertIn("built counter", self.build("counter"))
        self.assertEqual(output.read_bytes(), expected)
        source.write_text("(invalid)")
        self.build("counter", error=True)
        self.assertEqual(output.read_bytes(), expected)
