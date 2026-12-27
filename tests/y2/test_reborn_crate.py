"""The host crate is part of our copy of Reborn.

These look at the tree on disk. Make it first: uv run mogrix y2 reborn
"""

import json
import os
import subprocess
import tomllib
from pathlib import Path

import pytest
import yaml

W = Path("/mnt/build/y2")
TREE = W / "ours" / "Y2Reborn"
UPSTREAM = W / "src" / "Y2Reborn"
TARGET = W / "target-reborn"
# Reborn is written for FFmpeg 9; Ubuntu's FFmpeg 6 is not enough.
HOSTLIBS = W / "prefix" / "hostlibs" / "lib"
PIN = Path(__file__).parents[2] / "targets" / "y2" / "reborn" / "pin.yaml"


def need(path: Path, what: str) -> None:
    if not path.exists():
        pytest.fail(f"{path} is missing: {what}", pytrace=False)


@pytest.fixture(scope="module")
def tree():
    need(TREE / "Cargo.toml", "run `uv run mogrix y2 reborn`")
    return TREE


def cargo(tree: Path, *args: str) -> str:
    """Run Reborn's cargo from inside its folder, so it uses the vendored crates."""
    need(HOSTLIBS / "pkgconfig/libavcodec.pc", "build the host FFmpeg (task O4)")
    env = os.environ | {
        "PKG_CONFIG_PATH": str(HOSTLIBS / "pkgconfig"),
        "LD_LIBRARY_PATH": str(HOSTLIBS),
    }
    command = ["nice", "-n", "10", "cargo", "+1.99.0", *args, "--locked", "--offline"]
    done = subprocess.run(command, cwd=tree, env=env, capture_output=True, text=True)
    if done.returncode:
        pytest.fail(
            f"{' '.join(command)}\n{done.stdout[-4000:]}\n{done.stderr[-4000:]}",
            pytrace=False,
        )
    return done.stdout


def test_no_rule_names_reborns_version():
    """Every release of Reborn changes it, and a rule naming it then no longer applies."""
    rules = yaml.safe_load((PIN.parent / "transform.yaml").read_text())
    named = [
        rule["file"]
        for rule in rules["text_replacements"]
        if "1.0.0-beta" in rule["match"] + rule["replace"]
    ]
    assert named == []


def git(repository: Path, *args: str) -> str:
    return subprocess.run(
        ["git", "-C", str(repository), *args],
        check=True, capture_output=True, text=True,
    ).stdout


def third_party(lock: str) -> set[tuple]:
    """The packages in a Cargo.lock that do not come from the workspace."""
    return {
        (package["name"], package["version"], package.get("checksum"))
        for package in tomllib.loads(lock)["package"]
        if "source" in package
    }


def test_crate_is_in_the_workspace(tree):
    metadata = json.loads(cargo(tree, "metadata", "--format-version=1"))
    packages = {package["id"]: package for package in metadata["packages"]}
    members = {packages[i]["name"]: packages[i] for i in metadata["workspace_members"]}

    assert "mogrix-apphost" in members
    crate = Path(members["mogrix-apphost"]["manifest_path"])
    assert crate == tree / "crates/mogrix-apphost/Cargo.toml"
    normal = [
        d["name"] for d in members["reborn"]["dependencies"] if d["kind"] is None
    ]
    assert "mogrix-apphost" in normal


def test_no_new_vendored_crates(tree):
    need(UPSTREAM / ".git", "clone Reborn (task O2)")
    pin = yaml.safe_load(PIN.read_text())["commit"]
    assert git(tree, "rev-parse", "HEAD:vendor") == git(
        UPSTREAM, "rev-parse", f"{pin}:vendor"
    )
    assert git(tree, "status", "--porcelain", "--ignored", "--", "vendor") == ""
    ours = third_party((tree / "Cargo.lock").read_text())
    theirs = third_party(git(UPSTREAM, "show", f"{pin}:Cargo.lock"))
    assert ours == theirs


def test_architecture_guard_passes(tree):
    output = cargo(
        tree, "test", "-p", "reborn", "--test", "architecture_guard",
        "-j", "4", "--target-dir", str(TARGET),
    )
    assert "test y2_specific_access_stays_behind_the_platform_client ... ok" in output
