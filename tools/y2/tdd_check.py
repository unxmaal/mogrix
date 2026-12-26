"""Read the Y2Linux runbook and check the TDD order of its tasks.

Command line: ``tdd_check.py ID [--base BRANCH]``, run from the checkout that holds the
runbook. It checks the worktree that has branch ``y2/ID``.
"""

from __future__ import annotations

import argparse
import fnmatch
import os
import re
import shutil
import signal
import subprocess
import sys
import tempfile
from collections import Counter
from collections.abc import Iterable
from dataclasses import dataclass, field
from pathlib import Path, PurePosixPath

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

WORK = Path("/mnt/build/y2")
RUNBOOK = "y2linux_runbook.md"
TIME_LIMIT = 1800.0  # seconds, for each command
SYNC_COMMAND = "uv sync --extra ast --extra dev"
COMMITS_PER_KIND = {"code": 2, "check": 1}
NOT_A_VALID_RED = (
    "error[E",
    "could not compile",
    "ImportError",
    "ModuleNotFoundError",
    "SyntaxError",
    "errors during collection",
    "no tests ran",
)
# pytest's short summary, then cargo's line for each test. A pytest id may
# hold spaces inside [], and a FAILED line may go on with " - message".
PYTEST_ID = r"([^\s\[]+(?:\[.*?\])?)"
FAILED_TEST = re.compile(
    rf"^(?:FAILED {PYTEST_ID}(?: - .*)?|test (.+?) \.\.\. FAILED)$", re.M
)
PASSED_TEST = re.compile(
    rf"^(?:PASSED {PYTEST_ID}|test (.+?) \.\.\. ok)$", re.M
)
# Settings that would let one run affect another, or change the output.
UNSET_VARIABLES = (
    "VIRTUAL_ENV",
    "PYTHONPATH",
    "CARGO_TARGET_DIR",
    "FORCE_COLOR",
    "PY_COLORS",
    "CARGO_TERM_COLOR",
)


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


def _git(repo: Path, *args: str) -> str:
    done = subprocess.run(
        ["git", *args], cwd=repo, capture_output=True, text=True
    )
    if done.returncode:
        raise CheckError(f"git {' '.join(args)} failed: {done.stderr.strip()}")
    return done.stdout


def _is_test_file(name: str) -> bool:
    path = PurePosixPath(name)
    return (
        "tests" in path.parts[:-1]
        or fnmatch.fnmatchcase(path.name, "test_*.py")
        or fnmatch.fnmatchcase(path.name, "*_tests.rs")
    )


def _matches(name: str, pattern: str) -> bool:
    """Match a path against a Files entry. A ``*`` stays in one folder."""
    if name == pattern:
        return True
    parts, wanted = name.split("/"), pattern.split("/")
    return len(parts) == len(wanted) and all(
        map(fnmatch.fnmatchcase, parts, wanted)
    )


def _changed_files(repo: Path, commit: str) -> list[str]:
    out = _git(
        repo, "diff", "--name-only", "--no-renames", "-z", f"{commit}^1", commit
    )
    return [name for name in out.split("\0") if name]


def _check_history(repo: Path, base: str, task: Task) -> list[str]:
    """Check everything that needs no test run. Return the commits, oldest first."""
    dirty = _git(repo, "status", "--porcelain", "--untracked-files=all")
    if dirty:
        listed = ", ".join(line.strip() for line in dirty.splitlines())
        raise CheckError(f"the worktree is dirty: {listed}")

    commits = _git(repo, "rev-list", "--reverse", f"{base}..HEAD").split()
    wanted = COMMITS_PER_KIND[task.kind]
    if len(commits) != wanted:
        noun = "commit" if wanted == 1 else "commits"
        raise CheckError(
            f"kind {task.kind} needs {wanted} {noun}, found {len(commits)}"
        )
    if task.kind != "code":
        return commits

    for commit, order, start in zip(commits, ("first", "second"), ("red:", "green:")):
        subject = _git(repo, "log", "-1", "--format=%s", commit).strip()
        if not subject.startswith(start):
            raise CheckError(
                f"{order} commit does not start with {start!r}: {subject!r}"
            )

    changed = [_changed_files(repo, commit) for commit in commits]
    outside = sorted(
        {
            name
            for names in changed
            for name in names
            if not any(_matches(name, pattern) for pattern in task.files)
        }
    )
    if outside:
        raise CheckError(f"changed outside Files: {', '.join(outside)}")

    edited = [name for name in changed[1] if _is_test_file(name)]
    if edited:
        raise CheckError(
            f"the green commit edits a test file: {', '.join(edited)}"
        )
    return commits


def _run(command: str, cwd: Path, env: dict[str, str], timeout: float) -> tuple[int, str]:
    """Run a shell command. Return its exit status and combined output."""
    # A file, not a pipe: a process left behind cannot make us wait.
    with tempfile.TemporaryFile(dir=env["TMPDIR"]) as log:
        process = subprocess.Popen(
            command,
            shell=True,
            cwd=cwd,
            env=env,
            stdin=subprocess.DEVNULL,
            stdout=log,
            stderr=subprocess.STDOUT,
            start_new_session=True,
        )
        try:
            status = process.wait(timeout=timeout)
        except subprocess.TimeoutExpired:
            raise CheckError(
                f"time limit of {timeout:g} s passed: {command}"
            ) from None
        finally:
            # Only the group that was started here.
            try:
                os.killpg(process.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            process.wait()
        log.seek(0)
        return status, log.read().decode(errors="replace")


def _test_commit(
    repo: Path, commit: str, task: Task, work: Path, timeout: float
) -> tuple[int, str]:
    """Run the task's Test on one commit, in a new temporary worktree."""
    for folder in (work / "wt", work / "tmp"):
        folder.mkdir(parents=True, exist_ok=True)
    # Directly under wt/, so that the mcm-engine link stays a sibling.
    tree = Path(tempfile.mkdtemp(prefix=f"check-{task.id}-", dir=work / "wt"))
    scratch = Path(tempfile.mkdtemp(prefix="check-", dir=work / "tmp"))
    scratch.chmod(0o711)  # tests that start an app as another user work in it
    try:
        _git(repo, "worktree", "add", "--quiet", "--detach", str(tree), commit)
        prefix = scratch / "prefix"
        prefix.mkdir()
        env = {k: v for k, v in os.environ.items() if k not in UNSET_VARIABLES}
        env.update(
            UV_FROZEN="1",
            TMPDIR=str(scratch),
            Y2_PREFIX=str(prefix),
            # Name passed and failed tests, without the output of passed ones.
            PYTEST_ADDOPTS="-rfEp",
        )
        if (tree / "uv.lock").exists():
            status, output = _run(SYNC_COMMAND, tree, env, timeout)
            if status:
                raise CheckError(f"{SYNC_COMMAND} failed:\n{_tail(output)}")
        return _run(task.test, tree, env, timeout)
    finally:
        subprocess.run(
            ["git", "worktree", "remove", "--force", str(tree)],
            cwd=repo,
            capture_output=True,
        )
        shutil.rmtree(tree, ignore_errors=True)
        shutil.rmtree(scratch, ignore_errors=True)


def _tail(output: str) -> str:
    return "\n".join(output.rstrip().splitlines()[-20:])


def _names(pattern: re.Pattern[str], output: str) -> list[str]:
    """Each name once per test binary: a test that runs itself again echoes
    the inner result line when it fails."""
    names: list[str] = []
    for section in re.split(r"^ +Running ", output, flags=re.M):
        found = [first or second for first, second in pattern.findall(section)]
        names += dict.fromkeys(found)
    return names


def _lines_about(names: Iterable[str], output: str) -> str:
    """The lines that name each test, with two after them: a result can be
    missing because other output cut its line in two."""
    lines = output.splitlines()
    wanted: set[int] = set()
    for name in names:
        short = name.rsplit("::", 1)[-1]
        for at, line in enumerate(lines):
            if short in line:
                wanted.update(range(at, min(at + 3, len(lines))))
    return "\n".join(lines[at] for at in sorted(wanted)[:60])


def _check_red(status: int, output: str) -> tuple[list[str], list[str]]:
    """Refuse a bad red run. Return the failed and the passed tests."""
    if status == 0:
        raise CheckError("the red commit passes Test")
    for marker in NOT_A_VALID_RED:
        if marker in output:
            raise CheckError(
                f"not a valid red: output has {marker!r}\n{_tail(output)}"
            )
    failed = _names(FAILED_TEST, output)
    if not failed:
        raise CheckError(
            f"not a valid red: no failed test in the output\n{_tail(output)}"
        )
    return failed, _names(PASSED_TEST, output)


def check(
    repo: Path | str,
    base: str,
    task: Task,
    *,
    work: Path | str | None = None,
    timeout: float = TIME_LIMIT,
) -> list[str]:
    """Check the commits made for a task since the branch left ``base``.

    ``repo`` is the worktree with that branch checked out. Return the names of
    the tests that already pass at red. Raise ``CheckError`` on refusal.
    """
    repo = Path(repo)
    work = Path(WORK if work is None else work).resolve()
    if task.kind == "owner":
        commits = ["HEAD"]
    else:
        commits = _check_history(repo, base, task)

    failed: list[str] = []
    already: list[str] = []
    if task.kind == "code":
        red = commits.pop(0)
        failed, already = _check_red(
            *_test_commit(repo, red, task, work, timeout)
        )
        print("Already passing at red:", ", ".join(already) or "none")

    status, output = _test_commit(repo, commits[0], task, work, timeout)
    if status:
        where = "green commit" if task.kind == "code" else "commit"
        raise CheckError(f"Test fails at the {where}:\n{_tail(output)}")
    # Exit status 0 is not enough: a skipped or missing test also gives it.
    # Counted, because cargo may give two tests in two binaries one name.
    missing = Counter(failed + already) - Counter(_names(PASSED_TEST, output))
    if missing:
        raise CheckError(
            "failed or passed at red but not passed at green: "
            + ", ".join(sorted(missing))
            + f"\n{_lines_about(missing, output)}"
        )
    return already


def _worktree_of(repo: Path, branch: str) -> Path:
    path = None
    for line in _git(repo, "worktree", "list", "--porcelain").splitlines():
        if line.startswith("worktree "):
            path = Path(line.removeprefix("worktree "))
        elif line == f"branch refs/heads/{branch}" and path:
            return path
    raise CheckError(f"no worktree has branch {branch} checked out")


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


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Check a task's commits.")
    parser.add_argument("id", metavar="ID")
    parser.add_argument(
        "--base",
        default="y2_initial",
        help="branch the task branch left (default: %(default)s)",
    )
    args = parser.parse_args(argv)
    try:
        top = Path(_git(Path.cwd(), "rev-parse", "--show-toplevel").strip())
        tasks = load_tasks(top / RUNBOOK)
        if args.id not in tasks:
            raise CheckError(f"no task {args.id} in {top / RUNBOOK}")
        task = tasks[args.id]
        # An owner task has no branch of its own.
        repo = top if task.kind == "owner" else _worktree_of(top, f"y2/{task.id}")
        check(repo, args.base, task)
    except (CheckError, RunbookError, OSError) as error:
        print(f"REFUSED {args.id}: {error}")
        return 1
    print(f"OK {args.id}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
