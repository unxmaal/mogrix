"""Check that the facts the Y2Linux runbook relies on still hold in the upstream trees."""

from __future__ import annotations

from pathlib import Path


def check_facts(facts_path: Path, sources: Path) -> list[str]:
    """Return one line for each fact that does not hold."""
    raise NotImplementedError


def main(argv: list[str] | None = None) -> int:
    """Exit 0 when all facts hold, 1 after naming each one that does not."""
    raise NotImplementedError


if __name__ == "__main__":
    raise SystemExit(main())
