#!/usr/bin/env python3
"""Install the pinned standalone sccache executable after checking its digest."""

import argparse
import hashlib
from pathlib import Path
import shutil
import tarfile
import tempfile
from urllib.request import urlopen
import zipfile

VERSION = "v0.18.0"
ASSETS = {
    "linux": (
        "x86_64-unknown-linux-musl.tar.gz",
        "45f1447fbe231e3037bde351ef70677dd212216c8d62ae7ca409fecc4d6acc89",
        "sccache",
    ),
    "windows": (
        "x86_64-pc-windows-msvc.zip",
        "8965c74d5e8a225244f741e18ad2f3f504f48228dc1bac948fc22761a348363d",
        "sccache.exe",
    ),
}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("platform", choices=ASSETS)
    parser.add_argument("directory", type=Path)
    args = parser.parse_args()
    suffix, digest, executable = ASSETS[args.platform]
    asset = f"sccache-{VERSION}-{suffix}"
    url = f"https://github.com/mozilla/sccache/releases/download/{VERSION}/{asset}"
    args.directory.mkdir(parents=True, exist_ok=True)
    output = args.directory / executable
    with tempfile.TemporaryFile() as download:
        with urlopen(url, timeout=30) as response:
            shutil.copyfileobj(response, download)
        download.seek(0)
        hasher = hashlib.sha256()
        for block in iter(lambda: download.read(1024 * 1024), b""):
            hasher.update(block)
        if hasher.hexdigest() != digest:
            raise ValueError(f"SHA-256 mismatch for {asset}")
        download.seek(0)
        if args.platform == "linux":
            with tarfile.open(fileobj=download, mode="r:gz") as archive:
                member = archive.getmember(f"{asset.removesuffix('.tar.gz')}/{executable}")
                if not member.isfile():
                    raise ValueError("sccache archive member is not a regular file")
                with archive.extractfile(member) as source, output.open("xb") as target:
                    shutil.copyfileobj(source, target)
        else:
            with zipfile.ZipFile(download) as archive:
                with archive.open(f"{asset.removesuffix('.zip')}/{executable}") as source, output.open("xb") as target:
                    shutil.copyfileobj(source, target)
        output.chmod(0o755)


if __name__ == "__main__":
    main()
