"""Read the Y2Linux runbook and check the TDD order of its tasks."""

from __future__ import annotations

import re
from dataclasses import dataclass, field
from pathlib import Path

PART_HEADING = "# Part 3: Tasks"
TASK_HEADING = re.compile(r"^### (\S+) (.+)$")
FIELD_LINE = re.compile(r"^- ([A-Za-z][A-Za-z ]*):(.*)$")
BACKTICKED = re.compile(r"`([^`]+)`")

KINDS = {"code", "check", "owner"}
WHOS = {"haiku", "sonnet", "coordinator", "owner"}
COMMON_FIELDS = {"Kind", "Who", "Needs", "Test"}
CODE_FIELDS = {"Files", "Red", "Fails with", "Green"}
OTHER_FIELDS = {"Do"}
KNOWN_FIELDS = COMMON_FIELDS | CODE_FIELDS | OTHER_FIELDS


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


@dataclass
class _Raw:
    id: str
    title: str
    fields: dict[str, str] = field(default_factory=dict)


def _sections(text: str) -> list[_Raw]:
    """Return the raw tasks that follow the Part 3 heading."""
    lines = text.splitlines()
    try:
        start = lines.index(PART_HEADING) + 1
    except ValueError:
        raise RunbookError(f"no line {PART_HEADING!r} in runbook") from None

    raws: list[_Raw] = []
    current: _Raw | None = None
    last_field: str | None = None
    for line in lines[start:]:
        if line.startswith("# "):
            break
        heading = TASK_HEADING.match(line)
        if heading:
            current = _Raw(heading.group(1), heading.group(2).strip())
            raws.append(current)
            last_field = None
            continue
        if line.startswith("#"):
            current = None
            last_field = None
            continue
        if current is None:
            continue
        if line.strip() == "":
            last_field = None
            continue
        if line[0].isspace():
            if last_field is not None:
                current.fields[last_field] += " " + line.strip()
            continue
        match = FIELD_LINE.match(line)
        if match:
            name = match.group(1)
            if name not in KNOWN_FIELDS:
                raise RunbookError(f"task {current.id}: unknown field {name!r}")
            if name in current.fields:
                raise RunbookError(f"task {current.id}: field {name!r} given twice")
            current.fields[name] = match.group(2).strip()
            last_field = name
            continue
        last_field = None
    return raws


def _check_fields(raw: _Raw) -> None:
    required = set(COMMON_FIELDS)
    kind = raw.fields.get("Kind")
    if kind == "code":
        required |= CODE_FIELDS
    elif kind is not None:
        required |= OTHER_FIELDS
    missing = sorted(required - set(raw.fields))
    if missing:
        raise RunbookError(f"task {raw.id}: missing field(s) {', '.join(missing)}")
    if kind not in KINDS:
        raise RunbookError(f"task {raw.id}: unknown Kind {kind!r}")
    who = raw.fields["Who"]
    if who not in WHOS:
        raise RunbookError(f"task {raw.id}: unknown Who {who!r}")


def _parse_needs(raw_value: str) -> list[str]:
    if raw_value == "none":
        return []
    return [part.strip() for part in raw_value.split(",") if part.strip()]


def _find_cycle(graph: dict[str, list[str]]) -> str | None:
    done: set[str] = set()

    def visit(node: str, stack: list[str]) -> str | None:
        if node in stack:
            return " -> ".join(stack[stack.index(node):] + [node])
        if node in done:
            return None
        for nxt in graph[node]:
            found = visit(nxt, stack + [node])
            if found:
                return found
        done.add(node)
        return None

    for node in graph:
        found = visit(node, [])
        if found:
            return found
    return None


class CheckError(Exception):
    """A task's commits are refused. The message gives the reason."""


WORK = Path("/mnt/build/y2")


def check(
    repo: Path | str,
    base: str,
    task: Task,
    *,
    work: Path | str | None = None,
    timeout: float = 1800,
) -> list[str]:
    raise NotImplementedError


def main(argv: list[str] | None = None) -> int:
    check(Path.cwd(), "y2_initial", None)
    return 0


def load_tasks(path: Path | str) -> dict[str, Task]:
    text = Path(path).read_text()
    tasks: dict[str, Task] = {}
    for raw in _sections(text):
        if raw.id in tasks:
            raise RunbookError(f"task {raw.id} is defined twice")
        _check_fields(raw)
        values = raw.fields
        tasks[raw.id] = Task(
            id=raw.id,
            title=raw.title,
            kind=values["Kind"],
            who=values["Who"],
            needs=_parse_needs(values["Needs"]),
            files=BACKTICKED.findall(values.get("Files", "")),
            red=values.get("Red", ""),
            fails_with=values.get("Fails with", ""),
            green=values.get("Green", ""),
            do=values.get("Do", ""),
            test=values["Test"].strip("`"),
        )

    for task in tasks.values():
        for need in task.needs:
            if need not in tasks:
                raise RunbookError(f"task {task.id} needs unknown task {need}")

    cycle = _find_cycle({t.id: t.needs for t in tasks.values()})
    if cycle:
        raise RunbookError(f"dependency cycle: {cycle}")
    return tasks
