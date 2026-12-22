"""The same input gives the same output, and --report says what each rule did."""

from __future__ import annotations

import glob
import json
import os
from unittest import mock

import yaml
from click.testing import CliRunner

from mogrix.cli import main

RESTORED = "No changes were made: the source tree was restored."
COUNT_LABELS = (
    "Files modified:",
    "AST transforms:",
    "Text replacements:",
    "Lines removed:",
    "Files deleted:",
    "Blocks removed:",
)
MISSING = {"file": "keep.txt", "match": "NOT THERE", "replace": "x"}


def _write(root, rel, content):
    path = os.path.join(root, rel)
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w") as f:
        f.write(content)


def _snapshot(root):
    """Every path with its bytes, or None for a folder."""
    snap = {}
    for dirpath, dirs, files in os.walk(root):
        for name in dirs:
            snap[os.path.relpath(os.path.join(dirpath, name), root)] = None
        for name in files:
            full = os.path.join(dirpath, name)
            with open(full, "rb") as f:
                snap[os.path.relpath(full, root)] = f.read()
    return snap


def _rules(folder, tree, body, name="rules.yaml"):
    folder.mkdir(exist_ok=True)
    rules = {"project": "t", "source_dir": str(tree), **body}
    path = folder / name
    path.write_text(yaml.safe_dump(rules))
    return str(path)


def _run(*args):
    return CliRunner().invoke(main, ["transform", *[str(a) for a in args]])


def test_two_clean_runs_give_identical_trees(tmp_path):
    files = {
        f"src/{name}.txt": f"OLD {name}\nDROP {name}\nOLD again\n"
        for name in ("delta", "alpha", "echo", "charlie", "bravo")
    }
    body = {
        "add_files": [{"from": "extra", "to": "added"}],
        "text_replacements": [{
            "file_glob": "**/*.txt", "match": "OLD", "replace": "NEW",
            "all": True, "expected_count": 12,
        }],
        "remove_lines": [{"file_glob": "**/*.txt", "pattern": "DROP"}],
    }
    _write(tmp_path / "rules", "extra/two.txt", "OLD two\n")
    _write(tmp_path / "rules", "extra/one.txt", "OLD one\n")
    rules = _rules(tmp_path / "rules", ".", body)

    real_glob = glob.glob

    def backwards(*args, **kwargs):
        return real_glob(*args, **kwargs)[::-1]

    trees = []
    # The second copy is made in the other order, and lists files backwards.
    for label, order, listing in (
        ("first", list(files), real_glob),
        ("second", list(files)[::-1], backwards),
    ):
        tree = tmp_path / label
        for rel in order:
            _write(tree, rel, files[rel])
        with mock.patch("glob.glob", listing):
            result = _run(rules, "--source", tree)
        assert result.exit_code == 0, result.output
        trees.append(_snapshot(tree))

    assert trees[0] == trees[1]
    assert trees[0]["src/alpha.txt"] == b"NEW alpha\nNEW again\n"
    assert trees[0]["added/one.txt"] == b"NEW one\n"


def test_report_lists_each_rule_and_match_count(tmp_path):
    query = '(function_item name: (identifier) @name (#match? @name "^old")) @fn'
    body = {
        "delete_files": ["gone.txt", "never.txt"],
        "add_files": [{"from": "extra", "to": "added"}],
        "remove_blocks": [{
            "file": "blocks.txt", "start": "#BEGIN", "end": "#END",
            "expected_count": 3,
        }],
        "ast_transforms": [{
            "file": "src/lib.rs", "query": query, "capture": "fn",
            "action": "remove", "expected_count": 4,
        }],
        "text_replacements": [{
            "file_glob": "text/*.txt", "match": "OLD", "replace": "NEW",
            "all": True, "expected_count": 5,
        }],
        "remove_lines": [{"file_glob": "lines/*.txt", "pattern": "DROP"}],
    }
    _write(tmp_path / "rules", "extra/one.txt", "1\n")
    _write(tmp_path / "rules", "extra/sub/two.txt", "2\n")
    rules = _rules(tmp_path / "rules", ".", body)

    reports = []
    for label in ("first", "a-second-folder"):
        tree = tmp_path / label
        _write(tree, "gone.txt", "bye\n")
        _write(tree, "blocks.txt", "#BEGIN\nx\n#END\n" * 3 + "keep\n")
        _write(tree, "src/lib.rs", "".join(f"fn old{i}() {{}}\n" for i in range(4)))
        _write(tree, "text/a.txt", "OLD OLD\n")
        _write(tree, "text/b.txt", "OLD OLD OLD\n")
        _write(tree, "lines/a.txt", "DROP\n" * 2 + "keep\n")
        _write(tree, "lines/b.txt", "DROP\n" * 4 + "keep\n")
        report = tmp_path / f"{label}.json"
        result = _run(rules, "--source", tree, "--report", report)
        assert result.exit_code == 0, result.output
        reports.append(report.read_text())

    assert reports[0] == reports[1]
    assert str(tmp_path) not in reports[0]

    def entry(phase, file, expected, found):
        return {"expected": expected, "file": file, "found": found, "phase": phase}

    entries = json.loads(reports[0])
    assert entries == [
        entry("delete_files", "gone.txt", None, 1),
        entry("delete_files", "never.txt", None, 0),
        entry("add_files", "added", None, 2),
        entry("remove_blocks", "blocks.txt", 3, 3),
        entry("ast_transforms", "src/lib.rs", 4, 4),
        entry("text_replacements", "text/*.txt", 5, 5),
        entry("remove_lines", "lines/*.txt", None, 6),
    ]
    for item in entries:
        assert list(item) == ["expected", "file", "found", "phase"]


def _failing_tree(tmp_path):
    tree = tmp_path / "tree"
    _write(tree, "gone.txt", "bye\n")
    _write(tree, "text.txt", "hello OLD world\n")
    _write(tree, "keep.txt", "keep\n")
    return tree


GOOD = {
    "delete_files": ["gone.txt"],
    "text_replacements": [{"file": "text.txt", "match": "OLD", "replace": "NEW"}],
}
BAD = {**GOOD, "text_replacements": GOOD["text_replacements"] + [MISSING]}
CRASH = {
    **GOOD,
    "remove_lines": [{"file": "text.txt", "pattern": "(", "is_regex": True}],
}


def test_failed_run_says_the_tree_was_restored(tmp_path):
    tree = _failing_tree(tmp_path)
    before = _snapshot(tree)

    result = _run(_rules(tmp_path, tree, BAD))

    assert result.exit_code == 2, result.output
    assert _snapshot(tree) == before
    lines = result.output.splitlines()
    assert RESTORED in lines
    assert lines.index(RESTORED) > next(
        i for i, line in enumerate(lines) if "NOT THERE" in line
    )
    for label in COUNT_LABELS:
        assert label not in result.output

    # A dry run changes nothing, so it has nothing to restore.
    result = _run(_rules(tmp_path, tree, BAD), "--dry-run")
    assert result.exit_code == 2, result.output
    assert "NOT THERE" in result.output
    assert RESTORED not in result.output
    for label in COUNT_LABELS:
        assert label not in result.output

    # A crash also restores the tree, and the user is told.
    result = _run(_rules(tmp_path, tree, CRASH))
    assert result.exit_code == 1, result.output
    assert _snapshot(tree) == before
    assert RESTORED in result.output.splitlines()


def test_failed_run_still_writes_the_report(tmp_path):
    tree = _failing_tree(tmp_path)
    before = _snapshot(tree)
    report = tmp_path / "report.json"

    def entry(phase, file, expected, found):
        return {"expected": expected, "file": file, "found": found, "phase": phase}

    deleted = entry("delete_files", "gone.txt", None, 1)
    replaced = entry("text_replacements", "text.txt", 1, 1)

    body = {
        "delete_files": ["gone.txt"],
        "add_files": [{"from": "no-such-file", "to": "added.txt"}],
        "remove_blocks": [{"file": "nope.txt", "start": "B", "end": "E"}],
        "ast_transforms": [{"query": "(identifier) @n"}],
        "text_replacements": BAD["text_replacements"],
    }
    expected = [
        deleted,
        entry("add_files", "added.txt", None, 0),
        entry("remove_blocks", "nope.txt", 1, 0),
        entry("ast_transforms", None, None, 0),
        replaced,
        entry("text_replacements", "keep.txt", 1, 0),
    ]
    for extra in ([], ["--dry-run"]):
        report.unlink(missing_ok=True)
        result = _run(_rules(tmp_path, tree, body), "--report", report, *extra)
        assert result.exit_code == 2, result.output
        assert json.loads(report.read_text()) == expected
        assert _snapshot(tree) == before

    # A crash: the rule that was running has no count.
    result = _run(_rules(tmp_path, tree, CRASH), "--report", report)
    assert result.exit_code == 1, result.output
    assert json.loads(report.read_text()) == [
        deleted, replaced, entry("remove_lines", "text.txt", None, None),
    ]

    # AST rules that could not run are still listed.
    with mock.patch(
        "mogrix.ast_transforms.ASTTransformEngine",
        side_effect=RuntimeError("tree-sitter is missing"),
    ):
        result = _run(
            _rules(tmp_path, tree, {"ast_transforms": [{"file": "keep.txt"}]}),
            "--report", report,
        )
    assert result.exit_code == 2, result.output
    assert json.loads(report.read_text()) == [
        entry("ast_transforms", "keep.txt", None, None),
    ]

    # A report that cannot be written stops the run before any change.
    for bad_path in (tmp_path / "no-such-folder" / "report.json", tmp_path):
        result = _run(_rules(tmp_path, tree, GOOD), "--report", bad_path)
        assert result.exit_code == 1, result.output
        assert f"Cannot write report {bad_path}" in result.output
        assert _snapshot(tree) == before
