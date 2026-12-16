import importlib.util
from pathlib import Path
import unittest

spec = importlib.util.spec_from_file_location('linux_abi', Path(__file__).with_name('linux_abi.py'))
abi = importlib.util.module_from_spec(spec)
spec.loader.exec_module(abi)


class FingerprintTests(unittest.TestCase):
    def test_native_changes_invalidate_but_unrelated_changes_do_not(self):
        base = [f'{name}\t1\n' for name in sorted(abi.REQUIRED)]
        expected = abi.fingerprint(base)
        self.assertEqual(expected, abi.fingerprint(reversed(base)))
        self.assertEqual(expected, abi.fingerprint(base + ['sway\t2\n', 'libgl1:amd64\t3\n', 'libdbus-1-3:amd64\t4\n']))
        self.assertNotEqual(expected, abi.fingerprint(base + ['libllvm19\t2\n']))
        self.assertNotEqual(expected, abi.fingerprint(base + ['linux-libc-dev:amd64\t2\n']))
        self.assertNotEqual(abi.fingerprint(base + ['libexample-dev:amd64\t1\n']),
                            abi.fingerprint(base + ['libexample-dev:amd64\t2\n']))
        self.assertNotEqual(expected, abi.fingerprint([line.replace('gcc\t1', 'gcc\t2') for line in base]))

    def test_missing_and_duplicate_inputs_fail_closed(self):
        base = [f'{name}\t1\n' for name in sorted(abi.REQUIRED)]
        with self.assertRaises(ValueError):
            abi.fingerprint(base[1:])
        with self.assertRaises(ValueError):
            abi.fingerprint(base + base[:1])
