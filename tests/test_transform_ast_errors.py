"""AST transform failures must stop the run: exit 2, and name the file.

Each test runs through `mogrix transform` with click's CliRunner.
"""

from __future__ import annotations

import os

import yaml
from click.testing import CliRunner

from mogrix.cli import main

RUST_SRC = "fn old_name() -> u32 {\n    1\n}\n\nfn keep() {}\n"
GOOD_QUERY = (
    '(function_item name: (identifier) @name '
    '(#eq? @name "old_name")) @fn'
)


def _write(root, rel, content):
    path = os.path.join(root, rel)
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w") as f:
        f.write(content)


def _rules(tmp_path, tree, ast_transforms):
    rules = {
        "project": "t",
        "source_dir": str(tree),
        "ast_transforms": ast_transforms,
    }
    path = tmp_path / "rules.yaml"
    path.write_text(yaml.safe_dump(rules))
    return str(path)


def _run(rules_path):
    return CliRunner().invoke(main, ["transform", rules_path])


def test_missing_file(tmp_path):
    tree = tmp_path / "tree"
    tree.mkdir()
    rules = _rules(tmp_path, tree, [
        {"file": "src/nope.rs", "query": GOOD_QUERY, "action": "replace",
         "replacement": "new_name"},
    ])
    result = _run(rules)
    assert result.exit_code == 2, result.output
    assert "src/nope.rs" in result.output


def test_missing_file_field(tmp_path):
    tree = tmp_path / "tree"
    _write(tree, "src/lib.rs", RUST_SRC)
    rules = _rules(tmp_path, tree, [
        {"query": GOOD_QUERY, "action": "replace", "replacement": "new_name"},
    ])
    result = _run(rules)
    assert result.exit_code == 2, result.output
    # No file field: the rule is named by its position in the list.
    assert "ast_transforms[0]" in result.output


def test_invalid_query(tmp_path):
    tree = tmp_path / "tree"
    _write(tree, "src/lib.rs", RUST_SRC)
    rules = _rules(tmp_path, tree, [
        {"file": "src/lib.rs", "query": "(function_item name: (identifier @name",
         "action": "replace", "replacement": "new_name"},
    ])
    result = _run(rules)
    assert result.exit_code == 2, result.output
    assert "src/lib.rs" in result.output


def test_no_grammar_for_extension(tmp_path):
    tree = tmp_path / "tree"
    _write(tree, "data/file.xyz", "whatever\n")
    rules = _rules(tmp_path, tree, [
        {"file": "data/file.xyz", "query": GOOD_QUERY, "action": "replace",
         "replacement": "new_name"},
    ])
    result = _run(rules)
    assert result.exit_code == 2, result.output
    assert "data/file.xyz" in result.output


def test_unknown_template(tmp_path):
    tree = tmp_path / "tree"
    _write(tree, "src/lib.rs", RUST_SRC)
    rules = _rules(tmp_path, tree, [
        {"file": "src/lib.rs", "template": "no_such_template",
         "language": "rust", "params": {}},
    ])
    result = _run(rules)
    assert result.exit_code == 2, result.output
    assert "src/lib.rs" in result.output


def test_no_query_or_template(tmp_path):
    tree = tmp_path / "tree"
    _write(tree, "src/lib.rs", RUST_SRC)
    rules = _rules(tmp_path, tree, [
        {"file": "src/lib.rs", "action": "replace", "replacement": "new_name"},
    ])
    result = _run(rules)
    assert result.exit_code == 2, result.output
    assert "src/lib.rs" in result.output


def test_named_capture_not_found(tmp_path):
    tree = tmp_path / "tree"
    _write(tree, "src/lib.rs", RUST_SRC)
    rules = _rules(tmp_path, tree, [
        {"file": "src/lib.rs", "query": GOOD_QUERY, "capture": "missing",
         "action": "replace", "replacement": "new_name"},
    ])
    result = _run(rules)
    assert result.exit_code == 2, result.output
    assert "src/lib.rs" in result.output


def test_unknown_action(tmp_path):
    tree = tmp_path / "tree"
    _write(tree, "src/lib.rs", RUST_SRC)
    rules = _rules(tmp_path, tree, [
        {"file": "src/lib.rs", "query": GOOD_QUERY, "action": "bogus"},
    ])
    result = _run(rules)
    assert result.exit_code == 2, result.output
    assert "src/lib.rs" in result.output


def test_unreadable_file(tmp_path):
    tree = tmp_path / "tree"
    _write(tree, "src/lib.rs", RUST_SRC)
    os.chmod(tree / "src/lib.rs", 0)
    rules = _rules(tmp_path, tree, [
        {"file": "src/lib.rs", "query": GOOD_QUERY, "action": "replace",
         "replacement": "new_name"},
    ])
    result = _run(rules)
    assert result.exit_code == 2, result.output
    assert "src/lib.rs" in result.output


def test_no_match_is_a_count_error(tmp_path):
    # Guard: this already passes and must keep passing.
    tree = tmp_path / "tree"
    _write(tree, "src/lib.rs", RUST_SRC)
    rules = _rules(tmp_path, tree, [
        {"file": "src/lib.rs", "query": GOOD_QUERY.replace("old_name", "absent"),
         "expected_count": 1, "action": "replace", "replacement": "new_name"},
    ])
    result = _run(rules)
    assert result.exit_code == 2, result.output


def test_expected_count_zero_allows_a_missing_file(tmp_path):
    # Guard: this already passes and must keep passing.
    tree = tmp_path / "tree"
    tree.mkdir()
    rules = _rules(tmp_path, tree, [
        {"file": "src/nope.rs", "query": GOOD_QUERY, "expected_count": 0,
         "action": "replace", "replacement": "new_name"},
    ])
    result = _run(rules)
    assert result.exit_code == 0, result.output
