"""Check that an app folder's ELF files can run on the target.

`check(folder, arch)` looks at every ELF file in the folder, found by its
magic bytes, and raises `ElfError` with one line per problem. Each line
names the file relative to the folder.
"""

from __future__ import annotations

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


class ElfError(Exception):
    pass


def check(folder: Path | str, arch: str, max_glibc: str = "2.44") -> None:
    raise NotImplementedError("elfcheck.check is not written yet")
