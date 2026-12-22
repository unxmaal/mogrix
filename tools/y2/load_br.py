"""Load the runbook's tasks into br as one issue per task, with dependencies.

Command line: ``load_br.py [--runbook FILE] [--ids FILE]``, run from the checkout
that holds the br workspace. It never runs ``br init``: with no workspace it stops
with one line. The ids file maps each task ID to its br issue id. It is written
after every created issue, so a stopped run can be finished by running it again.
"""

from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path

PROJECT_ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(PROJECT_ROOT))

from tools.y2.tdd_check import RunbookError, Task, load_tasks  # noqa: E402

DEFAULT_RUNBOOK = "y2linux_runbook.md"
DEFAULT_IDS = ".beads/y2-ids.json"
PRIORITY = "2"


class LoadError(Exception):
    """The load stops. The message is one line that names the task."""


def _one_line(text: str) -> str:
    return " ".join(text.split())


def _br(args: list[str], label: str) -> list | dict:
    """Run br with --json and return its parsed output. Raise LoadError on failure."""
    try:
        done = subprocess.run(["br", *args], capture_output=True, text=True)
    except OSError as error:
        raise LoadError(f"{label}: cannot run br: {error}") from None
    if done.returncode:
        message = done.stdout.strip() or done.stderr.strip()
        try:
            message = json.loads(done.stdout)["error"]["message"]
        except (ValueError, KeyError, TypeError):
            pass
        message = _one_line(message) or f"exit status {done.returncode}"
        raise LoadError(f"{label}: br {args[0]} failed: {message}")
    try:
        return json.loads(done.stdout)
    except ValueError:
        raise LoadError(
            f"{label}: br {args[0]} gave no JSON: {_one_line(done.stdout)}"
        ) from None


def _check_workspace() -> None:
    try:
        done = subprocess.run(["br", "where"], capture_output=True, text=True)
    except OSError as error:
        raise LoadError(f"cannot run br: {error}") from None
    if done.returncode:
        raise LoadError(
            f"no br workspace in {Path.cwd()}: run br init there yourself, "
            "this tool does not run it"
        )


def _read_ids(path: Path) -> dict[str, str]:
    if not path.exists():
        return {}
    try:
        ids = json.loads(path.read_text())
    except ValueError as error:
        raise LoadError(f"{path} is not valid JSON: {error}") from None
    if not isinstance(ids, dict) or not all(
        isinstance(k, str) and isinstance(v, str) for k, v in ids.items()
    ):
        raise LoadError(f"{path} must map task IDs to br ids")
    return ids


def _write_ids(path: Path, ids: dict[str, str]) -> None:
    """Replace the ids file in one step, so a stopped run never leaves half of it."""
    path.parent.mkdir(parents=True, exist_ok=True)
    fd, temporary = tempfile.mkstemp(dir=path.parent, prefix=path.name + ".")
    try:
        with os.fdopen(fd, "w") as out:
            json.dump(ids, out, indent=2, sort_keys=True)
            out.write("\n")
        os.replace(temporary, path)
    except BaseException:
        if os.path.exists(temporary):
            os.unlink(temporary)
        raise


def _in_dependency_order(tasks: dict[str, Task]) -> list[Task]:
    """Every task comes after the tasks it needs. The runbook has no cycles."""
    order: list[Task] = []
    seen: set[str] = set()

    def visit(task_id: str) -> None:
        if task_id in seen:
            return
        seen.add(task_id)
        for need in tasks[task_id].needs:
            visit(need)
        order.append(tasks[task_id])

    for task_id in tasks:
        visit(task_id)
    return order


def _description(task: Task) -> str:
    lines = [
        f"Kind: {task.kind}",
        f"Who: {task.who}",
        f"Needs: {', '.join(task.needs) or 'none'}",
    ]
    if task.files:
        lines.append("Files: " + ", ".join(f"`{name}`" for name in task.files))
    for label, value in (
        ("Red", task.red),
        ("Fails with", task.fails_with),
        ("Green", task.green),
        ("Do", task.do),
    ):
        if value:
            lines.append(f"{label}: {value}")
    lines.append(f"Test: `{task.test}`")
    return "\n".join(lines) + "\n"


def _create(task: Task, scratch: Path) -> str:
    description = scratch / f"{task.id}.md"
    description.write_text(_description(task))
    lane = f"lane-{task.id[0].lower()}"
    created = _br(
        [
            "create",
            "--json",
            "--type", "task",
            "--priority", PRIORITY,
            "--labels", f"{lane},{task.kind}",
            "--description-file", str(description),
            f"{task.id} {task.title}",
        ],
        task.id,
    )
    if not isinstance(created, dict) or not isinstance(created.get("id"), str):
        raise LoadError(f"{task.id}: br create gave no id")
    return created["id"]


def load(runbook: Path, ids_path: Path) -> tuple[int, int]:
    """Create the missing issues, then add the missing dependencies.

    Return the number of issues created and of dependencies added.
    """
    tasks = load_tasks(runbook)
    order = _in_dependency_order(tasks)
    _check_workspace()
    ids = _read_ids(ids_path)

    created = 0
    with tempfile.TemporaryDirectory(prefix="load-br-") as scratch:
        for task in order:
            if task.id in ids:
                continue
            ids[task.id] = _create(task, Path(scratch))
            _write_ids(ids_path, ids)
            created += 1

    added = 0
    for task in order:
        if not task.needs:
            continue
        waiting = ids[task.id]
        linked = {
            row["depends_on_id"]
            for row in _br(["dep", "list", "--json", waiting], task.id)
        }
        for need in task.needs:
            if ids[need] in linked:
                continue
            _br(["dep", "add", "--json", waiting, ids[need]], task.id)
            added += 1
    return created, added


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Load the runbook's tasks into br.")
    parser.add_argument("--runbook", default=DEFAULT_RUNBOOK,
                        help="runbook file (default: %(default)s)")
    parser.add_argument("--ids", default=DEFAULT_IDS,
                        help="task ID to br id file (default: %(default)s)")
    args = parser.parse_args(argv)
    try:
        created, added = load(Path(args.runbook), Path(args.ids))
    except (LoadError, RunbookError, OSError) as error:
        print(f"load_br: {error}", file=sys.stderr)
        return 1
    print(f"OK: created {created} issues, added {added} dependencies")
    return 0


if __name__ == "__main__":
    sys.exit(main())
