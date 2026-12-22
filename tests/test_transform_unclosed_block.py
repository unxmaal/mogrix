"""Block removal and AST errors must say what is wrong, and never half-write a file.

Each test runs through `mogrix transform` with click's CliRunner.
"""

from __future__ import annotations

import os
from unittest import mock

import yaml
from click.testing import CliRunner

from mogrix.cli import main
from mogrix.text_transforms import PatchError

MISSING_TS = "tree-sitter-rust is not installed"
GOOD_QUERY = '(function_item name: (identifier) @name (#eq? @name "old_name")) @fn'
BLOCK_TEXT = "keep\nBEGIN\nstuff\nEND\nafter\n"


def _write_bytes(root, rel, data: bytes):
    path = os.path.join(root, rel)
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "wb") as f:
        f.write(data)


def _rules(tmp_path, tree, body):
    rules = {"project": "t", "source_dir": str(tree), **body}
    path = tmp_path / "rules.yaml"
    path.write_text(yaml.safe_dump(rules))
    return str(path)


def _run(rules_path):
    return CliRunner().invoke(main, ["transform", rules_path])


def test_missing_end_marker_is_an_error_and_keeps_the_file(tmp_path):
    tree = tmp_path / "tree"
    _write_bytes(str(tree), "src/a.txt", BLOCK_TEXT.replace("END\n", "").encode())
    before = (tree / "src/a.txt").read_bytes()
    rules = _rules(tmp_path, tree, {
        "remove_blocks": [{"file": "src/a.txt", "start": "BEGIN", "end": "END"}],
    })
    result = _run(rules)
    assert result.exit_code == 2, result.output
    assert "src/a.txt" in result.output
    assert (tree / "src/a.txt").read_bytes() == before


def test_unreadable_block_file_is_an_error(tmp_path):
    tree = tmp_path / "tree"
    _write_bytes(str(tree), "src/a.txt", BLOCK_TEXT.encode())
    os.chmod(tree / "src/a.txt", 0)
    rules = _rules(tmp_path, tree, {
        "remove_blocks": [{"file": "src/a.txt", "start": "BEGIN", "end": "END"}],
    })
    try:
        result = _run(rules)
        assert result.exit_code == 2, result.output
        assert "src/a.txt" in result.output
    finally:
        os.chmod(tree / "src/a.txt", 0o644)
    assert (tree / "src/a.txt").read_bytes() == BLOCK_TEXT.encode()


def test_non_utf8_block_file_is_an_error(tmp_path):
    tree = tmp_path / "tree"
    data = b"keep\nBEGIN\n\xff\xfe bad\nEND\n"
    _write_bytes(str(tree), "src/a.txt", data)
    result = _run(_rules(tmp_path, tree, {
        "remove_blocks": [{"file": "src/a.txt", "start": "BEGIN", "end": "END"}],
    }))
    assert result.exit_code == 2, result.output
    assert "src/a.txt" in result.output
    assert (tree / "src/a.txt").read_bytes() == data


def test_missing_file_message_is_true(tmp_path):
    tree = tmp_path / "tree"
    tree.mkdir()
    rules = _rules(tmp_path, tree, {
        "ast_transforms": [
            {"file": "src/nope.rs", "query": GOOD_QUERY, "action": "replace",
             "replacement": "new_name"},
        ],
    })
    result = _run(rules)
    assert result.exit_code == 2, result.output
    assert "File not found: src/nope.rs" in result.output
    assert "pattern not found" not in result.output


def test_missing_treesitter_message_is_true(tmp_path):
    tree = tmp_path / "tree"
    _write_bytes(str(tree), "src/lib.rs", b"fn old_name() {}\n")
    rules = _rules(tmp_path, tree, {
        "ast_transforms": [
            {"file": "src/lib.rs", "query": "(identifier) @n",
             "action": "replace", "replacement": "new_name"},
        ],
    })
    with mock.patch(
        "mogrix.ast_transforms.ASTTransformEngine",
        side_effect=RuntimeError(MISSING_TS),
    ):
        result = _run(rules)
    assert result.exit_code == 2, result.output
    assert MISSING_TS in result.output
    assert "pattern not found" not in result.output


def test_count_error_text_is_unchanged():
    # Guard: this already passes and must keep passing.
    err = PatchError(
        context="remove_blocks",
        file="src/a.txt",
        pattern="BEGIN",
        expected=1,
        found=0,
    )
    assert str(err) == (
        "  remove_blocks: pattern not found in src/a.txt "
        "(expected 1, found 0)\n"
        "    pattern: 'BEGIN'"
    )
