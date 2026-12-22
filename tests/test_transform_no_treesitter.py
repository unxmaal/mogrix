"""A missing tree-sitter library must stop the run: exit 2, and say why.

The engine is imported inside transform_project, so patching the
module attribute is enough to simulate tree-sitter being absent.
"""

from __future__ import annotations

from unittest import mock

import yaml
from click.testing import CliRunner

from mogrix.cli import main

MISSING = "tree-sitter-rust is not installed"


def test_ast_rules_without_treesitter_exit_2(tmp_path):
    tree = tmp_path / "tree"
    (tree / "src").mkdir(parents=True)
    (tree / "src" / "lib.rs").write_text("fn old_name() {}\n")
    rules = {
        "project": "t",
        "source_dir": str(tree),
        "ast_transforms": [
            {"file": "src/lib.rs", "query": "(identifier) @n",
             "action": "replace", "replacement": "new_name"},
        ],
    }
    rules_path = tmp_path / "rules.yaml"
    rules_path.write_text(yaml.safe_dump(rules))

    with mock.patch(
        "mogrix.ast_transforms.ASTTransformEngine",
        side_effect=RuntimeError(MISSING),
    ):
        result = CliRunner().invoke(main, ["transform", str(rules_path)])

    assert result.exit_code == 2, result.output
    assert MISSING in result.output
