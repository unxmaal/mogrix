from pathlib import Path

import pytest

from tools.y2.tdd_check import (
    FAILED_TEST,
    PASSED_TEST,
    RunbookError,
    _names,
    load_tasks,
)

REPO = Path(__file__).resolve().parents[2]

GOOD = """\
# Part 2: Contract

### Z9 Not a task
- Kind: code
- Test: never read

# Part 3: Tasks

### A1 Make the thing
- Kind: code
- Who: haiku
- Needs: none
- Files: `tools/x.py`, `tests/test_x.py`
- Red: write the tests
  with a second line
- Fails with: `NotImplementedError`
- Green: make them pass
- Test: `uv run pytest -q`

### B1 Check the thing
- Kind: check
- Who: sonnet
- Needs: A1
- Do: run it and save the output
- Test: `true`

### C1 Hand over the thing
- Kind: owner
- Who: owner
- Needs: A1, B1
- Do: decide something
- Test: `true`
"""


def write(tmp_path, text):
    path = tmp_path / "runbook.md"
    path.write_text(text)
    return path


def test_parses_every_task(tmp_path):
    tasks = load_tasks(write(tmp_path, GOOD))

    assert set(tasks) == {"A1", "B1", "C1"}
    a1 = tasks["A1"]
    assert a1.id == "A1"
    assert a1.title == "Make the thing"
    assert a1.kind == "code"
    assert a1.who == "haiku"
    assert a1.needs == []
    assert a1.files == ["tools/x.py", "tests/test_x.py"]
    assert a1.red == "write the tests with a second line"
    assert a1.fails_with == "`NotImplementedError`"
    assert a1.green == "make them pass"
    assert a1.test == "uv run pytest -q"
    assert tasks["B1"].needs == ["A1"]
    assert tasks["B1"].do == "run it and save the output"
    assert tasks["C1"].kind == "owner"
    assert tasks["C1"].needs == ["A1", "B1"]


def test_unknown_need_is_an_error(tmp_path):
    text = GOOD.replace("Needs: A1\n", "Needs: Q7\n")
    with pytest.raises(RunbookError, match="B1") as info:
        load_tasks(write(tmp_path, text))
    assert "Q7" in str(info.value)


def test_cycle_is_an_error(tmp_path):
    text = GOOD.replace("Needs: none", "Needs: B1")
    with pytest.raises(RunbookError, match="A1") as info:
        load_tasks(write(tmp_path, text))
    assert "B1" in str(info.value)


def test_missing_field_is_an_error(tmp_path):
    missing = {
        "Kind": ("B1", GOOD.replace("- Kind: check\n", "")),
        "Who": ("B1", GOOD.replace("- Who: sonnet\n", "")),
        "Needs": ("B1", GOOD.replace("- Needs: A1\n", "")),
        "Test": ("B1", GOOD.replace("- Test: `true`\n", "", 1)),
        "Files": ("A1", GOOD.replace("- Files: `tools/x.py`, `tests/test_x.py`\n", "")),
        "Red": ("A1", GOOD.replace("- Red: write the tests\n  with a second line\n", "")),
        "Fails with": ("A1", GOOD.replace("- Fails with: `NotImplementedError`\n", "")),
        "Green": ("A1", GOOD.replace("- Green: make them pass\n", "")),
        "Do": ("B1", GOOD.replace("- Do: run it and save the output\n", "")),
    }
    for field, (task_id, text) in missing.items():
        with pytest.raises(RunbookError, match=task_id) as info:
            load_tasks(write(tmp_path, text))
        assert field in str(info.value), field


def test_unknown_kind_is_an_error(tmp_path):
    text = GOOD.replace("- Kind: check\n", "- Kind: chec\n")
    with pytest.raises(RunbookError, match="B1") as info:
        load_tasks(write(tmp_path, text))
    assert "chec" in str(info.value)


def test_unknown_who_is_an_error(tmp_path):
    text = GOOD.replace("- Who: sonnet\n", "- Who: gpt\n")
    with pytest.raises(RunbookError, match="B1") as info:
        load_tasks(write(tmp_path, text))
    assert "gpt" in str(info.value)


def test_unknown_field_name_is_an_error(tmp_path):
    text = GOOD.replace("- Do: run it and save the output\n",
                        "- Do: run it and save the output\n- Tset: `true`\n")
    with pytest.raises(RunbookError, match="B1") as info:
        load_tasks(write(tmp_path, text))
    assert "Tset" in str(info.value)


def test_same_id_twice_is_an_error(tmp_path):
    text = GOOD + "\n### A1 Again\n- Kind: check\n- Who: haiku\n- Needs: none\n- Do: x\n- Test: `true`\n"
    with pytest.raises(RunbookError, match="A1"):
        load_tasks(write(tmp_path, text))


def test_real_runbook_is_valid():
    tasks = load_tasks(REPO / "y2linux_runbook.md")
    assert "J1" in tasks
    assert tasks["J1"].files == [
        "tools/y2/tdd_check.py",
        "tests/y2/__init__.py",
        "tests/y2/test_tdd_check.py",
    ]


def test_echoed_result_lines_are_counted_once_per_binary():
    # A test that runs itself again prints the inner result when it fails.
    output = """\
     Running tests/a.rs (target/debug/deps/a-1)
test again ... FAILED
test twice ... ok
---- again stdout ----
test again ... FAILED
     Running tests/b.rs (target/debug/deps/b-2)
test twice ... ok
"""
    assert _names(FAILED_TEST, output) == ["again"]
    assert _names(PASSED_TEST, output) == ["twice", "twice"]
