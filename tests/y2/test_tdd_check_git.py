"""Run the red and green commit check on small git repositories."""

import shlex
import subprocess
import sys

import pytest

from tools.y2 import tdd_check
from tools.y2.tdd_check import CheckError, Task, check

TEST_COMMAND = f"{shlex.quote(sys.executable)} -m pytest -q -p no:cacheprovider tests"

STUB = "def double(x):\n    raise NotImplementedError\n\n\ndef name():\n    return 'x'\n"
WORKING = "def double(x):\n    return 2 * x\n\n\ndef name():\n    return 'x'\n"
TESTS = """\
from code import double, name


def test_double():
    assert double(2) == 4


def test_name_guard():
    assert name() == 'x'
"""
SKIPPABLE_TESTS = """\
import pytest

import code


@pytest.mark.skipif(getattr(code, "LATER", False), reason="later")
def test_double():
    assert code.double(2) == 4


def test_name_guard():
    assert code.name() == 'x'
"""
RUNBOOK = f"""\
# Part 3: Tasks

### T1 Double
- Kind: code
- Who: sonnet
- Needs: none
- Files: `code.py`, `tests/test_code.py`
- Red: a test
- Fails with: `NotImplementedError`
- Green: the code
- Test: `{TEST_COMMAND}`
"""
RED = {"code.py": STUB, "tests/test_code.py": TESTS}
GREEN = {"code.py": WORKING}


class Repo:
    def __init__(self, tmp_path):
        self.path = tmp_path / "repo"
        self.work = tmp_path / "work"
        self.path.mkdir()
        self.git("init", "-q", "-b", "base")
        for key, value in [
            ("user.name", "t"),
            ("user.email", "t@example.invalid"),
            ("commit.gpgsign", "false"),
            ("core.hooksPath", "/dev/null"),
        ]:
            self.git("config", key, value)
        self.commit(
            "start",
            {".gitignore": "__pycache__/\n", "y2linux_runbook.md": RUNBOOK},
        )
        self.git("checkout", "-q", "-b", "y2/T1")

    def git(self, *args):
        done = subprocess.run(
            ["git", *args], cwd=self.path, check=True, capture_output=True, text=True
        )
        return done.stdout

    def write(self, files):
        for name, text in files.items():
            path = self.path / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text)

    def commit(self, message, files):
        self.write(files)
        self.git("add", *files)
        self.git("commit", "-q", "--allow-empty", "-m", message)

    def pair(self, red=RED, green=GREEN):
        self.commit("red: T1 double", red)
        self.commit("green: T1 double", green)

    def check(self, task=None, **options):
        task = task or make_task()
        return check(self.path, "base", task, work=self.work, **options)


def make_task(kind="code", files=("code.py", "tests/test_code.py"), test=TEST_COMMAND):
    return Task(
        id="T1", title="Double", kind=kind, who="sonnet", needs=[],
        files=list(files), red="", fails_with="", green="", do="", test=test,
    )


@pytest.fixture
def repo(tmp_path):
    return Repo(tmp_path)


def test_good_pair_passes(repo):
    repo.pair()

    repo.check()

    assert len(repo.git("worktree", "list").splitlines()) == 1


def test_one_commit_is_refused(repo):
    repo.commit("red: T1 double", RED)

    with pytest.raises(CheckError, match="2 commits, found 1"):
        repo.check()


def test_three_commits_are_refused(repo):
    repo.pair()
    repo.commit("green: T1 more", {})

    with pytest.raises(CheckError, match="2 commits, found 3"):
        repo.check()


def test_first_message_must_start_with_red(repo):
    repo.commit("tests: T1 double", RED)
    repo.commit("green: T1 double", GREEN)

    with pytest.raises(CheckError, match="does not start with 'red:'"):
        repo.check()


def test_second_message_must_start_with_green(repo):
    repo.commit("red: T1 double", RED)
    repo.commit("fix: T1 double", GREEN)

    with pytest.raises(CheckError, match="does not start with 'green:'"):
        repo.check()


def test_red_that_passes_is_refused(repo):
    repo.pair(red={"code.py": WORKING, "tests/test_code.py": TESTS}, green={})

    with pytest.raises(CheckError, match="red commit passes"):
        repo.check()


def test_red_with_an_import_error_is_refused(repo):
    tests = "import nothing_here\n\n\ndef test_double():\n    pass\n"
    repo.pair(red={"tests/test_code.py": tests}, green={"nothing_here.py": ""})

    with pytest.raises(CheckError, match="not a valid red"):
        repo.check(make_task(files=["nothing_here.py", "tests/test_code.py"]))


def test_red_with_a_compile_error_is_refused(repo):
    repo.pair(red={"code.py": "def double(x:\n", "tests/test_code.py": TESTS})

    with pytest.raises(CheckError, match="not a valid red"):
        repo.check()


def test_red_with_no_tests_is_refused(repo):
    repo.pair(red={"code.py": STUB, "tests/test_code.py": "# nothing\n"})

    with pytest.raises(CheckError, match="not a valid red"):
        repo.check()


def test_green_that_fails_is_refused(repo):
    repo.pair(green={"code.py": STUB + "# still a stub\n"})

    with pytest.raises(CheckError, match="Test fails at the green commit"):
        repo.check()


def test_green_that_skips_the_test_is_refused(repo):
    repo.pair(
        red={"code.py": STUB, "tests/test_code.py": SKIPPABLE_TESTS},
        green={"code.py": STUB + "\n\nLATER = True\n"},
    )

    with pytest.raises(CheckError, match="not passed at green.*test_double"):
        repo.check()


def test_green_that_runs_no_tests_is_refused(repo):
    task = make_task(
        files=["code.py", "tests/test_code.py", "done"],
        test=f"test -e done || {TEST_COMMAND}",
    )
    repo.pair(green={"done": ""})

    with pytest.raises(CheckError, match="not passed at green.*test_double"):
        repo.check(task)


def test_a_result_line_cut_in_two_is_shown(repo):
    task = make_task(
        files=["code.py", "tests/test_code.py", "done"],
        test=f"if test -e done; then printf 'test_double ... noise\\nok\\n'; else {TEST_COMMAND}; fi",
    )
    repo.pair(green={"done": ""})

    with pytest.raises(CheckError, match=r"(?s)not passed at green.*\ntest_double \.\.\. noise\nok"):
        repo.check(task)


def test_green_that_skips_an_already_passing_test_is_refused(repo):
    tests = SKIPPABLE_TESTS.replace(
        '''@pytest.mark.skipif(getattr(code, "LATER", False), reason="later")
def test_double():
    assert code.double(2) == 4


def test_name_guard():''',
        '''def test_double():
    assert code.double(2) == 4


@pytest.mark.skipif(getattr(code, "LATER", False), reason="later")
def test_name_guard():''',
    )
    repo.pair(
        red={"code.py": STUB, "tests/test_code.py": tests},
        green={"code.py": WORKING + "\n\nLATER = True\n"},
    )

    with pytest.raises(CheckError, match="not passed at green.*test_name_guard"):
        repo.check()


def test_command_line_reports_ok_and_refused(repo, monkeypatch, capsys):
    repo.pair()
    repo.git("branch", "y2_initial", "base")
    monkeypatch.chdir(repo.path)
    monkeypatch.setattr(tdd_check, "WORK", repo.work)

    assert tdd_check.main(["T1"]) == 0
    assert "OK T1" in capsys.readouterr().out

    assert tdd_check.main(["T1", "--base", "HEAD"]) == 1
    assert "REFUSED T1: kind code needs 2 commits" in capsys.readouterr().out


def test_green_that_edits_a_test_file_is_refused(repo):
    repo.pair(green={"code.py": WORKING, "tests/test_code.py": TESTS + "# edit\n"})

    with pytest.raises(CheckError, match="test file.*tests/test_code.py"):
        repo.check()


def test_file_outside_the_list_is_refused(repo):
    repo.pair(green={"code.py": WORKING, "other.py": ""})

    with pytest.raises(CheckError, match="outside Files.*other.py"):
        repo.check()


def test_dirty_worktree_is_refused(repo):
    repo.pair()
    repo.write({"stray.txt": "left over\n"})

    with pytest.raises(CheckError, match="dirty.*stray.txt"):
        repo.check()


def test_tests_passing_at_red_are_listed(repo, capsys):
    repo.pair()

    already = repo.check()

    assert already == ["tests/test_code.py::test_name_guard"]
    assert "test_name_guard" in capsys.readouterr().out


def test_check_task_needs_one_commit(repo):
    task = make_task(kind="check", files=[], test="test -f evidence.md")
    repo.commit("check: T1 evidence", {"evidence.md": "ok\n"})
    repo.check(task)

    repo.commit("check: T1 again", {})
    with pytest.raises(CheckError, match="1 commit, found 2"):
        repo.check(task)


def test_owner_task_runs_only_its_test(repo):
    repo.write({"stray.txt": "left over\n"})

    repo.check(make_task(kind="owner", files=[], test="true"))

    with pytest.raises(CheckError, match="Test fails"):
        repo.check(make_task(kind="owner", files=[], test="false"))


def test_another_user_can_reach_a_file_in_the_temporary_folder(repo):
    """Tests start apps as user 990, who may pass but not list or write."""
    repo.check(make_task(kind="owner", files=[], test='test "$(stat -c %a "$TMPDIR")" = 711'))


def test_files_may_be_globs(repo):
    repo.pair()

    repo.check(make_task(files=["*.py", "tests/*.py"]))

    with pytest.raises(CheckError, match="outside Files.*tests/test_code.py"):
        repo.check(make_task(files=["*.py"]))


def test_time_limit_is_enforced(repo):
    task = make_task(kind="check", files=[], test="sleep 30")
    repo.commit("check: T1 slow", {})

    with pytest.raises(CheckError, match="time limit"):
        repo.check(task, timeout=0.5)
