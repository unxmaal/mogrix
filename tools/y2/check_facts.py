"""Check that the facts the Y2Linux runbook relies on still hold in the upstream trees.

Command line: ``check_facts.py [--facts FILE] [--src FOLDER]``. It exits 0 when every fact
holds, and 1 after naming each one that does not.

A fact is ``[file, text, count]``, listed under its tree: exactly ``count`` lines of the file
contain ``text``. A count of ``0+`` means at least one line.
"""

from __future__ import annotations

import argparse
from pathlib import Path

import yaml

FACTS = Path(__file__).with_name("facts.yaml")
SOURCES = Path("/mnt/build/y2/src")
TREES = {
    "reborn": "Y2Reborn",
    "y2linux": "Y2Linux",
    "sdl2": "SDL2-2.32.10",
    "lbreakouthd": "lbreakouthd-1.2.4",
}


def check_facts(facts_path: Path, sources: Path) -> list[str]:
    """Return one line for each fact that does not hold."""
    facts = yaml.safe_load(facts_path.read_text(encoding="utf-8"))
    if not facts:
        return [f"{facts_path}: lists no facts"]
    problems = []
    for tree, entries in facts.items():
        root = sources / TREES[tree]
        if not root.is_dir():
            problems.append(f"{tree}: no source tree at {root}")
            continue
        for file, text, count in entries:
            fact = f"{tree}: {file}: {text!r}"
            path = root / file
            if not path.is_file():
                problems.append(f"{fact}: no such file")
                continue
            lines = path.read_text(encoding="utf-8", errors="replace").split("\n")
            if lines[-1] == "":
                lines.pop()
            found = sum(text in line for line in lines)
            holds = found > 0 if count == "0+" else found == count
            if not holds:
                problems.append(f"{fact}: expected {count}, found {found}")
    return problems


def main(argv: list[str] | None = None) -> int:
    """Exit 0 when all facts hold, 1 after naming each one that does not."""
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--facts", type=Path, default=FACTS)
    parser.add_argument("--src", type=Path, default=SOURCES)
    args = parser.parse_args(argv)
    problems = check_facts(args.facts, args.src)
    for problem in problems:
        print(problem)
    return 1 if problems else 0


if __name__ == "__main__":
    raise SystemExit(main())
