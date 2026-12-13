import os
from pathlib import Path
import subprocess
import tempfile
import unittest


@unittest.skipUnless(os.name == "posix", "uses POSIX fixture executables")
class WrapperTests(unittest.TestCase):
    def test_only_registry_libraries_are_cached(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            wrapper = root / "wrapper"
            source = Path(__file__).with_name("rustc-wrapper.rs")
            subprocess.run(["rustc", "--edition=2024", str(source), "-o", str(wrapper)], check=True)
            log = root / "calls"
            rustc = root / "fake-rustc"
            rustc.write_text('#!/bin/sh\nprintf "rustc\\n" >> "$TEST_LOG"\n')
            rustc.chmod(0o755)
            sccache = root / "fake-sccache"
            sccache.write_text('#!/bin/sh\nprintf "sccache\\n" >> "$TEST_LOG"\nexec "$@"\n')
            sccache.chmod(0o755)
            registry = root / "cargo/registry/src/example/dependency"
            registry.mkdir(parents=True)
            workspace = root / "workspace"
            workspace.mkdir()
            env = os.environ | {"CARGO_HOME": str(root / "cargo"), "TEST_LOG": str(log),
                                "VOIDVIEW_SCCACHE": str(sccache)}
            cases = [
                (registry, ["--crate-name", "dependency", "--crate-type", "lib"], True),
                (registry, ["--crate-name", "build_script_build", "--crate-type", "bin"], False),
                (registry, ["--crate-name", "binary", "--crate-type", "bin"], False),
                (workspace, ["--crate-name", "workspace", "--crate-type", "lib"], False),
                (None, ["-vV"], False),
            ]
            for manifest, args, expected in cases:
                with self.subTest(manifest=manifest, args=args):
                    log.write_text("")
                    current = env.copy()
                    if manifest is None:
                        current.pop("CARGO_MANIFEST_DIR", None)
                    else:
                        current["CARGO_MANIFEST_DIR"] = str(manifest)
                    subprocess.run([str(wrapper), str(rustc), *args], env=current, check=True)
                    lines = log.read_text().splitlines()
                    self.assertEqual(lines, ["sccache", "rustc"] if expected else ["rustc"])

            env["CARGO_MANIFEST_DIR"] = str(registry)
            args = [str(wrapper), str(rustc), "--crate-name", "dependency", "--crate-type", "lib"]
            for status, expected_status, expected_calls in [
                (2, 0, ["sccache", "rustc"]),
                (1, 1, ["sccache"]),
            ]:
                with self.subTest(sccache_status=status):
                    sccache.write_text(f'#!/bin/sh\nprintf "sccache\\n" >> "$TEST_LOG"\nexit {status}\n')
                    log.write_text("")
                    result = subprocess.run(args, env=env)
                    self.assertEqual(result.returncode, expected_status)
                    self.assertEqual(log.read_text().splitlines(), expected_calls)


if __name__ == "__main__":
    unittest.main()
