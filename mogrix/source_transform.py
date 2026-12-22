# pyright: basic
"""General-purpose declarative source transformation.

Reads a YAML rule file and applies transforms to a source tree.
Rule files are self-contained: they name the project, declare the
source directory, and list all transforms.

Usage:
    mogrix transform <rules.yaml> [--source DIR] [--dry-run] [--check-only]
"""

from __future__ import annotations

import glob
import logging
import os
import re
import shutil
import stat
import subprocess
from pathlib import PurePosixPath

import yaml

from mogrix.text_transforms import (
    Journal,
    PatchError,
    TransformStats,
    apply_remove_lines,
    apply_text_replacements,
    count_matches,
)

log = logging.getLogger(__name__)


def _resolve_rules_path(rules_arg: str) -> str:
    """Resolve a rules argument to an actual file path.

    Accepts:
      - An absolute or relative path to a .yaml file
      - A bare name that resolves to rules/transforms/<name>.yaml
    """
    # Direct path
    if os.path.isfile(rules_arg):
        return os.path.abspath(rules_arg)

    # Try with .yaml extension
    if os.path.isfile(rules_arg + ".yaml"):
        return os.path.abspath(rules_arg + ".yaml")

    # Try rules/transforms/<name>.yaml relative to project root
    project_root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    candidate = os.path.join(project_root, "rules", "transforms", rules_arg)
    if os.path.isfile(candidate):
        return candidate
    if os.path.isfile(candidate + ".yaml"):
        return candidate + ".yaml"

    raise FileNotFoundError(
        f"Rule file not found: {rules_arg}\n"
        f"Searched: {rules_arg}, {rules_arg}.yaml, "
        f"rules/transforms/{rules_arg}.yaml"
    )


def delete_files(
    source_dir: str,
    files: list[str],
    stats: TransformStats,
    dry_run: bool = False,
    journal: Journal | None = None,
) -> None:
    """Delete files from the source tree."""
    for rel_path in files:
        entry = stats.add_entry("delete_files", rel_path)
        fp = os.path.join(source_dir, rel_path)
        if os.path.exists(fp):
            if dry_run:
                log.info("  [dry-run] would delete %s", rel_path)
            else:
                if journal:
                    journal.save(fp)
                os.remove(fp)
                log.info("  deleted %s", rel_path)
            entry["found"] = 1
            stats.files_deleted += 1
            stats.files_modified.add(rel_path)
        else:
            entry["found"] = 0
            log.debug("  skip delete (not found): %s", rel_path)


class _AddRefused(Exception):
    """An add_files entry that must not be applied. Nothing is written for it."""


def _add_error(stats: TransformStats, to: object, frm: object, message: str) -> None:
    stats.errors.append(
        PatchError(
            context="add_files",
            file=str(to or ""),
            pattern=str(frm or ""),
            expected=0,
            found=0,
            message=message,
        )
    )


def _plan_add(source_dir: str, base_dir: str, entry: dict) -> list[tuple]:
    """Check one add_files entry and list the steps that would add it.

    Writes nothing. Each step is ("dir", path) or
    ("file", source_path, target_path, mode), in the order to run them.
    Missing parent folders of the target come first.
    """
    frm = entry.get("from")
    to = entry.get("to")
    exclude = entry.get("exclude", [])
    if not isinstance(frm, str) or not frm:
        raise _AddRefused("from is missing or empty")
    if not isinstance(to, str) or not to:
        raise _AddRefused("to is missing or empty")
    if not isinstance(exclude, list) or not all(isinstance(n, str) for n in exclude):
        raise _AddRefused(f"exclude must be a list of names: {frm}")

    if os.path.isabs(frm):
        raise _AddRefused(f"from must be relative to the rules file: {frm}")
    src = os.path.join(base_dir, frm)
    if os.path.islink(src):
        raise _AddRefused(f"source is a symlink, not followed: {frm}")
    if not os.path.lexists(src):
        raise _AddRefused(f"source not found: {frm}")

    if os.path.isabs(to) or ".." in PurePosixPath(to).parts:
        raise _AddRefused(f"target must stay inside the tree: {to}")
    root = os.path.realpath(source_dir)
    dst = os.path.join(source_dir, to)

    # Find the parent folders that do not exist yet, and the folder that does.
    missing: list[str] = []
    folder = os.path.dirname(dst)
    while not os.path.lexists(folder):
        missing.append(folder)
        folder = os.path.dirname(folder)
    real_folder = os.path.realpath(folder)
    if os.path.commonpath([root, real_folder]) != root:
        raise _AddRefused(f"target folder lies outside the tree: {to}")
    if not os.path.isdir(real_folder):
        raise _AddRefused(f"target parent is not a folder: {to}")
    if os.path.lexists(dst):
        raise _AddRefused(f"target already exists: {to}")

    steps: list[tuple] = [("dir", path) for path in reversed(missing)]
    if os.path.isfile(src):
        steps.append(("file", src, dst, stat.S_IMODE(os.stat(src).st_mode)))
        return steps

    if not os.path.isdir(src):
        raise _AddRefused(f"source is not a file or folder: {frm}")
    for dirpath, dirs, files in os.walk(src):
        dirs[:] = [d for d in dirs if d not in exclude]
        files = [f for f in files if f not in exclude]
        rel = os.path.relpath(dirpath, src)
        target_dir = dst if rel == "." else os.path.join(dst, rel)
        steps.append(("dir", target_dir))
        for name in dirs + files:
            full = os.path.join(dirpath, name)
            if os.path.islink(full):
                raise _AddRefused(
                    f"symlink inside source, not followed: {os.path.relpath(full, base_dir)}"
                )
        for name in files:
            full = os.path.join(dirpath, name)
            if not os.path.isfile(full):
                raise _AddRefused(
                    f"not a regular file: {os.path.relpath(full, base_dir)}"
                )
            steps.append((
                "file", full, os.path.join(target_dir, name),
                stat.S_IMODE(os.stat(full).st_mode),
            ))
    return steps


def add_files(
    source_dir: str,
    entries: list[dict],
    stats: TransformStats,
    base_dir: str,
    dry_run: bool = False,
    journal: Journal | None = None,
) -> None:
    """Copy files and folders from beside the rules file into the source tree.

    Each entry has:
      - from: path relative to base_dir (the folder of the rules file)
      - to: path relative to source_dir; must not exist yet
      - exclude: optional list of names skipped at any depth

    Each entry is checked before anything is written for it. A bad entry is
    an error and writes nothing. Entries run in order, so a later entry can
    add into a folder an earlier one created.
    """
    if not isinstance(entries, list):
        _add_error(stats, None, None, "add_files must be a list")
        return

    added = 0
    for entry in entries:
        to = entry.get("to") if isinstance(entry, dict) else None
        record = stats.add_entry(
            "add_files",
            to if isinstance(to, str) else None,
            entry.get("expected_count") if isinstance(entry, dict) else None,
        )
        if not isinstance(entry, dict):
            record["found"] = 0
            _add_error(stats, None, None, "entry must have from and to")
            continue
        try:
            steps = _plan_add(source_dir, base_dir, entry)
        except _AddRefused as e:
            record["found"] = 0
            _add_error(stats, entry.get("to"), entry.get("from"), str(e))
            continue

        for step in steps:
            if step[0] == "dir":
                if dry_run:
                    log.info("  [dry-run] would add folder %s", step[1])
                else:
                    if journal:
                        journal.created(step[1])
                    os.mkdir(step[1])
            else:
                _, src_path, dst_path, mode = step
                added += 1
                if dry_run:
                    log.info("  [dry-run] would add %s", dst_path)
                else:
                    if journal:
                        journal.created(dst_path)
                    shutil.copyfile(src_path, dst_path)
                    os.chmod(dst_path, mode)
        record["found"] = sum(step[0] == "file" for step in steps)
        stats.files_modified.add(entry["to"])

    log.info("  add_files: %d file(s) added", added)


def remove_blocks(
    source_dir: str,
    blocks: list[dict],
    stats: TransformStats,
    dry_run: bool = False,
    journal: Journal | None = None,
) -> None:
    """Remove multi-line blocks from files by start/end markers.

    Each block dict has:
      - file: relative path in source tree
      - start: string marking the beginning of the block
      - end: string marking the end of the block
      - expected_count: how many blocks to expect (default 1)
      - include_end: whether to include the end marker line in removal (default True)
    """
    for block in blocks:
        entry = stats.add_entry(
            "remove_blocks", block.get("file"), block.get("expected_count", 1),
        )
        target_file = block["file"]
        start_marker = block["start"]
        end_marker = block["end"]
        expected = block.get("expected_count", 1)
        include_end = block.get("include_end", True)

        fp = os.path.join(source_dir, target_file)
        if not os.path.isfile(fp):
            entry["found"] = 0
            if expected > 0:
                stats.errors.append(
                    PatchError(
                        context="remove_blocks",
                        file=target_file,
                        pattern=start_marker,
                        expected=expected,
                        found=0,
                        message="File not found",
                    )
                )
            continue

        try:
            content = open(fp).read()
        except (IOError, UnicodeDecodeError) as e:
            entry["found"] = 0
            stats.errors.append(
                PatchError(
                    context="remove_blocks",
                    file=target_file,
                    pattern=start_marker,
                    expected=expected,
                    found=0,
                    message=f"cannot read block file ({e})",
                )
            )
            continue

        lines = content.split("\n")
        new_lines: list[str] = []
        in_block = False
        removed_count = 0

        for line in lines:
            if not in_block:
                if start_marker in line:
                    in_block = True
                    removed_count += 1
                    continue  # skip start line
                new_lines.append(line)
            else:
                if end_marker in line:
                    in_block = False
                    if not include_end:
                        new_lines.append(line)
                    # block complete
                else:
                    pass  # skip lines inside block

        entry["found"] = removed_count

        if in_block:
            stats.errors.append(
                PatchError(
                    context="remove_blocks",
                    file=target_file,
                    pattern=start_marker,
                    expected=expected,
                    found=removed_count,
                    message=f"block starting at {start_marker!r} has no end marker {end_marker!r}",
                )
            )
            continue

        if expected > 0 and removed_count != expected:
            stats.errors.append(
                PatchError(
                    context="remove_blocks",
                    file=target_file,
                    pattern=start_marker,
                    expected=expected,
                    found=removed_count,
                )
            )

        if removed_count > 0:
            if dry_run:
                log.info(
                    "  [dry-run] would remove %d block(s) from %s",
                    removed_count,
                    target_file,
                )
            else:
                if journal:
                    journal.save(fp)
                open(fp, "w").write("\n".join(new_lines))
            stats.blocks_removed += removed_count
            stats.files_modified.add(target_file)


def check_postconditions(
    source_dir: str,
    checks: dict,
) -> tuple[bool, list[str]]:
    """Run postcondition checks against the source tree.

    Returns (all_passed, list_of_messages).
    """
    messages: list[str] = []
    passed = True

    # absent_strings: must NOT appear anywhere
    for s in checks.get("absent_strings", []):
        hits = _grep_source(source_dir, s)
        if hits:
            passed = False
            messages.append(f"FAIL absent: {s!r} found in {len(hits)} file(s):")
            for h in hits[:5]:
                messages.append(f"  {h}")
        else:
            messages.append(f"OK   absent: {s!r}")

    # present_strings: must STILL appear somewhere
    for s in checks.get("present_strings", []):
        hits = _grep_source(source_dir, s)
        if hits:
            messages.append(f"OK   present: {s!r}")
        else:
            passed = False
            messages.append(f"FAIL present: {s!r} not found anywhere")

    # build_command: run and check exit code
    build_cmd = checks.get("build_command")
    if build_cmd:
        messages.append(f"Running build: {build_cmd}")
        result = subprocess.run(
            build_cmd,
            shell=True,
            cwd=source_dir,
            capture_output=True,
            text=True,
        )
        if result.returncode == 0:
            messages.append("OK   build succeeded")
        else:
            passed = False
            messages.append(f"FAIL build failed (rc={result.returncode})")
            if result.stderr:
                for line in result.stderr.strip().split("\n")[-10:]:
                    messages.append(f"  {line}")

    return passed, messages


def _grep_source(source_dir: str, pattern: str) -> list[str]:
    """Find files containing a literal string. Returns list of relative paths."""
    hits: list[str] = []
    for root, _, files in os.walk(source_dir):
        # Skip hidden dirs and node_modules
        basename = os.path.basename(root)
        if basename.startswith(".") or basename == "node_modules":
            continue
        for fname in files:
            fp = os.path.join(root, fname)
            try:
                content = open(fp).read()
            except (IOError, UnicodeDecodeError):
                continue
            if pattern in content:
                hits.append(os.path.relpath(fp, source_dir))
    return hits


def transform_project(
    rules_arg: str,
    source_override: str | None = None,
    dry_run: bool = False,
    check_only: bool = False,
    debug_queries: bool = False,
    stats: TransformStats | None = None,
) -> tuple[TransformStats, bool]:
    """Main orchestrator: load rules and apply all transforms.

    Returns (stats, postconditions_passed). Pass stats to keep what was
    collected when the run raises.
    """
    rules_path = _resolve_rules_path(rules_arg)
    with open(rules_path) as f:
        rules = yaml.safe_load(f) or {}

    project = rules.get("project", "unknown")
    source_dir = source_override or rules.get("source_dir", ".")
    source_dir = os.path.expanduser(source_dir)

    if not os.path.isdir(source_dir):
        raise FileNotFoundError(f"Source directory not found: {source_dir}")

    log.info("Transform: project=%s source=%s rules=%s", project, source_dir, rules_path)

    if stats is None:
        stats = TransformStats()

    if check_only:
        # Only run postconditions
        postconditions = rules.get("postconditions", {})
        if postconditions:
            ok, msgs = check_postconditions(source_dir, postconditions)
            return stats, ok
        return stats, True

    # All or nothing: every write and delete below is journalled.
    journal = Journal()
    try:
        # Phase 1: Delete files
        if "delete_files" in rules:
            log.info("Phase: delete_files (%d files)", len(rules["delete_files"]))
            delete_files(
                source_dir, rules["delete_files"], stats, dry_run, journal,
            )

        # Phase 1b: Add files (before text replacements, which may edit them)
        if "add_files" in rules:
            log.info("Phase: add_files (%d entries)", len(rules["add_files"]))
            add_files(
                source_dir, rules["add_files"], stats,
                os.path.dirname(rules_path), dry_run, journal,
            )

        # Phase 2: Remove blocks (before text replacements — blocks may contain
        # text that would otherwise match replacement patterns)
        if "remove_blocks" in rules:
            log.info("Phase: remove_blocks (%d blocks)", len(rules["remove_blocks"]))
            remove_blocks(
                source_dir, rules["remove_blocks"], stats, dry_run, journal,
            )

        # Phase 3: AST transforms (structural, language-aware)
        if "ast_transforms" in rules:
            listed = len(stats.report)
            try:
                from mogrix.ast_transforms import ASTTransformEngine
                ast_engine = ASTTransformEngine(source_dir)
                log.info(
                    "Phase: ast_transforms (%d rules)",
                    len(rules["ast_transforms"]),
                )
                ast_engine.apply_transforms(
                    rules["ast_transforms"], stats,
                    dry_run=dry_run, debug_queries=debug_queries,
                    journal=journal,
                )
            except RuntimeError as e:
                log.error("AST transforms unavailable: %s", e)
                # List the rules that did not get to run.
                for rule in rules["ast_transforms"][len(stats.report) - listed:]:
                    stats.add_entry(
                        "ast_transforms",
                        rule.get("file") or None,
                        rule.get("expected_count"),
                    )
                stats.errors.append(
                    PatchError(
                        context="AST transforms unavailable",
                        file=source_dir,
                        pattern="",
                        expected=0,
                        found=0,
                        message=str(e),
                    )
                )

        # Phase 4: Text replacements
        if "text_replacements" in rules:
            log.info(
                "Phase: text_replacements (%d rules)",
                len(rules["text_replacements"]),
            )
            apply_text_replacements(
                source_dir,
                rules["text_replacements"],
                stats,
                strict=True,
                context_name=project,
                dry_run=dry_run,
                journal=journal,
            )

        # Phase 4: Remove lines
        if "remove_lines" in rules:
            log.info("Phase: remove_lines (%d patterns)", len(rules["remove_lines"]))
            apply_remove_lines(
                source_dir, rules["remove_lines"], stats, dry_run, journal,
            )

        # Phase 5: Postconditions
        postconditions = rules.get("postconditions", {})
        postconditions_ok = True
        if stats.errors:
            log.info("Errors: restoring the source tree")
            journal.restore()
            stats.restored = True
        elif postconditions and not dry_run:
            log.info("Phase: postconditions")
            postconditions_ok, msgs = check_postconditions(source_dir, postconditions)
            for msg in msgs:
                log.info("  %s", msg)
    except BaseException:
        journal.restore()
        stats.restored = True
        raise

    return stats, postconditions_ok
