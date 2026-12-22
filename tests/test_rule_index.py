"""Tests for the rule indexer (mogrix sync-rules).

The load-bearing guarantee: the summary published to the knowledge store
carries structure and prose, never the embedded shell/sed/C bodies. Rule YAML
is hard enough to maintain in one place; a verbatim second copy in a database
would rot. These tests exist so a future change to the summariser cannot
quietly start copying code.
"""

from pathlib import Path

import pytest

from mogrix.rule_index import (
    EXCLUDED_DIRS,
    build_payloads,
    comment_lines,
    iter_rule_files,
    summarize_yaml,
)

REPO_ROOT = Path(__file__).parent.parent
RULES_DIR = REPO_ROOT / "rules"

# Markers that mean an executable body was copied verbatim.
CODE_MARKERS = ("sed -i", "<<EOF", "$(", "&&", "|| true", "`")


def _yaml_payloads():
    payloads, _ = build_payloads(RULES_DIR, REPO_ROOT)
    return [p for p in payloads if p["file_path"].endswith(".yaml")]


@pytest.mark.skipif(not RULES_DIR.is_dir(), reason="rules/ not present")
def test_no_code_bodies_in_yaml_summaries():
    """No shell/code markers outside the Notes block.

    File comments are prose we deliberately keep, and they legitimately discuss
    sed and shell ("two separate sed commands"), so the Notes block is exempt.
    Everything after it is generated structure and must stay code-free.
    """
    offenders = []
    for item in _yaml_payloads():
        body = item["content"].split("Package metadata:")[-1]
        for marker in CODE_MARKERS:
            if marker in body:
                offenders.append((item["title"], marker))
    assert not offenders, f"code bodies leaked into summaries: {offenders[:5]}"


@pytest.mark.skipif(not RULES_DIR.is_dir(), reason="rules/ not present")
def test_candidates_are_not_indexed():
    """rules/candidates/ holds inactive drafts whose stems collide with real
    packages. Because add_rule upserts on a GLOBAL title, indexing them would
    overwrite live package entries with unreviewed drafts."""
    assert "candidates" in EXCLUDED_DIRS
    indexed = [str(p) for p, _ in iter_rule_files(RULES_DIR)]
    assert not [p for p in indexed if "/candidates/" in p]

    # And the exclusion is load-bearing: the collision is real, not theoretical.
    cand = {p.stem for p in (RULES_DIR / "candidates").glob("*.yaml")}
    pkgs = {p.stem for p in (RULES_DIR / "packages").glob("*.yaml")}
    if cand:
        assert cand & pkgs, "expected candidate/package stem collisions"


@pytest.mark.skipif(not RULES_DIR.is_dir(), reason="rules/ not present")
def test_every_payload_has_content_and_title():
    """add_rule refuses a file_path with empty content (mcm-engine #233), so a
    payload without content would be silently dropped by the server."""
    for item in build_payloads(RULES_DIR, REPO_ROOT)[0]:
        assert item["title"].strip(), item["file_path"]
        assert item["content"].strip(), item["file_path"]
        assert item["keywords"].strip(), item["file_path"]


def test_title_format_matches_legacy(tmp_path):
    """Titles must keep the retired plugin's '<pkg> package rules' shape.

    add_rule upserts on title, so a changed format would create a second row
    beside each of the 335 rows imported from the old SQLite store instead of
    revising them.
    """
    f = tmp_path / "foo.yaml"
    f.write_text("package: foo\nrules:\n  drop_requires:\n    - bar\n")
    out = summarize_yaml(f, "rules/packages/foo.yaml")
    assert out["title"] == "foo package rules"
    assert out["category"] == "packages"
    assert out["file_path"] == "rules/packages/foo.yaml"


def test_falls_back_to_stem_when_package_key_absent(tmp_path):
    f = tmp_path / "generic.yaml"
    f.write_text("rules:\n  export_vars:\n    CC: irix-cc\n")
    out = summarize_yaml(f, "rules/generic.yaml")
    assert out["title"] == "generic package rules"


def test_code_keys_are_summarized_not_copied(tmp_path):
    f = tmp_path / "p.yaml"
    f.write_text(
        "package: p\n"
        "rules:\n"
        "  prep_commands:\n"
        "    - sed -i 's/a/b/' Makefile && echo done\n"
        "  spec_replacements:\n"
        "    - pattern: '%configure --with-foo'\n"
        "      replacement: 'sed -i \"s@x@y@\" cfg && make'\n"
    )
    out = summarize_yaml(f, "rules/packages/p.yaml")
    content = out["content"]
    # The bodies must not appear.
    assert "sed -i" not in content
    assert "echo done" not in content
    assert "s@x@y@" not in content
    # The shape must appear, and the spec macro survives as an identifier.
    assert "prep_commands" in content
    assert "bodies not indexed" in content
    assert "%configure" in content


def test_name_lists_are_carried_for_search(tmp_path):
    """Identifier lists are the searchable payload — they must survive."""
    f = tmp_path / "q.yaml"
    f.write_text(
        "package: q\n"
        "rules:\n"
        "  inject_compat_functions:\n"
        "    - strlcpy\n"
        "    - pselect\n"
        "  drop_buildrequires:\n"
        "    - systemd-devel\n"
    )
    out = summarize_yaml(f, "rules/packages/q.yaml")
    assert "strlcpy" in out["content"] and "pselect" in out["content"]
    assert "systemd-devel" in out["content"]
    # and they become keywords
    assert "strlcpy" in out["keywords"]


def test_comments_are_preserved_and_deduped(tmp_path):
    f = tmp_path / "r.yaml"
    f.write_text(
        "# SKIP: build hangs\n"
        "# SKIP: build hangs\n"
        "# leaf package, nothing depends on it\n"
        "package: r\n"
        "skip: true\n"
    )
    out = summarize_yaml(f, "rules/packages/r.yaml")
    assert "SKIP: build hangs" in out["content"]
    assert "leaf package" in out["content"]
    # deduplicated
    assert out["content"].count("SKIP: build hangs") == 1


def test_comment_lines_skips_inline_comments():
    raw = "package: x\n  - foo  # trailing note\n# standalone note\n"
    assert comment_lines(raw) == ["standalone note"]


def test_markdown_rules_are_carried_whole(tmp_path):
    from mogrix.rule_index import summarize_md

    f = tmp_path / "m.md"
    f.write_text("# How To Thing\n\n**Keywords:** alpha, beta\n\nBody text here.\n")
    out = summarize_md(f, "rules/methods/m.md")
    assert out["title"] == "How To Thing"
    assert out["keywords"] == "alpha, beta"
    assert "Body text here." in out["content"]
