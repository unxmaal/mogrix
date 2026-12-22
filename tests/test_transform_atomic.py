"""A transform either applies completely or leaves the tree as it was.

Each failing test first runs the part of the rules that comes before the
failure on a copy of the tree, to show that there was something to undo.
"""

from __future__ import annotations

import os
import re
import shutil
import stat

import pytest
import yaml
from click.testing import CliRunner

from mogrix.cli import main
from mogrix.source_transform import transform_project

RUST_SRC = "fn old_name() -> u32 {\n    1\n}\n"
AST_RULE = {
    "file": "src/lib.rs",
    "query": '(function_item name: (identifier) @name (#eq? @name "old_name")) @fn',
    "capture": "fn",
    "action": "replace",
    "replacement": "fn old_name() -> u32 {\n    2\n}",
    "expected_count": 1,
}
MISSING_PATTERN = {"file": "keep.txt", "match": "NOT THERE", "replace": "x"}


def _write(root, rel, content, mode=0o644):
    path = os.path.join(root, rel)
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w") as f:
        f.write(content)
    os.chmod(path, mode)


def _snapshot(root):
    """Every path with its kind, mode, and bytes or link target."""
    snap = {}
    for dirpath, dirs, files in os.walk(root):
        for name in dirs + files:
            full = os.path.join(dirpath, name)
            info = os.lstat(full)
            mode = stat.S_IMODE(info.st_mode)
            if stat.S_ISLNK(info.st_mode):
                entry = ("link", os.readlink(full))
            elif stat.S_ISDIR(info.st_mode):
                entry = ("dir", mode)
            else:
                with open(full, "rb") as f:
                    entry = ("file", mode, f.read())
            snap[os.path.relpath(full, root)] = entry
    return snap


def _rules(tmp_path, tree, body, name="rules.yaml"):
    rules = {"project": "t", "source_dir": str(tree), **body}
    path = tmp_path / name
    path.write_text(yaml.safe_dump(rules))
    return str(path)


def _changes_by(tmp_path, tree, body):
    """Apply body to a copy of the tree; return the paths that changed."""
    copy = tmp_path / "copy"
    shutil.copytree(tree, copy, symlinks=True)
    stats, _ = transform_project(_rules(tmp_path, copy, body, "earlier.yaml"))
    assert stats.errors == []
    before, after = _snapshot(tree), _snapshot(copy)
    shutil.rmtree(copy)
    return {p for p in before.keys() | after.keys() if before.get(p) != after.get(p)}


def test_wrong_count_leaves_tree_unchanged(tmp_path):
    tree = tmp_path / "tree"
    _write(tree, "gone.txt", "bye\n")
    _write(tree, "a.txt", "OLD x OLD\n")
    earlier = {"delete_files": ["gone.txt"]}
    wrong = {"file": "a.txt", "match": "OLD", "replace": "NEW",
             "all": True, "expected_count": 3}
    assert _changes_by(tmp_path, tree, earlier) == {"gone.txt"}
    before = _snapshot(tree)

    stats, _ = transform_project(_rules(
        tmp_path, tree, {**earlier, "text_replacements": [wrong]},
    ))

    assert [(e.expected, e.found) for e in stats.errors] == [(3, 2)]
    assert _snapshot(tree) == before


def test_late_error_undoes_earlier_phases(tmp_path):
    tree = tmp_path / "tree"
    _write(tree, "gone.txt", "bye\n")
    _write(tree, "blocks.txt", "a\n#BEGIN\nx\n#END\nb\n")
    _write(tree, "src/lib.rs", RUST_SRC)
    _write(tree, "text.txt", "hello OLD world\n")
    _write(tree, "lines.txt", "keep\nDROP_ME here\n")
    _write(tree, "keep.txt", "keep\n")
    good = {
        "delete_files": ["gone.txt"],
        "remove_blocks": [
            {"file": "blocks.txt", "start": "#BEGIN", "end": "#END"},
        ],
        "ast_transforms": [AST_RULE],
        "text_replacements": [
            {"file": "text.txt", "match": "OLD", "replace": "NEW"},
        ],
        "remove_lines": [{"file": "lines.txt", "pattern": "DROP_ME"}],
    }
    assert _changes_by(tmp_path, tree, good) == {
        "gone.txt", "blocks.txt", "src/lib.rs", "text.txt", "lines.txt",
    }
    before = _snapshot(tree)

    bad = {
        **good,
        "text_replacements": good["text_replacements"] + [MISSING_PATTERN],
        # Postconditions must be skipped: this one would leave a mark.
        "postconditions": {"build_command": "touch postcondition-ran"},
    }
    stats, _ = transform_project(_rules(tmp_path, tree, bad))

    assert len(stats.errors) == 1
    assert _snapshot(tree) == before


def test_deleted_file_is_restored(tmp_path):
    tree = tmp_path / "tree"
    _write(tree, "sub/gone.bin", "bytes \x00\x01\n")
    _write(tree, "keep.txt", "keep\n")
    earlier = {"delete_files": ["sub/gone.bin"]}
    assert _changes_by(tmp_path, tree, earlier) == {"sub/gone.bin"}
    before = _snapshot(tree)

    stats, _ = transform_project(_rules(
        tmp_path, tree, {**earlier, "text_replacements": [MISSING_PATTERN]},
    ))

    assert len(stats.errors) == 1
    assert _snapshot(tree) == before


def test_crash_in_a_phase_restores_the_tree(tmp_path):
    tree = tmp_path / "tree"
    _write(tree, "gone.txt", "bye\n")
    _write(tree, "sub/inner.txt", "inner\n")
    _write(tree, "text.txt", "hello OLD world\n")
    earlier = {"delete_files": ["gone.txt"]}
    assert _changes_by(tmp_path, tree, earlier) == {"gone.txt"}
    before = _snapshot(tree)

    # A folder in delete_files raises after the file before it is gone.
    with pytest.raises(IsADirectoryError):
        transform_project(_rules(
            tmp_path, tree, {"delete_files": ["gone.txt", "sub"]},
        ))
    assert _snapshot(tree) == before

    # A crash in the last phase, after other phases have written.
    earlier["text_replacements"] = [
        {"file": "text.txt", "match": "OLD", "replace": "NEW"},
    ]
    assert _changes_by(tmp_path, tree, earlier) == {"gone.txt", "text.txt"}
    with pytest.raises(re.error):
        transform_project(_rules(tmp_path, tree, {
            **earlier,
            "remove_lines": [
                {"file": "text.txt", "pattern": "(", "is_regex": True},
            ],
        }))
    assert _snapshot(tree) == before


def test_file_mode_and_symlinks_are_restored(tmp_path):
    tree = tmp_path / "tree"
    _write(tree, "run.sh", "#!/bin/sh\n", mode=0o751)
    _write(tree, "secret.txt", "OLD secret\n", mode=0o600)
    _write(tree, "real.txt", "OLD real\n", mode=0o640)
    _write(tree, "sub/inner.txt", "inner\n")
    _write(tree, "keep.txt", "keep\n")
    os.symlink("keep.txt", tree / "file-link")
    os.symlink("sub", tree / "dir-link")
    os.symlink("real.txt", tree / "write-link")
    earlier = {
        "delete_files": ["run.sh", "file-link", "dir-link"],
        "text_replacements": [
            {"file": "secret.txt", "match": "OLD", "replace": "NEW"},
            {"file": "write-link", "match": "OLD", "replace": "NEW"},
        ],
    }
    assert _changes_by(tmp_path, tree, earlier) == {
        "run.sh", "file-link", "dir-link", "secret.txt", "real.txt",
    }
    before = _snapshot(tree)

    bad = {
        **earlier,
        "text_replacements": earlier["text_replacements"] + [MISSING_PATTERN],
    }
    stats, _ = transform_project(_rules(tmp_path, tree, bad))

    assert len(stats.errors) == 1
    assert _snapshot(tree) == before


def test_missing_block_file_message_is_true(tmp_path):
    tree = tmp_path / "tree"
    _write(tree, "gone.txt", "bye\n")
    earlier = {"delete_files": ["gone.txt"]}
    assert _changes_by(tmp_path, tree, earlier) == {"gone.txt"}
    before = _snapshot(tree)

    result = CliRunner().invoke(main, ["transform", _rules(tmp_path, tree, {
        **earlier,
        "remove_blocks": [
            {"file": "src/nope.txt", "start": "BEGIN", "end": "END"},
        ],
    })])

    assert result.exit_code == 2, result.output
    assert "File not found" in result.output
    assert "src/nope.txt" in result.output
    assert "pattern not found" not in result.output
    assert _snapshot(tree) == before


def test_success_still_writes(tmp_path):
    tree = tmp_path / "tree"
    _write(tree, "gone.txt", "bye\n")
    _write(tree, "blocks.txt", "a\n#BEGIN\nx\n#END\nb\n")
    _write(tree, "src/lib.rs", RUST_SRC)
    _write(tree, "text.txt", "hello OLD world\n", mode=0o755)
    _write(tree, "lines.txt", "keep\nDROP_ME here\n")

    result = CliRunner().invoke(main, ["transform", _rules(tmp_path, tree, {
        "delete_files": ["gone.txt"],
        "remove_blocks": [
            {"file": "blocks.txt", "start": "#BEGIN", "end": "#END"},
        ],
        "ast_transforms": [AST_RULE],
        "text_replacements": [
            {"file": "text.txt", "match": "OLD", "replace": "NEW"},
        ],
        "remove_lines": [{"file": "lines.txt", "pattern": "DROP_ME"}],
        "postconditions": {"present_strings": ["NEW"]},
    })])

    assert result.exit_code == 0, result.output
    for line in (
        "Files modified:     5",
        "AST transforms:     1",
        "Text replacements:  1",
        "Lines removed:      1",
        "Files deleted:      1",
        "Blocks removed:     1",
        "Postconditions: PASS",
    ):
        assert line in result.output
    assert _snapshot(tree) == {
        "blocks.txt": ("file", 0o644, b"a\nb\n"),
        "lines.txt": ("file", 0o644, b"keep\n"),
        "src": _snapshot(tree)["src"],
        "src/lib.rs": ("file", 0o644, b"fn old_name() -> u32 {\n    2\n}\n"),
        "text.txt": ("file", 0o755, b"hello NEW world\n"),
    }
