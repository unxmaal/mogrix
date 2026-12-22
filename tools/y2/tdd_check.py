"""Read the Y2Linux runbook and check the TDD order of its tasks."""

from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path


class RunbookError(Exception):
    """The runbook is malformed. The message names the task."""


@dataclass(frozen=True)
class Task:
    id: str
    title: str
    kind: str
    who: str
    needs: list[str]
    files: list[str]
    red: str
    fails_with: str
    green: str
    do: str
    test: str


def load_tasks(path: Path | str) -> dict[str, Task]:
    raise NotImplementedError
