"""`mogrix y2 reborn`: the pinned upstream commit, our rules, one commit."""

import json
import os
import subprocess

import pytest
import yaml
from click.testing import CliRunner

from mogrix.y2 import cli

# 2000-01-01, long before any run of these tests.
OLD = 946_684_800

FILES = {
    ".gitignore": "/target/\n*.tmp\n",
    "Cargo.toml": "[workspace]\n",
    "src/main.rs": 'fn main() { println!("upstream"); }\n',
    "src/other.rs": "pub fn other() {}\n",
    # Tracked upstream although .gitignore names it.
    "src/kept.tmp": "kept\n",
}


def replace(match, to, file="src/main.rs"):
    return {"file": file, "match": match, "replace": to, "expected_count": 1}


RULE = replace('"upstream"', '"ours"')


def git(repository, *args):
    env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
    env.update(
        GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1",
        GIT_AUTHOR_NAME="up", GIT_AUTHOR_EMAIL="up@example.invalid",
        GIT_COMMITTER_NAME="up", GIT_COMMITTER_EMAIL="up@example.invalid",
    )
    return subprocess.run(
        ["git", "-C", str(repository), *args],
        env=env, check=True, capture_output=True, text=True,
    ).stdout.strip()


def write(folder, files):
    for name, content in files.items():
        (folder / name).parent.mkdir(parents=True, exist_ok=True)
        (folder / name).write_text(content)


def read(folder):
    """Every file outside .git, with its content."""
    return {
        path.relative_to(folder).as_posix(): path.read_text()
        for path in folder.rglob("*")
        if path.is_file() and ".git" not in path.relative_to(folder).parts
    }


class Fake:
    """A tiny upstream, a rules folder, and places for the results."""

    def __init__(self, root):
        self.source = root / "upstream"
        self.rules = root / "rules"
        self.dest = root / "ours" / "Reborn"
        self.out = root / "out"
        write(self.source, FILES)
        git(self.source, "init", "-q")
        git(self.source, "add", "-A", "-f")
        git(self.source, "commit", "-q", "-m", "one")
        self.commit = git(self.source, "rev-parse", "HEAD")
        self.pin(self.commit)
        self.transform(text_replacements=[RULE])

    def pin(self, commit):
        write(self.rules, {"pin.yaml": yaml.safe_dump({"commit": commit})})

    def transform(self, **rules):
        text = yaml.safe_dump({"project": "reborn", **rules})
        write(self.rules, {"transform.yaml": text})

    def run(self, dest=None):
        result = CliRunner().invoke(cli.y2, [
            "reborn", "--source", str(self.source),
            "--dest", str(dest or self.dest),
            "--rules", str(self.rules), "--out", str(self.out),
        ])
        if isinstance(result.exception, NotImplementedError):
            raise result.exception
        return result

    def ok(self, dest=None):
        result = self.run(dest)
        assert result.exit_code == 0, result.output
        return result

    def report(self):
        return json.loads((self.out / "reborn-report.json").read_text())


@pytest.fixture
def fake(tmp_path):
    return Fake(tmp_path)


def test_exports_the_pinned_commit_only(fake):
    write(fake.source, {"src/other.rs": "later\n", "later.rs": "later\n"})
    git(fake.source, "add", "-A")
    git(fake.source, "commit", "-q", "-m", "two")
    write(fake.source, {"Cargo.toml": "edited\n", "untracked.rs": "new\n"})
    before = (read(fake.source), git(fake.source, "status", "--porcelain"))

    fake.ok()

    expected = FILES | {"src/main.rs": 'fn main() { println!("ours"); }\n'}
    assert read(fake.dest) == expected
    assert (read(fake.source), git(fake.source, "status", "--porcelain")) == before


def test_wrong_commit_is_refused(fake):
    tree = git(fake.source, "rev-parse", "HEAD^{tree}")
    for pin in ("0" * 40, fake.commit[:12], "HEAD", tree, 7, None):
        fake.pin(pin)
        result = fake.run()
        assert result.exit_code == 1, (pin, result.output)
        assert "commit" in result.output, (pin, result.output)
        assert not fake.dest.exists(), pin

    (fake.rules / "pin.yaml").unlink()
    result = fake.run()
    assert result.exit_code == 1
    assert "pin.yaml" in result.output


def test_result_is_a_clean_git_repository(fake, monkeypatch):
    # A rule adds a file that .gitignore names; it must be committed too.
    write(fake.rules, {"files/added.tmp": "added\n"})
    fake.transform(
        add_files=[{"from": "files/added.tmp", "to": "src/added.tmp"}],
        text_replacements=[RULE],
    )
    monkeypatch.setenv("GIT_AUTHOR_NAME", "somebody")

    fake.ok()

    assert (fake.dest / ".git").is_dir()
    assert git(
        fake.dest, "status", "--porcelain", "--untracked-files=all", "--ignored"
    ) == ""
    assert "src/added.tmp" in git(fake.dest, "ls-files").splitlines()
    assert git(fake.dest, "log", "--format=%an %ae %cn %at %ct") == (
        f"mogrix mogrix@localhost mogrix {OLD} {OLD}"
    )


def test_two_runs_have_the_same_tree_hash(fake, tmp_path):
    other = tmp_path / "second"
    fake.ok()
    fake.ok(other)
    head = git(fake.dest, "rev-parse", "HEAD")
    assert git(other, "rev-parse", "HEAD^{tree}") == git(
        fake.dest, "rev-parse", "HEAD^{tree}"
    )
    assert git(other, "rev-parse", "HEAD") == head

    fake.ok()  # again into the same place: nothing to commit
    assert git(fake.dest, "rev-parse", "HEAD") == head


def test_failed_rule_leaves_no_tree(fake):
    bad = replace("not there", "x", file="src/other.rs")
    fake.transform(text_replacements=[RULE, bad])
    result = fake.run()
    assert result.exit_code == 1
    assert "src/other.rs" in result.output
    assert not fake.dest.exists()
    assert os.listdir(fake.out) == ["reborn-report.json"]

    fake.transform(postconditions={"absent_strings": ["upstream"]})
    result = fake.run()
    assert result.exit_code == 1
    assert "upstream" in result.output
    assert not fake.dest.exists()

    # A tree from an earlier good run stays as it was.
    fake.transform(text_replacements=[RULE])
    fake.ok()
    before = (read(fake.dest), git(fake.dest, "rev-parse", "HEAD"))
    fake.transform(text_replacements=[replace('"upstream"', '"new"'), bad])
    assert fake.run().exit_code == 1
    assert (read(fake.dest), git(fake.dest, "rev-parse", "HEAD")) == before


def test_report_and_diff_are_saved(fake):
    fake.ok()
    report = fake.report()
    assert report["commit"] == fake.commit
    assert report["tree"] == git(fake.dest, "rev-parse", "HEAD^{tree}")
    assert report["errors"] == []
    assert report["rules"] == [{
        "phase": "text_replacements", "file": "src/main.rs",
        "expected": 1, "found": 1,
    }]
    diff = (fake.out / "reborn.diff").read_text()
    assert '-fn main() { println!("upstream"); }' in diff
    assert '+fn main() { println!("ours"); }' in diff
    assert "other.rs" not in diff
    assert sorted(os.listdir(fake.out)) == ["reborn-report.json", "reborn.diff"]

    # A failed run says why, and leaves no diff from the run before.
    fake.transform(text_replacements=[replace("not there", "x")])
    assert fake.run().exit_code == 1
    report = fake.report()
    assert report["tree"] is None
    assert "not there" in report["errors"][0]
    assert report["rules"][0]["found"] == 0
    assert not (fake.out / "reborn.diff").exists()


def test_only_changed_files_get_a_new_date(fake):
    fake.ok()
    # What a Cargo build leaves in the tree.
    write(fake.dest, {"target/built.o": "object\n"})
    for name in read(fake.dest):
        os.utime(fake.dest / name, (OLD, OLD))

    fake.transform(
        delete_files=["src/other.rs"],
        text_replacements=[replace('"upstream"', '"new"')],
    )
    fake.ok()

    dates = {name: (fake.dest / name).stat().st_mtime for name in read(fake.dest)}
    assert dates.pop("src/main.rs") > OLD
    assert set(dates.values()) == {OLD}
    assert "src/other.rs" not in dates
    assert "target/built.o" in dates
    assert "target/built.o" not in git(fake.dest, "ls-files")
    assert git(fake.dest, "status", "--porcelain") == ""


def test_a_folder_that_is_not_ours_is_refused(fake, tmp_path):
    plain = tmp_path / "plain"
    write(plain, {"notes.txt": "keep\n"})
    theirs = tmp_path / "theirs"
    write(theirs, {"notes.txt": "keep\n"})
    git(theirs, "init", "-q")
    git(theirs, "add", "-A")
    git(theirs, "commit", "-q", "-m", "somebody's work")
    for folder in (plain, theirs):
        before = read(folder)
        result = fake.run(folder)
        assert result.exit_code == 1, folder
        assert str(folder) in result.output
        assert read(folder) == before
    assert not (plain / ".git").exists()

    empty = tmp_path / "empty"
    empty.mkdir()
    fake.ok(empty)
