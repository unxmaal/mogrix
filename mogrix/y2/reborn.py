"""Make our copy of Reborn: the pinned upstream commit with our rules applied.

The tree is built in a temporary folder and only then copied over the
destination, so a failed run changes nothing there. rsync compares contents
and does not copy dates: a file that did not change keeps its old one, and
Cargo rebuilds only what did change.

The upstream clone is only read. <out>/reborn-report.json says what each rule
did, and <out>/reborn.diff is everything the rules changed.
"""

from __future__ import annotations

import json
import logging
import os
import re
import subprocess
import tarfile
import tempfile
from pathlib import Path

import yaml

from mogrix.source_transform import transform_project
from mogrix.text_transforms import TransformStats

# Who and when every commit says, so that the same tree gives the same commit.
_NAME = "mogrix"
_EMAIL = "mogrix@localhost"
_DATE = "2000-01-01T00:00:00+0000"

# Cargo's folder in the destination. It is not part of the tree: it is neither
# deleted nor committed.
_BUILD = "target"


class RebornError(Exception):
    pass


def make_tree(source: Path, dest: Path, rules: Path, out: Path, say=print) -> str:
    """Write the transformed tree to `dest` and return its git tree hash."""
    source, dest, rules, out = (
        Path(path).resolve() for path in (source, dest, rules, out)
    )
    if dest.is_relative_to(source) or source.is_relative_to(dest):
        raise RebornError(f"{dest} and the upstream clone {source} overlap")
    if not _ours(dest):
        raise RebornError(f"{dest} holds files that this command did not make")
    commit = _pinned(source, rules / "pin.yaml")
    transform = rules / "transform.yaml"
    if not transform.is_file():
        raise RebornError(f"no {transform}")

    out.mkdir(parents=True, exist_ok=True)
    report_path, diff_path = out / "reborn-report.json", out / "reborn.diff"
    # So that neither is left over from the run before.
    report_path.unlink(missing_ok=True)
    diff_path.unlink(missing_ok=True)

    with tempfile.TemporaryDirectory(prefix=".reborn-", dir=out) as temporary:
        tree = Path(temporary) / "tree"
        _export(source, commit, tree)
        stats, errors = _apply(transform, tree)
        report = {
            "commit": commit,
            "tree": None,
            "errors": errors,
            "rules": stats.report,
        }
        if errors:
            _write_report(report_path, report)
            raise RebornError(
                "\n".join(["the rules did not apply:", *errors, str(report_path)])
            )
        _copy(tree, dest)

    report["tree"] = _commit(dest, commit)
    _write_report(report_path, report)
    diff_path.write_bytes(_diff(source, commit, dest))
    say(f"{dest}: tree {report['tree']}")
    say(f"report: {report_path}\ndiff:   {diff_path}")
    return report["tree"]


def _ours(dest: Path) -> bool:
    """Whether everything in `dest` may be replaced: it is new, empty or our work."""
    if not dest.exists() or not any(dest.iterdir()):
        return True
    if not (dest / ".git").exists():
        return False
    try:
        return _line(dest, "log", "-1", "--format=%ae") == _EMAIL
    except RebornError:  # no commit yet
        return False


def _write_report(path: Path, report: dict) -> None:
    path.write_text(json.dumps(report, indent=1) + "\n")


def _git(repository: Path, *args: str, env: dict | None = None) -> bytes:
    """Run git with nothing from the user's settings or environment."""
    clean = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
    clean.update(
        GIT_CONFIG_GLOBAL=os.devnull,
        GIT_CONFIG_NOSYSTEM="1",
        GIT_AUTHOR_NAME=_NAME,
        GIT_AUTHOR_EMAIL=_EMAIL,
        GIT_AUTHOR_DATE=_DATE,
        GIT_COMMITTER_NAME=_NAME,
        GIT_COMMITTER_EMAIL=_EMAIL,
        GIT_COMMITTER_DATE=_DATE,
        **(env or {}),
    )
    done = subprocess.run(
        ["git", "-C", str(repository), *args], env=clean, capture_output=True
    )
    if done.returncode:
        raise RebornError(
            f"git {' '.join(args)} failed in {repository}: "
            f"{done.stderr.decode(errors='replace').strip()}"
        )
    return done.stdout


def _line(repository: Path, *args: str) -> str:
    return _git(repository, *args).decode().strip()


def _pinned(source: Path, pin: Path) -> str:
    """The full commit id in pin.yaml, checked to be a commit of the clone."""
    try:
        data = yaml.safe_load(pin.read_bytes())
    except (OSError, yaml.YAMLError) as error:
        raise RebornError(f"cannot read {pin}: {error}") from None
    commit = data.get("commit") if isinstance(data, dict) else None
    if not isinstance(commit, str) or not re.fullmatch(r"[0-9a-f]{40}", commit):
        raise RebornError(f"{pin}: commit must be a full commit id, not {commit!r}")
    try:
        kind = _line(source, "cat-file", "-t", commit)
    except RebornError as error:
        raise RebornError(f"commit {commit} is not in {source}: {error}") from None
    if kind != "commit":
        raise RebornError(f"{pin}: {commit} is a {kind}, not a commit")
    return commit


def _export(source: Path, commit: str, tree: Path) -> None:
    """Unpack the files of one commit into the new folder `tree`."""
    archive = tree.with_suffix(".tar")
    _git(
        source, "-c", "tar.umask=022", "archive", "--format=tar",
        f"--output={archive}", commit,
    )
    tree.mkdir()
    with tarfile.open(archive) as tar:
        tar.extractall(tree, filter="data")
    archive.unlink()


class _Failures(logging.Handler):
    """Keeps the failed postconditions, which the engine only logs."""

    def __init__(self):
        super().__init__()
        self.lines: list[str] = []

    def emit(self, record):
        message = record.getMessage().strip()
        if message.startswith("FAIL"):
            self.lines.append(message)


def _apply(transform: Path, tree: Path) -> tuple[TransformStats, list[str]]:
    """Apply the rules. Return the engine's counts and what went wrong."""
    stats = TransformStats()
    failures = _Failures()
    logger = logging.getLogger("mogrix")
    level = logger.level
    logger.addHandler(failures)
    logger.setLevel(logging.INFO)
    try:
        _, passed = transform_project(
            str(transform), source_override=str(tree), stats=stats
        )
    except Exception as error:
        return stats, [f"{type(error).__name__}: {error}"]
    finally:
        logger.removeHandler(failures)
        logger.setLevel(level)
    errors = [str(error).strip() for error in stats.errors]
    if not passed:
        errors += failures.lines or ["postconditions failed"]
    return stats, errors


def _copy(tree: Path, dest: Path) -> None:
    dest.mkdir(parents=True, exist_ok=True)
    done = subprocess.run(
        ["rsync", "-rlpc", "--delete", "--exclude", ".git",
         "--exclude", f"/{_BUILD}", f"{tree}/", f"{dest}/"],
        capture_output=True, text=True,
    )
    if done.returncode:
        raise RebornError(f"rsync to {dest} failed: {done.stderr.strip()}")


def _commit(dest: Path, commit: str) -> str:
    """Commit everything in `dest`, if it changed. Return the tree hash."""
    if not (dest / ".git").exists():
        _git(dest, "init", "-q", "--initial-branch=main")
    # -f: upstream tracks some files that its .gitignore names.
    _git(dest, "add", "-A", "-f", "--", ".", f":(top,exclude){_BUILD}")
    tree = _line(dest, "write-tree")
    if _line(dest, "for-each-ref", "--format=%(tree)", "refs/heads/main") != tree:
        _git(dest, "commit", "-q", "-m", f"Reborn {commit} with mogrix rules")
    return tree


def _diff(source: Path, commit: str, dest: Path) -> bytes:
    """From the pinned upstream tree to ours, reading upstream's objects."""
    objects = _line(
        source, "rev-parse", "--path-format=absolute", "--git-path", "objects"
    )
    upstream = _line(source, "rev-parse", f"{commit}^{{tree}}")
    return _git(
        dest, "diff", "--binary", "--full-index", "--no-renames", upstream, "HEAD",
        env={"GIT_ALTERNATE_OBJECT_DIRECTORIES": objects},
    )
