#!/usr/bin/env python3
"""Transfer an attested dependency compiler cache between published release runs."""

import argparse
import hashlib
import io
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import zipfile

EPOCH = 1
MAX_ARCHIVE = 2 * 1024**3
MAX_CONTENT = 3 * 1024**3
MAX_FILES = 500_000
MAX_METADATA = 64 * 1024
STABLE = re.compile(r"v(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\Z")
SHA = re.compile(r"[0-9a-f]{40}\Z")
FILE_COMPONENT = re.compile(r"[A-Za-z0-9._-]+\Z")
WINDOWS_DEVICE = re.compile(r"(?:CON|PRN|AUX|NUL|COM[1-9]|LPT[1-9])(?:\.|$)", re.I)


def run(args, *, binary=False, cwd=None):
    result = subprocess.run(args, cwd=cwd, capture_output=True, check=True, timeout=180)
    return result.stdout if binary else result.stdout.decode("utf-8").strip()


def gh_json(path):
    return json.loads(run(["gh", "api", path]))


def compatibility(args):
    wrapper = Path(__file__).with_name("rustc-wrapper.rs")
    return {
        "format": EPOCH,
        "platform": args.platform,
        "target": args.target,
        "abi": args.abi,
        "rustc": run(["rustc", "-vV"]),
        "sccache": run([args.sccache, "--version"]),
        "wrapper_sha256": hashlib.sha256(wrapper.read_bytes()).hexdigest(),
    }


def pack(args):
    directory = Path(args.directory)
    if not directory.is_dir() or directory.is_symlink():
        raise ValueError("compiler cache directory is unavailable")
    output = Path(args.output)
    if output.exists() or directory.resolve() in output.resolve().parents:
        raise ValueError("cache archive needs a new path outside the cache directory")
    metadata = json.dumps(compatibility(args), sort_keys=True).encode("utf-8")
    if len(metadata) > MAX_METADATA:
        raise ValueError("compatibility metadata is too large")
    total = 0
    files = 0
    # The cache is opaque data. Never retain links or special files.
    with tarfile.open(args.output, "w:gz", compresslevel=1) as archive:
        info = tarfile.TarInfo("metadata.json")
        info.size = len(metadata)
        archive.addfile(info, io.BytesIO(metadata))
        for path in sorted(directory.rglob("*")):
            if path.is_symlink():
                raise ValueError("cache contains a symbolic link")
            if path.is_dir():
                continue
            if not path.is_file():
                raise ValueError("cache contains a special file")
            files += 1
            total += path.stat().st_size
            if files > MAX_FILES or total > MAX_CONTENT:
                raise ValueError("compiler cache exceeds its size limit")
            archive.add(path, arcname="cache/" + path.relative_to(directory).as_posix(), recursive=False)
    if Path(args.output).stat().st_size > MAX_ARCHIVE:
        raise ValueError("compressed compiler cache exceeds its size limit")
    print(f"Prepared {files} compiler-cache entries ({total} bytes)")


def extract(payload, destination, expected):
    seen = set()
    count = 0
    total = 0
    found_metadata = False
    with tarfile.open(payload, "r:gz") as archive:
        for entry in archive:
            name = entry.name
            if name in seen or not entry.isfile() or entry.size < 0:
                raise ValueError("cache contains a duplicate or non-regular entry")
            seen.add(name)
            if name == "metadata.json":
                if found_metadata or entry.size > MAX_METADATA:
                    raise ValueError("invalid cache metadata")
                source = archive.extractfile(entry)
                if source is None or json.load(source) != expected:
                    raise ValueError("compiler cache is incompatible")
                found_metadata = True
                continue
            if not found_metadata:
                raise ValueError("cache metadata must be first")
            prefix, *relative = name.split("/")
            if prefix != "cache" or not relative or any(
                not FILE_COMPONENT.fullmatch(part) or part.endswith(".") or WINDOWS_DEVICE.match(part)
                for part in relative
            ):
                raise ValueError("invalid cache entry path")
            count += 1
            total += entry.size
            if count > MAX_FILES or total > MAX_CONTENT:
                raise ValueError("compiler cache exceeds its size limit")
            target = destination.joinpath(*relative)
            target.parent.mkdir(parents=True, exist_ok=True)
            source = archive.extractfile(entry)
            if source is None:
                raise ValueError("cache entry has no data")
            with target.open("xb") as output:
                shutil.copyfileobj(source, output, length=1024 * 1024)
    if not found_metadata:
        raise ValueError("cache metadata is missing")
    return count


def published_producer(repo, current):
    release = gh_json(f"repos/{repo}/releases/latest")
    tag = release.get("tag_name", "")
    if release.get("draft") or release.get("prerelease") or not STABLE.fullmatch(tag):
        raise ValueError("latest release is not stable")
    run(["git", "-c", "gpg.ssh.allowedSignersFile=packaging/keys/allowed-signers",
         "verify-tag", f"refs/tags/{tag}"])
    old = run(["git", "rev-parse", "--verify", f"refs/tags/{tag}^{{commit}}"])
    if not SHA.fullmatch(old) or old == current:
        raise ValueError("latest release is the current commit or has an invalid commit")
    subprocess.run(["git", "merge-base", "--is-ancestor", old, current], check=True, timeout=20)
    runs = gh_json(f"repos/{repo}/actions/workflows/release.yml/runs?event=push&status=success&per_page=100")
    for workflow in runs.get("workflow_runs", []):
        if (workflow.get("event") == "push" and workflow.get("status") == "completed"
                and workflow.get("conclusion") == "success" and workflow.get("head_branch") == tag
                and workflow.get("head_sha") == old
                and workflow.get("repository", {}).get("full_name", "").lower() == repo.lower()
                and workflow.get("head_repository", {}).get("full_name", "").lower() == repo.lower()):
            return tag, old, workflow["id"]
    raise ValueError("no completed release workflow matches the published tag")


def restore(args):
    directory = Path(args.directory)
    if directory.exists():
        raise ValueError("restore requires a fresh compiler cache directory")
    if not re.fullmatch(r"[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+", args.repo):
        raise ValueError("invalid repository")
    current = run(["git", "rev-parse", "HEAD"])
    if not SHA.fullmatch(current):
        raise ValueError("invalid checkout commit")
    tag, old, run_id = published_producer(args.repo, current)
    artifact_name = f"voidview-rust-cache-{args.platform}-v{EPOCH}"
    listing = gh_json(f"repos/{args.repo}/actions/runs/{run_id}/artifacts?per_page=100")
    found = [entry for entry in listing.get("artifacts", [])
             if entry.get("name") == artifact_name and not entry.get("expired")]
    if len(found) != 1:
        raise ValueError("previous release has no unique cache artifact")
    artifact = found[0]
    digest = artifact.get("digest", "")
    if not re.fullmatch(r"sha256:[0-9a-f]{64}", digest):
        raise ValueError("cache artifact has no SHA-256 digest")
    if not isinstance(artifact.get("size_in_bytes"), int) or artifact["size_in_bytes"] > MAX_ARCHIVE:
        raise ValueError("cache artifact exceeds its size limit")
    directory.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="voidview-cache-", dir=directory.parent) as temp:
        temp = Path(temp)
        zipped = temp / "artifact.zip"
        with zipped.open("wb") as output:
            subprocess.run(["gh", "api", f"repos/{args.repo}/actions/artifacts/{artifact['id']}/zip"],
                           stdout=output, check=True, timeout=180)
        if zipped.stat().st_size > MAX_ARCHIVE:
            raise ValueError("downloaded artifact exceeds its size limit")
        hasher = hashlib.sha256()
        with zipped.open("rb") as source:
            for block in iter(lambda: source.read(1024 * 1024), b""):
                hasher.update(block)
        if "sha256:" + hasher.hexdigest() != digest:
            raise ValueError("downloaded artifact digest does not match GitHub")
        payload = temp / "cache.tar.gz"
        with zipfile.ZipFile(zipped) as archive:
            members = archive.infolist()
            if len(members) != 1 or members[0].filename != "cache.tar.gz" or members[0].file_size > MAX_ARCHIVE:
                raise ValueError("cache artifact has unexpected contents")
            with archive.open(members[0]) as source, payload.open("wb") as output:
                shutil.copyfileobj(source, output, length=1024 * 1024)
        run(["gh", "attestation", "verify", str(payload), "--repo", args.repo,
             "--signer-workflow", f"{args.repo}/.github/workflows/release.yml",
             "--source-ref", f"refs/tags/{tag}", "--source-digest", old,
             "--deny-self-hosted-runners", "--format", "json"])
        staging = temp / "contents"
        staging.mkdir()
        count = extract(payload, staging, compatibility(args))
        staging.rename(directory)
        print(f"Restored {count} compiler-cache entries from {tag}")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("action", choices=("restore", "pack"))
    parser.add_argument("--platform", required=True, choices=("linux", "windows"))
    parser.add_argument("--target", required=True)
    parser.add_argument("--abi", required=True)
    parser.add_argument("--sccache", required=True)
    parser.add_argument("--directory", required=True)
    parser.add_argument("--repo", default=os.environ.get("GITHUB_REPOSITORY", ""))
    parser.add_argument("--output")
    args = parser.parse_args()
    if args.action == "pack" and not args.output:
        parser.error("pack requires --output")
    try:
        if args.action == "pack":
            pack(args)
        else:
            restore(args)
    except (OSError, ValueError, subprocess.SubprocessError, json.JSONDecodeError,
            tarfile.TarError, zipfile.BadZipFile, KeyError) as error:
        if args.action == "restore":
            print(f"Compiler cache unavailable, compiling normally: {error}", file=sys.stderr)
        else:
            print(f"Compiler cache could not be prepared: {error}", file=sys.stderr)
        return 0 if args.action == "restore" else 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
