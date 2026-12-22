"""Check that an app folder's ELF files can run on the target.

`check(folder, arch)` looks at every ELF file in the folder, found by its
magic bytes, and raises `ElfError` with one line per problem. Each line
names the file relative to the folder. Links are refused, as the payload
allows none, and nothing outside the folder is read.
"""

from __future__ import annotations

import os
import re
import stat
import subprocess
from pathlib import Path

# The libraries the Y2 firmware provides, by target architecture.
ALLOWED_ARMV7HF = frozenset({
    "libc.so.6", "libm.so.6", "libpthread.so.0", "libdl.so.2", "librt.so.1",
    "ld-linux-armhf.so.3",
})
ALLOWED_X86_64 = frozenset({
    "libc.so.6", "libm.so.6", "libpthread.so.0", "libdl.so.2", "librt.so.1",
    "ld-linux-x86-64.so.2", "libstdc++.so.6", "libgcc_s.so.1",
})

# What each architecture's programs must look like.
_TARGETS = {
    "armv7hf": {
        "machine": "ARM",
        "class": "ELF32",
        "interpreter": "/lib/ld-linux-armhf.so.3",
        "allowed": ALLOWED_ARMV7HF,
    },
    "x86_64": {
        "machine": "Advanced Micro Devices X86-64",
        "class": "ELF64",
        "interpreter": "/lib64/ld-linux-x86-64.so.2",
        "allowed": ALLOWED_X86_64,
    },
}

_MAGIC = b"\x7fELF"
# Seconds readelf may take on one file.
_READELF_TIMEOUT = 60
# ARM e_flags: the hard-float and soft-float ABI bits.
_EF_ARM_ABI_FLOAT_HARD = 0x400
_EF_ARM_ABI_FLOAT_SOFT = 0x200
_GLIBC_NUMBER = re.compile(r"GLIBC_(\d+(?:\.\d+)*)")
_VERSION_TEXT = re.compile(r"\d+(?:\.\d+)*")


class ElfError(Exception):
    pass


def _version_key(text: str) -> tuple[int, ...]:
    """'2.9' < '2.10': compare the numbers, not the text."""
    return tuple(int(part) for part in text.split("."))


def _readelf(path: Path, rel: str) -> tuple[str | None, str | None]:
    """The text readelf prints for one file, or a problem if it cannot."""
    try:
        done = subprocess.run(
            ["readelf", "-W", "-h", "-l", "-d", "-V", str(path)],
            env={"PATH": "/usr/bin:/bin", "LC_ALL": "C"},
            capture_output=True, text=True, timeout=_READELF_TIMEOUT,
        )
    except (OSError, subprocess.SubprocessError) as error:
        return None, f"{rel}: readelf could not read it: {error}"
    if done.returncode != 0 or done.stderr.strip():
        detail = " ".join(done.stderr.split()) or f"exit status {done.returncode}"
        return None, f"{rel}: readelf reports a damaged file: {detail}"
    return done.stdout, None


def _needs_names(text: str) -> list[str]:
    """Symbol-version names the file requires, from its 'Version needs' section."""
    names, inside = [], False
    for line in text.splitlines():
        if line.startswith("Version "):  # a section heading
            inside = line.startswith("Version needs section")
        elif inside:
            match = re.search(r"Name: (\S+)\s+Flags:", line)
            if match:
                names.append(match.group(1))
    return names


def _one_field(pattern: str, text: str) -> str | None:
    match = re.search(pattern, text, re.MULTILINE)
    return match.group(1) if match else None


def _check_file(root: Path, path: Path, rel: str, arch: dict,
                max_glibc: tuple[int, ...]) -> list[str]:
    text, problem = _readelf(path, rel)
    if problem:
        return [problem]
    problems = []
    machine = _one_field(r"^\s*Machine:\s+(.+)$", text)
    if machine != arch["machine"]:
        problems.append(f"{rel}: machine is {machine!r}, the target needs {arch['machine']!r}")
    elf_class = _one_field(r"^\s*Class:\s+(\S+)", text)
    if elf_class != arch["class"]:
        problems.append(f"{rel}: class is {elf_class}, the target needs {arch['class']}")
    if machine == arch["machine"] and arch["class"] == "ELF32":
        flags = int(_one_field(r"^\s*Flags:\s+(0x[0-9a-fA-F]+)", text) or "0", 16)
        if flags & _EF_ARM_ABI_FLOAT_SOFT or not flags & _EF_ARM_ABI_FLOAT_HARD:
            problems.append(f"{rel}: is not hard-float (flags 0x{flags:x}), the target needs hard-float")
    interpreter = _one_field(r"\[Requesting program interpreter: (.+?)\]", text)
    if interpreter is not None and interpreter != arch["interpreter"]:
        problems.append(
            f"{rel}: program interpreter is {interpreter}, the target needs {arch['interpreter']}"
        )
    for name in re.findall(r"\(NEEDED\)\s+Shared library: \[(.+?)\]", text):
        problems.extend(_check_needed(root, rel, name, arch))
    for kind, content in re.findall(r"\((RPATH|RUNPATH)\)\s+Library (?:rpath|runpath): \[(.*)\]", text):
        problems.extend(_check_search_path(root, rel, kind, content))
    for name in _needs_names(text):
        match = _GLIBC_NUMBER.fullmatch(name)
        if match:
            if _version_key(match.group(1)) > max_glibc:
                problems.append(f"{rel}: needs {name}, newer than the target's limit")
        elif name.startswith("GLIBC_"):
            problems.append(f"{rel}: needs {name}, which is a private glibc symbol version")
    return problems


def _check_needed(root: Path, rel: str, name: str, arch: dict) -> list[str]:
    if name in arch["allowed"]:
        return []
    if "/" in name or name in ("", ".", ".."):
        return [f"{rel}: needs {name!r}, which is not a plain library name"]
    library = root / "lib" / name
    if library.is_symlink() or not library.is_file():
        return [f"{rel}: needs {name}, which is neither a firmware library nor in lib/"]
    return []


def _check_search_path(root: Path, rel: str, kind: str, content: str) -> list[str]:
    problems = []
    origin_dir = Path(os.path.dirname(os.path.join(root, rel)))
    for entry in filter(None, content.split(":")):
        if entry == "$ORIGIN":
            continue
        if entry.startswith("$ORIGIN/"):
            target = os.path.normpath(origin_dir / entry[len("$ORIGIN/"):])
            if os.path.commonpath([os.path.abspath(root), target]) == os.path.abspath(root):
                continue
        problems.append(
            f"{rel}: {kind} entry {entry} is not allowed; "
            "only $ORIGIN entries inside the folder are"
        )
    return problems


def check(folder: Path | str, arch: str, max_glibc: str = "2.44") -> None:
    if arch not in _TARGETS:
        raise ElfError(f"unknown architecture {arch!r}; use armv7hf or x86_64")
    if not _VERSION_TEXT.fullmatch(max_glibc):
        raise ElfError(f"max_glibc {max_glibc!r} is not a version such as 2.44")
    root = Path(folder)
    if not root.is_dir() or root.is_symlink():
        raise ElfError(f"{folder}: is not a folder")
    settings = _TARGETS[arch]
    limit = _version_key(max_glibc)
    problems, elf_count = [], 0
    for directory, dirnames, filenames in os.walk(root, followlinks=False):
        here = Path(directory)
        for name in sorted(dirnames + filenames):
            path = here / name
            rel = path.relative_to(root).as_posix()
            if path.is_symlink():
                problems.append(f"{rel}: is a link, and the payload allows none")
                continue
            if name in dirnames:
                continue
            mode = path.lstat().st_mode
            if not stat.S_ISREG(mode):
                problems.append(f"{rel}: is not a regular file")
                continue
            with open(path, "rb") as handle:
                magic = handle.read(4)
            if magic != _MAGIC:
                continue
            elf_count += 1
            problems.extend(_check_file(root, path, rel, settings, limit))
    if elf_count == 0:
        problems.append(f"{folder}: has no ELF file")
    if problems:
        raise ElfError("\n".join(problems))
