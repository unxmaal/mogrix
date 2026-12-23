"""Make our copy of Reborn: the pinned upstream commit with our rules applied."""

from __future__ import annotations

from pathlib import Path


class RebornError(Exception):
    pass


def make_tree(source: Path, dest: Path, rules: Path, out: Path, say=print) -> str:
    """Write the transformed tree to `dest` and return its git tree hash."""
    raise NotImplementedError
