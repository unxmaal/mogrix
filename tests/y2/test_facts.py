import subprocess
import sys
from pathlib import Path

import yaml

from tools.y2.check_facts import check_facts

REPO = Path(__file__).resolve().parents[2]
CHECKER = REPO / "tools" / "y2" / "check_facts.py"
REAL_FACTS = REPO / "tools" / "y2" / "facts.yaml"
REAL_SOURCES = Path("/mnt/build/y2/src")

SOURCE = "fn one() {}\nfn two() {}\nfn two() {}\n"


def fake_tree(tmp_path):
    sources = tmp_path / "src"
    (sources / "Y2Reborn" / "app").mkdir(parents=True)
    (sources / "Y2Reborn" / "app" / "main.rs").write_text(SOURCE)
    return sources


def write_facts(tmp_path, *entries, tree="reborn"):
    path = tmp_path / "facts.yaml"
    path.write_text(yaml.safe_dump({tree: [list(e) for e in entries]}))
    return path


def test_present_text_passes(tmp_path):
    facts = write_facts(
        tmp_path,
        ("app/main.rs", "fn one", 1),
        ("app/main.rs", "fn two", 2),
        ("app/main.rs", "fn ", "0+"),
        ("app/main.rs", "fn three", 0),
    )
    assert check_facts(facts, fake_tree(tmp_path)) == []


def test_missing_text_is_named(tmp_path):
    facts = write_facts(
        tmp_path,
        ("app/main.rs", "fn one", 1),
        ("app/main.rs", "fn three", "0+"),
    )
    problems = check_facts(facts, fake_tree(tmp_path))
    assert len(problems) == 1
    assert "reborn" in problems[0]
    assert "app/main.rs" in problems[0]
    assert "fn three" in problems[0]


def test_wrong_count_is_named(tmp_path):
    facts = write_facts(tmp_path, ("app/main.rs", "fn two", 1))
    problems = check_facts(facts, fake_tree(tmp_path))
    assert len(problems) == 1
    assert "fn two" in problems[0]
    assert "expected 1" in problems[0]
    assert "found 2" in problems[0]


def test_missing_file_is_named(tmp_path):
    facts = write_facts(tmp_path, ("app/gone.rs", "fn one", 0))
    problems = check_facts(facts, fake_tree(tmp_path))
    assert len(problems) == 1
    assert "app/gone.rs" in problems[0]
    assert "fn one" in problems[0]


def test_missing_tree_is_an_error_not_a_pass(tmp_path):
    facts = write_facts(tmp_path, ("CMakeLists.txt", "anything", 0), tree="sdl2")
    problems = check_facts(facts, fake_tree(tmp_path))
    assert len(problems) == 1
    assert "sdl2" in problems[0]
    assert "SDL2-2.32.10" in problems[0]


def test_command_line_exit_codes(tmp_path):
    sources = fake_tree(tmp_path)

    def run(facts):
        return subprocess.run(
            [sys.executable, str(CHECKER), "--facts", str(facts), "--src", str(sources)],
            capture_output=True,
            text=True,
        )

    good = run(write_facts(tmp_path, ("app/main.rs", "fn one", 1)))
    assert good.returncode == 0, good.stderr

    bad = run(
        write_facts(
            tmp_path,
            ("app/main.rs", "fn three", 1),
            ("app/main.rs", "fn one", 1),
            ("app/main.rs", "fn four", "0+"),
        )
    )
    assert bad.returncode == 1, bad.stderr
    assert "fn three" in bad.stdout
    assert "fn four" in bad.stdout
    assert "fn one" not in bad.stdout

    empty = tmp_path / "empty.yaml"
    empty.write_text("{}\n")
    assert run(empty).returncode == 1


def test_real_facts_hold():
    assert check_facts(REAL_FACTS, REAL_SOURCES) == []
