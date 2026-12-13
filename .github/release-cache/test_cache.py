import hashlib
import importlib.util
import io
import json
import types
from pathlib import Path
import tarfile
import tempfile
import subprocess
import unittest
from unittest import mock
import zipfile

spec = importlib.util.spec_from_file_location("release_cache", Path(__file__).with_name("cache.py"))
cache = importlib.util.module_from_spec(spec)
spec.loader.exec_module(cache)


def payload(path, metadata, entries):
    with tarfile.open(path, "w:gz") as archive:
        data = json.dumps(metadata).encode()
        entry = tarfile.TarInfo("metadata.json")
        entry.size = len(data)
        archive.addfile(entry, io.BytesIO(data))
        for name, value, kind in entries:
            entry = tarfile.TarInfo(name)
            entry.type = kind
            if kind == tarfile.REGTYPE:
                entry.size = len(value)
                archive.addfile(entry, io.BytesIO(value))
            else:
                entry.linkname = value.decode()
                archive.addfile(entry)


class CacheTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.root = Path(self.temp.name)
        self.addCleanup(self.temp.cleanup)
        self.metadata = {"platform": "linux", "format": 1}
        self.archive = self.root / "cache.tar.gz"
        self.destination = self.root / "destination"
        self.destination.mkdir()

    def test_extract_roundtrip(self):
        payload(self.archive, self.metadata, [("cache/a/b", b"verified object", tarfile.REGTYPE)])
        self.assertEqual(cache.extract(self.archive, self.destination, self.metadata), 1)
        self.assertEqual((self.destination / "a/b").read_bytes(), b"verified object")

    def test_refuses_incompatible_or_malformed_entries(self):
        cases = [
            ([("cache/../../escape", b"x", tarfile.REGTYPE)], self.metadata),
            ([("cache/../escape", b"x", tarfile.REGTYPE)], self.metadata),
            ([("cache/C:escape", b"x", tarfile.REGTYPE)], self.metadata),
            ([("cache/NUL.log", b"x", tarfile.REGTYPE)], self.metadata),
            ([("cache/alias./data", b"x", tarfile.REGTYPE)], self.metadata),
            ([("cache//alias", b"x", tarfile.REGTYPE)], self.metadata),
            ([("cache/a\\..\\escape", b"x", tarfile.REGTYPE)], self.metadata),
            ([("cache/link", b"../../escape", tarfile.SYMTYPE)], self.metadata),
            ([("cache/a", b"x", tarfile.REGTYPE), ("cache/a", b"y", tarfile.REGTYPE)], self.metadata),
            ([("cache/a", b"x", tarfile.REGTYPE)], {"platform": "windows"}),
        ]
        for number, (entries, expected) in enumerate(cases):
            with self.subTest(case=number):
                target = self.root / f"case-{number}"
                target.mkdir()
                payload(self.archive, self.metadata, entries)
                with self.assertRaises((ValueError, FileExistsError)):
                    cache.extract(self.archive, target, expected)
        self.assertFalse((self.root / "escape").exists())

    def test_bounds_expanded_payload(self):
        payload(self.archive, self.metadata, [("cache/a", b"1234", tarfile.REGTYPE)])
        with mock.patch.object(cache, "MAX_CONTENT", 3):
            with self.assertRaisesRegex(ValueError, "size limit"):
                cache.extract(self.archive, self.destination, self.metadata)

    def test_previous_run_must_match_the_public_stable_tag_and_commit(self):
        commit = "1" * 40
        current = "2" * 40
        release = {"tag_name": "v0.2.5", "draft": False, "prerelease": False}
        workflow = {"event": "push", "status": "completed", "conclusion": "success",
                    "head_branch": "v0.2.5", "head_sha": commit, "id": 71,
                    "repository": {"full_name": "xadips/voidview"},
                    "head_repository": {"full_name": "xadips/voidview"}}
        with mock.patch.object(cache, "gh_json", side_effect=[release, {"workflow_runs": [workflow]}]), \
             mock.patch.object(cache, "run", return_value=commit), \
             mock.patch.object(cache.subprocess, "run"):
            self.assertEqual(cache.published_producer("xadips/voidview", current), ("v0.2.5", commit, 71))
        for key, bad in [("head_branch", "main"), ("head_sha", current),
                         ("event", "workflow_dispatch"), ("conclusion", "failure"),
                         ("head_repository", {"full_name": "other/voidview"})]:
            altered = dict(workflow, **{key: bad})
            with self.subTest(key=key), \
                 mock.patch.object(cache, "gh_json", side_effect=[release, {"workflow_runs": [altered]}]), \
                 mock.patch.object(cache, "run", return_value=commit), \
                 mock.patch.object(cache.subprocess, "run"):
                with self.assertRaisesRegex(ValueError, "no completed"):
                    cache.published_producer("xadips/voidview", current)

    def test_restore_verifies_digest_and_attestation_before_installing(self):
        commit = "1" * 40
        current = "2" * 40
        payload(self.archive, self.metadata, [("cache/a", b"verified object", tarfile.REGTYPE)])
        artifact_zip = self.root / "source.zip"
        with zipfile.ZipFile(artifact_zip, "w") as archive:
            archive.write(self.archive, "cache.tar.gz")
        data = artifact_zip.read_bytes()
        listing = {"artifacts": [{"id": 7, "name": "voidview-rust-cache-linux-v1",
                                  "expired": False, "size_in_bytes": len(data),
                                  "digest": "sha256:" + hashlib.sha256(data).hexdigest()}]}
        target = self.root / "restored"
        args = types.SimpleNamespace(directory=str(target), repo="xadips/voidview", platform="linux")
        calls = []

        def fake_run(command, **_kwargs):
            if command[:2] == ["git", "rev-parse"]:
                return current
            if command[:3] == ["gh", "attestation", "verify"]:
                calls.append(command)
                self.assertFalse(target.exists())
                return "{}"
            raise AssertionError(command)

        def fake_download(command, **kwargs):
            self.assertIn("/artifacts/7/zip", command[-1])
            kwargs["stdout"].write(data)

        with mock.patch.object(cache, "run", side_effect=fake_run), \
             mock.patch.object(cache, "published_producer", return_value=("v0.2.5", commit, 71)), \
             mock.patch.object(cache, "gh_json", return_value=listing), \
             mock.patch.object(cache, "compatibility", return_value=self.metadata), \
             mock.patch.object(cache.subprocess, "run", side_effect=fake_download):
            cache.restore(args)
        self.assertEqual((target / "a").read_bytes(), b"verified object")
        self.assertIn("refs/tags/v0.2.5", calls[0])
        self.assertIn(commit, calls[0])
        self.assertIn("--deny-self-hosted-runners", calls[0])

        target_untrusted = self.root / "untrusted"
        args.directory = str(target_untrusted)
        def reject_attestation(command, **kwargs):
            if command[:3] == ["gh", "attestation", "verify"]:
                raise subprocess.CalledProcessError(1, command)
            return fake_run(command, **kwargs)

        with mock.patch.object(cache, "run", side_effect=reject_attestation), \
             mock.patch.object(cache, "published_producer", return_value=("v0.2.5", commit, 71)), \
             mock.patch.object(cache, "gh_json", return_value=listing), \
             mock.patch.object(cache.subprocess, "run", side_effect=fake_download):
            with self.assertRaises(subprocess.CalledProcessError):
                cache.restore(args)
        self.assertFalse(target_untrusted.exists())

        target2 = self.root / "bad-digest"
        args.directory = str(target2)
        listing["artifacts"][0]["digest"] = "sha256:" + "0" * 64
        with mock.patch.object(cache, "run", side_effect=fake_run), \
             mock.patch.object(cache, "published_producer", return_value=("v0.2.5", commit, 71)), \
             mock.patch.object(cache, "gh_json", return_value=listing), \
             mock.patch.object(cache.subprocess, "run", side_effect=fake_download):
            with self.assertRaisesRegex(ValueError, "digest"):
                cache.restore(args)
        self.assertFalse(target2.exists())

    def test_cache_restore_failure_is_cold_and_does_not_create_directory(self):
        target = self.root / "new-cache"
        args = ["cache.py", "restore", "--platform", "linux", "--target", "test",
                "--abi", "test", "--sccache", "test", "--directory", str(target),
                "--repo", "xadips/voidview"]
        with mock.patch("sys.argv", args), mock.patch.object(cache, "restore", side_effect=ValueError("bad digest")):
            self.assertEqual(cache.main(), 0)
        self.assertFalse(target.exists())


if __name__ == "__main__":
    unittest.main()
