"""Fingerprint native compilation inputs in the Ubuntu release image."""
import hashlib
import re
import sys

# Track installed development headers and the compiler and linker toolchain.
PATTERN = re.compile(
    r"^(.*-dev|build-essential|binutils.*|cpp.*|gcc.*|g\+\+.*|"
    r"libgcc.*|libstdc\+\+.*|libclang.*|libllvm.*|clang.*|llvm.*|"
    r"pkg-config|pkgconf.*|make)$"
)
REQUIRED = {"build-essential", "gcc", "g++", "libc6-dev", "libclang-dev",
            "libfontconfig1-dev", "libpipewire-0.3-dev", "libxkbcommon-dev",
            "libwayland-dev", "pkg-config"}


def fingerprint(lines):
    packages = {}
    for line in lines:
        name, sep, version = line.rstrip("\n").partition("\t")
        if not sep or not name or not version or name in packages:
            raise ValueError("invalid or duplicate package record")
        packages[name] = version
    bases = {name.split(":", 1)[0] for name in packages}
    if not REQUIRED.issubset(bases):
        raise ValueError("missing required native build packages")
    selected = sorted((name, version) for name, version in packages.items() if PATTERN.fullmatch(name.split(":", 1)[0]))
    data = "".join(f"{name}\t{version}\n" for name, version in selected).encode()
    return hashlib.sha256(data).hexdigest()


if __name__ == "__main__":
    try:
        print(fingerprint(sys.stdin))
    except ValueError as error:
        print(error, file=sys.stderr)
        sys.exit(1)
