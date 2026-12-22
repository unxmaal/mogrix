"""Pin down today's behaviour of the source transform engine.

These tests protect existing users. They pass before any change is made.
"""

from __future__ import annotations

import os

import yaml
from click.testing import CliRunner

from mogrix.cli import main
from mogrix.source_transform import transform_project


def _write(root, rel, content):
    path = os.path.join(root, rel)
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w") as f:
        f.write(content)


def _read(root, rel):
    with open(os.path.join(root, rel)) as f:
        return f.read()


def _snapshot(root):
    snap = {}
    for dirpath, _, files in os.walk(root):
        for name in files:
            full = os.path.join(dirpath, name)
            with open(full, "rb") as f:
                snap[os.path.relpath(full, root)] = f.read()
    return snap


def _rules(tmp_path, tree, body):
    rules = {"project": "t", "source_dir": str(tree), **body}
    path = tmp_path / "rules.yaml"
    path.write_text(yaml.safe_dump(rules))
    return str(path)


def test_text_replacement(tmp_path):
    tree = tmp_path / "tree"
    _write(tree, "a.txt", "hello OLD world\n")
    rules = _rules(tmp_path, tree, {
        "text_replacements": [
            {"file": "a.txt", "match": "OLD", "replace": "NEW"},
        ],
    })
    transform_project(rules)
    assert _read(tree, "a.txt") == "hello NEW world\n"


def test_text_replacement_all(tmp_path):
    tree = tmp_path / "tree"
    _write(tree, "a.txt", "OLD x OLD\n")
    rules = _rules(tmp_path, tree, {
        "text_replacements": [
            {"file": "a.txt", "match": "OLD", "replace": "NEW",
             "all": True, "expected_count": 2},
        ],
    })
    transform_project(rules)
    assert _read(tree, "a.txt") == "NEW x NEW\n"


def test_remove_blocks(tmp_path):
    tree = tmp_path / "tree"
    _write(tree, "b.txt", "a\n#BEGIN\nx\ny\n#END\nb\n")
    rules = _rules(tmp_path, tree, {
        "remove_blocks": [
            {"file": "b.txt", "start": "#BEGIN", "end": "#END"},
        ],
    })
    transform_project(rules)
    assert _read(tree, "b.txt") == "a\nb\n"


def test_remove_blocks_without_include_end(tmp_path):
    tree = tmp_path / "tree"
    _write(tree, "b.txt", "a\n#BEGIN\nx\ny\n#END\nb\n")
    rules = _rules(tmp_path, tree, {
        "remove_blocks": [
            {"file": "b.txt", "start": "#BEGIN", "end": "#END",
             "include_end": False},
        ],
    })
    transform_project(rules)
    assert _read(tree, "b.txt") == "a\n#END\nb\n"


def test_remove_lines(tmp_path):
    tree = tmp_path / "tree"
    _write(tree, "c.txt", "keep\nDROP_ME here\nkeep2\n")
    rules = _rules(tmp_path, tree, {
        "remove_lines": [
            {"file": "c.txt", "pattern": "DROP_ME"},
        ],
    })
    transform_project(rules)
    assert _read(tree, "c.txt") == "keep\nkeep2\n"


RUST_SRC = "fn old_name() -> u32 {\n    1\n}\n\nfn keep() {}\n"


def test_rust_ast_replacement(tmp_path):
    tree = tmp_path / "tree"
    _write(tree, "src/lib.rs", RUST_SRC)
    rules = _rules(tmp_path, tree, {
        "ast_transforms": [
            {
                "file": "src/lib.rs",
                "query": (
                    '(function_item name: (identifier) @name '
                    '(#eq? @name "old_name")) @fn'
                ),
                "capture": "fn",
                "action": "replace",
                "replacement": "fn old_name() -> u32 {\n    2\n}",
                "expected_count": 1,
            },
        ],
    })
    transform_project(rules)
    assert _read(tree, "src/lib.rs") == (
        "fn old_name() -> u32 {\n    2\n}\n\nfn keep() {}\n"
    )


def test_dry_run_changes_nothing(tmp_path):
    tree = tmp_path / "tree"
    _write(tree, "gone.txt", "bye\n")
    _write(tree, "blocks.txt", "a\n#BEGIN\nx\n#END\nb\n")
    _write(tree, "src/lib.rs", RUST_SRC)
    _write(tree, "text.txt", "hello OLD world\n")
    _write(tree, "lines.txt", "keep\nDROP_ME here\nkeep2\n")
    before = _snapshot(tree)
    rules = _rules(tmp_path, tree, {
        "delete_files": ["gone.txt"],
        "remove_blocks": [
            {"file": "blocks.txt", "start": "#BEGIN", "end": "#END"},
        ],
        "ast_transforms": [
            {
                "file": "src/lib.rs",
                "query": (
                    '(function_item name: (identifier) @name '
                    '(#eq? @name "old_name")) @fn'
                ),
                "capture": "fn",
                "action": "replace",
                "replacement": "fn old_name() -> u32 {\n    2\n}",
                "expected_count": 1,
            },
        ],
        "text_replacements": [
            {"file": "text.txt", "match": "OLD", "replace": "NEW"},
        ],
        "remove_lines": [
            {"file": "lines.txt", "pattern": "DROP_ME"},
        ],
    })
    result = CliRunner().invoke(
        main, ["transform", rules, "--dry-run"]
    )
    assert result.exit_code == 0, result.output
    # Every rule matched, so the dry run did real work on paper.
    assert "Files deleted:      1" in result.output
    assert "Blocks removed:     1" in result.output
    assert "AST transforms:     1" in result.output
    assert "Text replacements:  1" in result.output
    assert "Lines removed:      1" in result.output
    assert _snapshot(tree) == before


def test_check_only_changes_nothing(tmp_path):
    tree = tmp_path / "tree"
    _write(tree, "text.txt", "hello OLD world\n")
    _write(tree, "done.txt", "NEW\n")
    before = _snapshot(tree)
    rules = _rules(tmp_path, tree, {
        "text_replacements": [
            {"file": "text.txt", "match": "OLD", "replace": "NEW"},
        ],
        "postconditions": {
            "present_strings": ["NEW"],
            "absent_strings": ["GONE_MARKER"],
        },
    })
    result = CliRunner().invoke(
        main, ["transform", rules, "--check-only"]
    )
    assert result.exit_code == 0, result.output
    assert _snapshot(tree) == before


def test_check_only_reports_failure(tmp_path):
    tree = tmp_path / "tree"
    _write(tree, "text.txt", "hello OLD world\n")
    before = _snapshot(tree)
    rules = _rules(tmp_path, tree, {
        "postconditions": {
            "absent_strings": ["OLD"],
        },
    })
    result = CliRunner().invoke(
        main, ["transform", rules, "--check-only"]
    )
    assert result.exit_code == 3, result.output
    assert _snapshot(tree) == before
