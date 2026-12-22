"""Rules can add files and folders with add_files.

Each `from` is relative to the folder of the rules file. Each `to` is
relative to the source tree and must not exist yet. A failure leaves the
tree as it was.
"""

from __future__ import annotations

import os
import shutil
import stat

import pytest
import yaml
from click.testing import CliRunner

from mogrix.cli import main
from mogrix.source_transform import transform_project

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


def _setup(tmp_path):
    """A source tree, and a rules folder beside it holding the files to add."""
    tree = tmp_path / "tree"
    rules_dir = tmp_path / "rules"
    _write(str(rules_dir), "files/x", "new file\n", mode=0o750)
    _write(str(rules_dir), "files/pkg/a.txt", "a\n")
    _write(str(rules_dir), "files/pkg/skip.txt", "skip\n")
    _write(str(rules_dir), "files/pkg/sub/inner.txt", "inner\n")
    _write(str(rules_dir), "files/pkg/sub/skip.txt", "nested skip\n")
    _write(str(rules_dir), "files/pkg/sub/cache/c.txt", "cache\n")
    _write(str(tree), "keep.txt", "keep\n")
    return tree, rules_dir


def _rules(rules_dir, tree, body, name="rules.yaml"):
    """Write a rules file into the rules folder; return its path."""
    path = rules_dir / name
    path.write_text(yaml.safe_dump({"project": "t", "source_dir": str(tree), **body}))
    return str(path)


def _changes_by(tmp_path, rules_dir, tree, body):
    """Apply body to a copy of the tree; return the paths that changed."""
    copy = tmp_path / "copy"
    shutil.copytree(tree, copy, symlinks=True)
    stats, _ = transform_project(_rules(rules_dir, copy, body, "earlier.yaml"))
    assert stats.errors == []
    before, after = _snapshot(tree), _snapshot(copy)
    shutil.rmtree(copy)
    return {p for p in before.keys() | after.keys() if before.get(p) != after.get(p)}


def test_adds_a_file(tmp_path):
    tree, rules_dir = _setup(tmp_path)
    body = {
        "add_files": [{"from": "files/x", "to": "src/x"}],
        # A later phase may edit a file that was just added.
        "text_replacements": [
            {"file": "src/x", "match": "new file", "replace": "edited"},
        ],
    }

    stats, _ = transform_project(_rules(rules_dir, tree, body))

    assert stats.errors == []
    assert os.path.isdir(tree / "src")
    assert _snapshot(tree)["src/x"] == ("file", 0o750, b"edited\n")
    assert "src/x" in stats.files_modified


def test_adds_a_folder(tmp_path):
    tree, rules_dir = _setup(tmp_path)

    stats, _ = transform_project(_rules(rules_dir, tree, {
        "add_files": [{"from": "files/pkg", "to": "vendor/pkg"}],
    }))

    assert stats.errors == []
    snap = _snapshot(tree)
    assert snap["vendor/pkg/a.txt"] == ("file", 0o644, b"a\n")
    assert snap["vendor/pkg/sub/inner.txt"] == ("file", 0o644, b"inner\n")
    assert "vendor/pkg" in stats.files_modified


def test_from_is_relative_to_the_rule_file(tmp_path, monkeypatch):
    tree, rules_dir = _setup(tmp_path)
    elsewhere = tmp_path / "elsewhere"
    elsewhere.mkdir()
    monkeypatch.chdir(elsewhere)

    stats, _ = transform_project(_rules(rules_dir, tree, {
        "add_files": [{"from": "files/x", "to": "src/x"}],
    }))

    assert stats.errors == []
    assert (tree / "src/x").read_text() == "new file\n"


def test_existing_target_is_an_error(tmp_path):
    cases = {
        "existing file": ("keep.txt", "files/x"),
        "existing folder": ("vendor", "files/pkg"),
        "dangling symlink": ("dangling", "files/x"),
    }
    for label, (to, source) in cases.items():
        tmp = tmp_path / label.replace(" ", "-")
        tmp.mkdir()
        tree, rules_dir = _setup(tmp)
        _write(str(tree), "vendor/a.txt", "old\n")
        os.symlink("nowhere", tree / "dangling")
        before = _snapshot(tree)
        rules = _rules(rules_dir, tree, {
            "add_files": [{"from": source, "to": to}],
        })

        stats, _ = transform_project(rules)

        assert len(stats.errors) == 1, label
        assert to in stats.errors[0].message or to in stats.errors[0].file, label
        assert _snapshot(tree) == before, label

    # The CLI reports the error, names the path, and exits with 2.
    tree, rules_dir = _setup(tmp_path / "cli")
    before = _snapshot(tree)
    result = CliRunner().invoke(main, ["transform", _rules(rules_dir, tree, {
        "add_files": [{"from": "files/x", "to": "keep.txt"}],
    })])
    assert result.exit_code == 2, result.output
    assert "keep.txt" in result.output
    assert _snapshot(tree) == before


def test_target_outside_tree_is_an_error(tmp_path):
    tree, rules_dir = _setup(tmp_path)
    outside = tmp_path / "outside"
    outside.mkdir()
    os.symlink(outside, tree / "outlink")
    before = _snapshot(tree)
    outside_before = _snapshot(outside)

    for to in (
        "../escape.txt",
        str(tmp_path / "abs-target.txt"),
        "outlink/x.txt",
        "outlink/new/deep/x.txt",
    ):
        stats, _ = transform_project(_rules(rules_dir, tree, {
            "add_files": [{"from": "files/x", "to": to}],
        }))
        assert len(stats.errors) == 1, to
        assert _snapshot(tree) == before, to
        assert _snapshot(outside) == outside_before, to

    assert not (tmp_path / "escape.txt").exists()
    assert not (tmp_path / "abs-target.txt").exists()


def test_missing_source_is_an_error(tmp_path):
    tree, rules_dir = _setup(tmp_path)
    os.symlink("x", rules_dir / "files" / "link-to-x")
    os.symlink("../x", rules_dir / "files" / "pkg" / "inner-link")
    before = _snapshot(tree)

    bad_entries = [
        {"from": "files/nope", "to": "src/nope"},
        {"from": "files/link-to-x", "to": "src/linked"},
        {"from": "files/pkg", "to": "src/pkg"},  # contains a symlink
        {"to": "src/no-from"},
        {"from": "files/x"},
        {"from": "", "to": "src/empty-from"},
        {"from": "files/x", "to": ""},
    ]
    for entry in bad_entries:
        stats, _ = transform_project(_rules(rules_dir, tree, {
            "add_files": [entry],
        }))
        assert len(stats.errors) == 1, entry
        assert _snapshot(tree) == before, entry


def test_dry_run_adds_nothing(tmp_path):
    tree, rules_dir = _setup(tmp_path)
    before = _snapshot(tree)

    stats, _ = transform_project(_rules(rules_dir, tree, {
        "add_files": [
            {"from": "files/x", "to": "src/x"},
            {"from": "files/pkg", "to": "vendor/pkg"},
        ],
    }), dry_run=True)
    assert stats.errors == []
    assert _snapshot(tree) == before

    # A dry run still reports an error, and still writes nothing.
    stats, _ = transform_project(_rules(rules_dir, tree, {
        "add_files": [{"from": "files/x", "to": "keep.txt"}],
    }), dry_run=True)
    assert len(stats.errors) == 1
    assert _snapshot(tree) == before


def test_exclude_skips_names(tmp_path):
    tree, rules_dir = _setup(tmp_path)

    stats, _ = transform_project(_rules(rules_dir, tree, {
        "add_files": [{
            "from": "files/pkg",
            "to": "vendor/pkg",
            "exclude": ["skip.txt", "cache"],
        }],
    }))

    assert stats.errors == []
    assert os.path.isfile(tree / "vendor/pkg/a.txt")
    assert os.path.isfile(tree / "vendor/pkg/sub/inner.txt")
    # Names are skipped at any depth, and an excluded folder is not created.
    assert not os.path.exists(tree / "vendor/pkg/skip.txt")
    assert not os.path.exists(tree / "vendor/pkg/sub/skip.txt")
    assert not os.path.exists(tree / "vendor/pkg/sub/cache")


def test_undone_on_later_error(tmp_path):
    tree, rules_dir = _setup(tmp_path)
    _write(str(tree), "keep_dir/old.txt", "old\n")
    good = {
        "add_files": [
            # A new file with new parent folders.
            {"from": "files/x", "to": "new/deep/x"},
            # A new folder inside a folder that already exists.
            {"from": "files/pkg", "to": "keep_dir/pkg"},
            # A single new file in a folder that already exists.
            {"from": "files/x", "to": "keep_dir/x"},
        ],
    }
    changes = _changes_by(tmp_path, rules_dir, tree, good)
    assert {"new/deep/x", "keep_dir/pkg/a.txt", "keep_dir/x"} <= changes
    before = _snapshot(tree)

    bad = {
        **good,
        "text_replacements": [MISSING_PATTERN],
        # Postconditions must be skipped: this one would leave a mark.
        "postconditions": {"build_command": "touch postcondition-ran"},
    }
    stats, _ = transform_project(_rules(rules_dir, tree, bad))

    assert len(stats.errors) == 1
    assert _snapshot(tree) == before
    assert os.path.isdir(tree / "keep_dir")
    assert not os.path.exists(tree / "new")
    assert not os.path.exists(tree / "postcondition-ran")
