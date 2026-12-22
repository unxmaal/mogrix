import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

from tools.y2 import load_br

# A fake br: logs every call as one JSON line, and keeps issues and
# dependencies in a state file. FAKE_BR_FAIL_WHEN makes any call whose
# arguments contain that text fail, the way a real br error looks.
FAKE_BR = r"""#!PYTHON
import json, os, sys
from pathlib import Path

args = sys.argv[1:]
state_path = Path(os.environ["FAKE_BR_STATE"])
log_path = Path(os.environ["FAKE_BR_LOG"])
if state_path.exists():
    state = json.loads(state_path.read_text())
else:
    state = {"next": 1, "issues": {}, "deps": []}

entry = {"argv": args, "cwd": os.getcwd()}
if "--description-file" in args:
    path = args[args.index("--description-file") + 1]
    entry["description"] = Path(path).read_text()
with log_path.open("a") as log:
    log.write(json.dumps(entry) + "\n")


def save():
    state_path.write_text(json.dumps(state))


def fail(code, message, status=3):
    print(json.dumps({"error": {"code": code, "message": message}}))
    sys.exit(status)


if args[:1] == ["where"]:
    if not Path(".beads").is_dir():
        print("Error: Beads not initialized: run 'br init' first", file=sys.stderr)
        sys.exit(2)
    print(os.getcwd() + "/.beads")
    sys.exit(0)

wanted = os.environ.get("FAKE_BR_FAIL_WHEN")
if wanted and wanted in " ".join(args):
    fail("INJECTED", os.environ.get("FAKE_BR_FAIL_MESSAGE", "injected failure"))

positional = [a for a in args[2:] if not a.startswith("--")]

if args[:1] == ["create"]:
    title = args[-1]
    issue_id = "y2-%03d" % state["next"]
    state["next"] += 1
    labels = args[args.index("--labels") + 1].split(",") if "--labels" in args else []
    state["issues"][issue_id] = {
        "id": issue_id,
        "title": title,
        "labels": labels,
        "type": args[args.index("--type") + 1],
        "priority": args[args.index("--priority") + 1],
        "description": entry.get("description", ""),
    }
    save()
    print(json.dumps({"id": issue_id, "title": title}))
    sys.exit(0)

if args[:2] == ["dep", "add"]:
    waiting, needed = positional
    for issue in (waiting, needed):
        if issue not in state["issues"]:
            fail("ISSUE_NOT_FOUND", "Issue not found: " + issue)
    if [waiting, needed] in state["deps"]:
        print(json.dumps({"status": "exists", "action": "already_exists",
                          "issue_id": waiting, "depends_on_id": needed}))
        sys.exit(0)
    state["deps"].append([waiting, needed])
    save()
    print(json.dumps({"status": "ok", "issue_id": waiting,
                      "depends_on_id": needed, "type": "blocks", "action": "added"}))
    sys.exit(0)

if args[:2] == ["dep", "list"]:
    rows = [{"issue_id": w, "depends_on_id": n, "type": "blocks"}
            for w, n in state["deps"] if w == positional[0]]
    print(json.dumps(rows))
    sys.exit(0)

if args[:1] == ["ready"]:
    blocked = {w for w, _ in state["deps"]}
    rows = [{"id": i, "title": v["title"], "status": "open"}
            for i, v in state["issues"].items() if i not in blocked]
    print(json.dumps(rows))
    sys.exit(0)

print("fake br: unknown command " + " ".join(args), file=sys.stderr)
sys.exit(4)
"""

RUNBOOK = """\
# Part 3: Tasks

### B1 Check the thing
- Kind: check
- Who: sonnet
- Needs: A1
- Do: run it and save the output
- Test: `true`

### A1 Make the thing
- Kind: code
- Who: haiku
- Needs: none
- Files: `tools/x.py`, `tests/test_x.py`
- Red: write the failing tests
- Fails with: `NotImplementedError`
- Green: make the tests pass
- Test: `uv run pytest -q`

### C1 Hand over the thing
- Kind: owner
- Who: owner
- Needs: A1, B1
- Do: decide something
- Test: `true`
"""

TITLES = {
    "A1": "A1 Make the thing",
    "B1": "B1 Check the thing",
    "C1": "C1 Hand over the thing",
}


class World:
    """A workspace, a runbook, the fake br on PATH, and its log."""

    def __init__(self, tmp_path, monkeypatch):
        self.root = tmp_path
        self.workspace = tmp_path / "work"
        self.workspace.mkdir()
        (self.workspace / ".beads").mkdir()
        self.runbook = tmp_path / "runbook.md"
        self.runbook.write_text(RUNBOOK)
        self.ids = self.workspace / ".beads" / "y2-ids.json"
        self.log = tmp_path / "br.log"
        self.state = tmp_path / "br-state.json"

        bin_dir = tmp_path / "bin"
        bin_dir.mkdir()
        script = bin_dir / "br"
        script.write_text(FAKE_BR.replace("PYTHON", sys.executable))
        script.chmod(0o755)
        monkeypatch.setenv("PATH", f"{bin_dir}{os.pathsep}{os.environ['PATH']}")
        monkeypatch.setenv("FAKE_BR_LOG", str(self.log))
        monkeypatch.setenv("FAKE_BR_STATE", str(self.state))
        monkeypatch.delenv("FAKE_BR_FAIL_WHEN", raising=False)
        monkeypatch.delenv("FAKE_BR_FAIL_MESSAGE", raising=False)
        monkeypatch.chdir(self.workspace)

    def run(self):
        return load_br.main(["--runbook", str(self.runbook), "--ids", str(self.ids)])

    def calls(self):
        if not self.log.exists():
            return []
        return [json.loads(line) for line in self.log.read_text().splitlines()]

    def creates(self):
        return [c for c in self.calls() if c["argv"][:1] == ["create"]]

    def dep_adds(self):
        return [c for c in self.calls() if c["argv"][:2] == ["dep", "add"]]

    def mutations(self):
        return [c for c in self.calls()
                if c["argv"][:1] == ["create"] or c["argv"][:2] == ["dep", "add"]]

    def stored_ids(self):
        return json.loads(self.ids.read_text()) if self.ids.exists() else {}

    def edges(self):
        if not self.state.exists():
            return []
        return json.loads(self.state.read_text())["deps"]


@pytest.fixture
def world(tmp_path, monkeypatch):
    return World(tmp_path, monkeypatch)


def test_creates_one_issue_per_task(world):
    assert world.run() == 0

    creates = world.creates()
    assert len(creates) == 3, creates
    # Dependency order: A1 is needed by both others, so it comes first.
    assert [c["argv"][-1] for c in creates] == [TITLES["A1"], TITLES["B1"], TITLES["C1"]]
    for c in creates:
        argv = c["argv"]
        assert argv[argv.index("--type") + 1] == "task"
        assert argv[argv.index("--priority") + 1] == "2"
    assert creates[0]["argv"][creates[0]["argv"].index("--labels") + 1] == "lane-a,code"
    assert creates[1]["argv"][creates[1]["argv"].index("--labels") + 1] == "lane-b,check"
    assert world.stored_ids() == {
        "A1": "y2-001",
        "B1": "y2-002",
        "C1": "y2-003",
    }


def test_dependency_argument_order(world):
    assert world.run() == 0

    ids = world.stored_ids()
    assert set(ids) == {"A1", "B1", "C1"}
    pairs = [(d["argv"][3], d["argv"][4]) for d in world.dep_adds()]
    # The waiting task comes first, then the task it needs.
    assert sorted(pairs) == sorted([
        (ids["B1"], ids["A1"]),
        (ids["C1"], ids["A1"]),
        (ids["C1"], ids["B1"]),
    ])


def test_running_twice_adds_nothing(world):
    assert world.run() == 0
    before = world.mutations()
    assert len(before) == 6, before  # three creates and three dependencies
    ids_before = world.ids.read_text()

    assert world.run() == 0
    assert world.mutations() == before
    assert world.ids.read_text() == ids_before


def test_description_uses_a_file(world):
    assert world.run() == 0

    creates = world.creates()
    assert creates, "no create calls were logged"
    for c in creates:
        assert "--description-file" in c["argv"]
        assert not any("Kind:" in arg for arg in c["argv"])
    a1 = creates[0]
    assert a1["argv"][-1] == TITLES["A1"]
    description = a1["description"]
    for text in ("tools/x.py", "write the failing tests", "`NotImplementedError`",
                 "make the tests pass", "uv run pytest -q"):
        assert text in description, text


def test_stopped_run_is_finished_by_the_next(world, monkeypatch, capsys):
    # The ids are predictable: A1 is y2-001, B1 y2-002, C1 y2-003. The first run
    # links C1 to A1 and then fails on C1 to B1.
    monkeypatch.setenv("FAKE_BR_FAIL_WHEN", "y2-003 y2-002")
    assert world.run() == 1
    assert "C1" in capsys.readouterr().err
    assert set(world.stored_ids()) == {"A1", "B1", "C1"}
    assert sorted(world.edges()) == [["y2-002", "y2-001"], ["y2-003", "y2-001"]]

    monkeypatch.delenv("FAKE_BR_FAIL_WHEN")
    creates_before = len(world.creates())
    dep_adds_before = len(world.dep_adds())
    assert world.run() == 0

    assert len(world.creates()) == creates_before  # nothing created twice
    assert len(world.dep_adds()) - dep_adds_before == 1  # only C1 to B1 is missing
    assert sorted(world.edges()) == [
        ["y2-002", "y2-001"], ["y2-003", "y2-001"], ["y2-003", "y2-002"],
    ]


def test_stop_between_two_creates_makes_no_duplicate(world, monkeypatch):
    monkeypatch.setenv("FAKE_BR_FAIL_WHEN", TITLES["B1"])
    assert world.run() == 1
    assert world.stored_ids() == {"A1": "y2-001"}

    monkeypatch.delenv("FAKE_BR_FAIL_WHEN")
    assert world.run() == 0
    issues = json.loads(world.state.read_text())["issues"].values()
    assert sorted(i["title"] for i in issues) == sorted(TITLES.values())


def test_br_failure_names_the_task(world, monkeypatch, capsys):
    monkeypatch.setenv("FAKE_BR_FAIL_WHEN", TITLES["B1"])
    monkeypatch.setenv("FAKE_BR_FAIL_MESSAGE", "database is locked")
    assert world.run() == 1

    err = capsys.readouterr().err
    assert "B1" in err
    assert "database is locked" in err


def test_no_workspace_is_one_clear_line(tmp_path, monkeypatch, capsys):
    empty = tmp_path / "empty"
    empty.mkdir()
    world = World(tmp_path, monkeypatch)
    monkeypatch.chdir(empty)

    assert load_br.main(["--runbook", str(world.runbook),
                         "--ids", str(empty / ".beads" / "y2-ids.json")]) == 1

    err = capsys.readouterr().err
    assert len(err.strip().splitlines()) == 1, err
    assert "br init" in err
    assert not (empty / ".beads").exists()
    assert not any(c["argv"][:1] == ["create"] for c in world.calls())


@pytest.mark.skipif(shutil.which("br") is None, reason="br is not on PATH")
def test_real_br_round_trip(tmp_path, monkeypatch):
    workspace = tmp_path / "ws"
    workspace.mkdir()
    monkeypatch.chdir(workspace)
    subprocess.run(["br", "init", "--prefix", "y2", "--json"],
                   cwd=workspace, check=True, capture_output=True)
    runbook = tmp_path / "runbook.md"
    runbook.write_text(RUNBOOK)
    ids = workspace / ".beads" / "y2-ids.json"

    assert load_br.main(["--runbook", str(runbook), "--ids", str(ids)]) == 0

    stored = json.loads(ids.read_text()) if ids.exists() else {}
    assert set(stored) == {"A1", "B1", "C1"}

    def br(*args):
        done = subprocess.run(["br", *args], cwd=workspace,
                              capture_output=True, text=True, check=True)
        return json.loads(done.stdout)

    issues = br("list", "--json")["issues"]
    assert {i["title"] for i in issues} == set(TITLES.values())

    needs_of_c1 = {d["depends_on_id"] for d in br("dep", "list", "--json", stored["C1"])}
    assert needs_of_c1 == {stored["A1"], stored["B1"]}
    needs_of_b1 = {d["depends_on_id"] for d in br("dep", "list", "--json", stored["B1"])}
    assert needs_of_b1 == {stored["A1"]}

    ready = br("ready", "--json")
    assert [i["id"] for i in ready] == [stored["A1"]]
