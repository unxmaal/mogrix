"""`mogrix y2 publish`: the folder of files for the website.

The recipes are tiny and are not compiled: their steps only write files. The
ARM compiler is a script that says what it is, and the armv7hf bundles are
made with `make_run` from a fake staged folder, or by `bundle_app` where a
test needs a built prefix.
"""

import hashlib
import io
import json
import os
import re
import shutil
import socket
import subprocess
import tarfile
from html.parser import HTMLParser
from pathlib import Path
from urllib.parse import unquote

import pytest
import yaml
from click.testing import CliRunner

from mogrix.y2 import build, bundle, cli, recipe, toolchain

ROOT = Path(__file__).resolve().parents[2]
TRIPLET = "arm-test-linux-gnueabihf"
ALL_FILES = [
    "SHA256SUMS",
    "index.html",
    "licenses/tiny-game/game/COPYING",
    "licenses/tiny-game/libs/docs/NOTICE",
    "tiny-game-1.0-source.tar.gz",
]
APP = {"id": "tiny-game", "name": "Tiny Game", "exec": "bin/game"}
LIBS_SOURCE = {"docs/NOTICE": "libs notice\n", "word.txt": "upstream\n"}
GAME_SOURCE = {"COPYING": "game licence\n", "game.sh": "#!/bin/sh\necho upstream\n"}
LIBS_STEPS = ['mkdir -p "$PREFIX/lib"', 'cp word.txt "$PREFIX/lib/libword.so"']
GAME_STEPS = [
    'mkdir -p "$PREFIX/bin" "$PREFIX/share/tiny-game"',
    'cp game.sh "$PREFIX/bin/game" && chmod 755 "$PREFIX/bin/game"',
    'cat "$PREFIX/lib/libword.so" > "$PREFIX/share/tiny-game/data.txt"',
    'env > "$PREFIX/share/tiny-game/env.txt"',
]
RULES = {
    "project": "libs",
    "text_replacements": [
        {"file": "word.txt", "match": "upstream", "replace": "changed",
         "expected_count": 1},
    ],
}


@pytest.fixture(autouse=True)
def isolated(tmp_path, monkeypatch):
    monkeypatch.setattr(recipe, "WORK", tmp_path / "work")
    monkeypatch.setattr(recipe, "TARGETS", tmp_path / "targets")
    monkeypatch.setenv("Y2_PREFIX", str(tmp_path / "root"))
    monkeypatch.delenv("MOGRIX_Y2_KEY", raising=False)


@pytest.fixture
def keys(tmp_path):
    return bundle.bundle_for_test(tmp_path / "keys")


def make(name, source, steps, **changes):
    """Write a recipe and leave its source archive in the download cache."""
    data = io.BytesIO()
    with tarfile.open(fileobj=data, mode="w:gz") as tar:
        for member, text in source.items():
            info = tarfile.TarInfo(f"{name}-1.0/{member}")
            info.size = len(text.encode())
            tar.addfile(info, io.BytesIO(text.encode()))
    sha256 = hashlib.sha256(data.getvalue()).hexdigest()
    fields = {
        "name": name,
        "version": "1.0",
        "source": f"https://example.org/{name}-1.0.tar.gz",
        "sha256": sha256,
        "steps": steps,
        "licenses": ["COPYING"],
        **changes,
    }
    folder = recipe.TARGETS / name
    folder.mkdir(parents=True, exist_ok=True)
    (folder / "recipe.yaml").write_text(yaml.safe_dump(fields))
    (recipe.WORK / "dl").mkdir(parents=True, exist_ok=True)
    (recipe.WORK / "dl" / sha256).write_bytes(data.getvalue())
    return recipe.WORK / "dl" / sha256


def make_recipes(app=APP):
    make("libs", LIBS_SOURCE, LIBS_STEPS, licenses=["docs/NOTICE"])
    folder = recipe.TARGETS / "libs"
    (folder / "transform.yaml").write_text(yaml.safe_dump(RULES))
    (folder / "files").mkdir(exist_ok=True)
    (folder / "files" / "extra.txt").write_text("added by the rules\n")
    return make("game", GAME_SOURCE, GAME_STEPS, needs=["libs"], app=app)


def write(path, text, mode=0o644):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)
    path.chmod(mode)


def out_folder(tmp_path):
    return tmp_path / "root" / "out"


def make_bundle(tmp_path, keys, arch="armv7hf", name="tiny.run", files=(),
                app=APP, version="1.0"):
    """A signed bundle of a fake staged folder that matches the recipes."""
    staged = tmp_path / "staged" / name
    shutil.rmtree(staged, ignore_errors=True)
    write(staged / "bin/game", "#!/bin/sh\n", 0o755)
    write(staged / "licenses/game/COPYING", "game licence\n")
    write(staged / "licenses/libs/docs/NOTICE", "libs notice\n")
    for path, text in dict(files).items():
        write(staged / path, text)
    out_folder(tmp_path).mkdir(parents=True, exist_ok=True)
    return bundle.make_run(
        staged,
        {**app, "version": version, "arch": arch},
        keys.private_key,
        out_folder(tmp_path) / name,
    ).path


def run(keys, out, *bundles, key=None):
    result = CliRunner().invoke(cli.y2, [
        "publish", "--key", str(key or keys.public_key), "--out", str(out),
        *map(str, bundles),
    ])
    if result.exception and not isinstance(result.exception, SystemExit):
        raise result.exception
    return result


def ok(keys, out, *bundles):
    result = run(keys, out, *bundles)
    assert result.exit_code == 0, result.output
    return result


def failed(tmp_path, keys, *bundles, key=None):
    """Publishing fails with one error, and leaves nothing behind."""
    parent = tmp_path / "web"
    parent.mkdir(exist_ok=True)
    result = run(keys, parent / "y2", *bundles, key=key)
    assert result.exit_code == 1, result.output
    assert "Error: " in result.output
    assert list(parent.iterdir()) == []
    return result.output


def published(tmp_path, keys):
    make_recipes()
    make_bundle(tmp_path, keys)
    out = tmp_path / "web" / "y2"
    ok(keys, out)
    return out


def files_of(folder):
    return sorted(
        p.relative_to(folder).as_posix() for p in folder.rglob("*") if p.is_file()
    )


def extract(out, folder):
    with tarfile.open(out / "tiny-game-1.0-source.tar.gz") as tar:
        tar.extractall(folder, filter="data")
    return folder / "tiny-game-1.0-source"


def fake_toolchain():
    """An ARM compiler that only says what it is."""
    root = recipe.WORK / "toolchain"
    write(root / "bin/arm-linux-gcc", f"#!/bin/sh\necho {TRIPLET}\n", 0o755)
    write(root / "bin/arm-linux-strip", "#!/bin/sh\n", 0o755)
    write(root / toolchain.STAMP, toolchain._config()["sha256"] + "\n")
    return root


def test_folder_has_run_source_checksums_and_page(tmp_path, keys):
    make_recipes()
    made = make_bundle(tmp_path, keys)
    host = make_bundle(tmp_path, keys, arch="x86_64", name="host.run")
    out = tmp_path / "web" / "y2"
    ok(keys, out)
    assert files_of(out) == sorted([*ALL_FILES, "tiny.run"])
    assert (out / "tiny.run").read_bytes() == made.read_bytes()
    assert not (out / host.name).exists()
    for path in [out, *out.rglob("*")]:
        assert path.stat().st_mode & 0o777 == (0o755 if path.is_dir() else 0o644)
    assert [p.name for p in out.parent.iterdir()] == ["y2"]


def test_named_bundles_and_an_empty_folder(tmp_path, keys):
    make_recipes()
    made = make_bundle(tmp_path, keys)
    moved = tmp_path / "elsewhere.run"
    made.rename(moved)
    out = tmp_path / "web"
    out.mkdir()
    ok(keys, out, moved)
    assert (out / "elsewhere.run").read_bytes() == moved.read_bytes()


def test_checksums_match(tmp_path, keys):
    out = published(tmp_path, keys)
    listed = [
        line.split("  ", 1)[1]
        for line in (out / "SHA256SUMS").read_text().splitlines()
    ]
    assert sorted(listed) == [f for f in files_of(out) if f != "SHA256SUMS"]
    done = subprocess.run(
        ["sha256sum", "-c", "--strict", "SHA256SUMS"], cwd=out,
        capture_output=True, text=True,
    )
    assert done.returncode == 0, done.stdout + done.stderr


def test_source_contains_original_archive_rules_and_build_steps(tmp_path, keys):
    out = published(tmp_path, keys)
    top = extract(out, tmp_path / "x")
    for name in ("libs", "game"):
        folder = recipe.TARGETS / name
        one = recipe.load(name)
        copied = top / "recipes" / name / "recipe.yaml"
        assert copied.read_bytes() == (folder / "recipe.yaml").read_bytes()
        archive = top / "archives" / name / f"{name}-1.0.tar.gz"
        assert archive.read_bytes() == one.archive.read_bytes()
    libs = top / "recipes" / "libs"
    assert yaml.safe_load((libs / "transform.yaml").read_text()) == RULES
    assert (libs / "files/extra.txt").read_text() == "added by the rules\n"
    for name in ("source_transform.py", "text_transforms.py", "ast_transforms.py"):
        assert (top / "mogrix" / name).read_bytes() == (
            ROOT / "mogrix" / name
        ).read_bytes()
    assert (top / "LICENSE-mogrix").read_bytes() == (ROOT / "LICENSE").read_bytes()
    readme = (top / "README.txt").read_text()
    config = toolchain._config()
    for text in (config["name"], config["url"], config["sha256"], "MIT",
                 "COPYING", "docs/NOTICE", "./build.sh", "TOOLCHAIN="):
        assert text in readme, text
    assert os.access(top / "build.sh", os.X_OK)


def test_source_rebuilds_the_app_as_mogrix_does(tmp_path, keys):
    out = published(tmp_path, keys)
    top = extract(out, tmp_path / "x")
    compiler = fake_toolchain()
    done = subprocess.run(
        [str(top / "build.sh")], capture_output=True, text=True, timeout=60,
        env={"PATH": "/usr/bin:/bin", "TOOLCHAIN": str(compiler)},
    )
    assert done.returncode == 0, done.stderr
    app = top / "build" / "app"
    assert (app / "bin/game").read_text() == GAME_SOURCE["game.sh"]
    # The rules changed the word before the library was installed.
    assert (app / "share/tiny-game/data.txt").read_text() == "changed\n"
    assert (app / "lib/libword.so").read_text() == "changed\n"
    assert (app / "licenses/libs/docs/NOTICE").read_text() == "libs notice\n"

    def read_env(path):
        found = dict(
            line.split("=", 1) for line in path.read_text().splitlines()
        )
        for added_by_shell in ("PWD", "SHLVL", "_", "OLDPWD"):
            found.pop(added_by_shell, None)
        return found

    build.build("game", "arm", say=lambda text: None)
    prefix = recipe.prefix_dir("arm")
    ours = read_env(prefix / "share/tiny-game/env.txt")
    theirs = read_env(app / "share/tiny-game/env.txt")

    def neutral(env, prefix, work):
        return {
            name: value.replace(str(work), "WORK").replace(str(prefix), "PREFIX")
            for name, value in env.items()
        }

    assert neutral(theirs, top / "build/prefix", top / "build/work/game") == (
        neutral(ours, prefix, prefix / ".y2/work/game")
    )


def test_source_is_the_same_for_the_same_input(tmp_path, keys):
    out = published(tmp_path, keys)
    for path in recipe.TARGETS.rglob("*"):
        os.utime(path, (1, 1))
    ok(keys, tmp_path / "again")
    for name in files_of(out):
        assert (tmp_path / "again" / name).read_bytes() == (out / name).read_bytes()


class Page(HTMLParser):
    def __init__(self, text):
        super().__init__()
        self.tags, self.links, self.text = [], [], []
        self.feed(text)

    def handle_starttag(self, tag, attrs):
        self.tags.append(tag)
        for name, value in attrs:
            if name in ("href", "src"):
                self.links.append(value)

    def handle_data(self, data):
        self.text.append(data)

    @property
    def words(self):
        return " ".join(" ".join(self.text).split())


def test_page_states_release_risks_and_unofficial(tmp_path, keys):
    out = published(tmp_path, keys)
    words = Page((out / "index.html").read_text()).words
    for text in (
        "unofficial", "no connection to Innioasis or to the makers of Y2Linux",
        "Y2Linux 1.0.0 beta 9.3.71 (baseline-324)",
        "firmware with the mogrix app host", "at your own risk",
        "Not yet tried on a real player", "Apps folder", "USB",
        "only the player's controls",
    ):
        assert text in words, text
    run_file = out / "tiny.run"
    for text in (
        "Tiny Game", "1.0", f"{run_file.stat().st_size:,} bytes",
        hashlib.sha256(run_file.read_bytes()).hexdigest(),
        "COPYING", "docs/NOTICE",
    ):
        assert text in words, text


def test_page_is_self_contained_and_escapes_values(tmp_path, keys):
    app = {**APP, "name": 'A <b> & "c"'}
    make_recipes(app)
    make_bundle(tmp_path, keys, app=app, name="a b#1.run")
    out = tmp_path / "web"
    ok(keys, out)
    text = (out / "index.html").read_text()
    page = Page(text)
    assert app["name"] in page.words
    assert "b" not in page.tags
    assert 'name="viewport"' in text
    assert not {"script", "link", "img", "iframe", "object"} & set(page.tags)
    assert "url(" not in text and "@import" not in text
    assert "http:" not in text and "https:" not in text
    assert "a%20b%231.run" in page.links
    for link in page.links:
        assert (out / unquote(link)).is_file(), link


def test_test_key_bundles_are_refused(tmp_path, keys):
    make_recipes()
    make_bundle(tmp_path, keys)
    release = bundle.bundle_for_test(tmp_path / "release")
    output = failed(tmp_path, keys, key=release.public_key)
    assert "tiny.run" in output and "signature" in output


def test_a_private_key_is_not_taken(tmp_path, keys):
    make_recipes()
    make_bundle(tmp_path, keys)
    output = failed(tmp_path, keys, key=keys.private_key)
    assert "public key" in output
    assert str(keys.private_key) not in output


def test_host_bundle_is_refused_by_name(tmp_path, keys):
    make_recipes()
    host = make_bundle(tmp_path, keys, arch="x86_64", name="host.run")
    output = failed(tmp_path, keys, host)
    assert "host.run" in output and "x86_64" in output and "armv7hf" in output


@pytest.mark.parametrize("at, word", [
    (10, "stub"),
    (8200, "signature"),
    (8300, "signature"),
    (-1, "payload"),
    (None, "payload"),  # longer than the manifest says
    (100, "short"),  # cut off
])
def test_changed_bundle_is_refused(tmp_path, keys, at, word):
    make_recipes()
    made = make_bundle(tmp_path, keys)
    data = bytearray(made.read_bytes())
    if at is None:
        data += b"x"
    elif at == 100:
        del data[at:]
    else:
        data[at] ^= 1
    made.write_bytes(data)
    output = failed(tmp_path, keys)
    assert "tiny.run" in output and word in output


@pytest.mark.parametrize("change", ["version", "name", "licence", "need", "gone"])
def test_changed_recipe_is_refused(tmp_path, keys, change):
    make_recipes()
    make_bundle(tmp_path, keys)
    path = recipe.TARGETS / "game" / "recipe.yaml"
    data = yaml.safe_load(path.read_text())
    if change == "version":
        data["version"] = "1.1"
    elif change == "name":
        data["app"]["name"] = "Other"
    elif change == "licence":
        data["licenses"].append("AUTHORS")
    elif change == "need":
        make("more", {"COPYING": "more\n"}, ["true"])
        data["needs"].append("more")
    else:
        del data["app"]
    path.write_text(yaml.safe_dump(data))
    output = failed(tmp_path, keys)
    assert "tiny.run" in output and "recipe" in output


@pytest.mark.parametrize("harm", ["missing", "changed"])
def test_original_archive_must_be_there_with_its_hash(tmp_path, keys, harm):
    archive = make_recipes()
    make_bundle(tmp_path, keys)
    archive.unlink() if harm == "missing" else archive.write_bytes(b"other")
    output = failed(tmp_path, keys)
    assert "game" in output and "archive" in output
    assert archive.exists() == (harm == "changed")  # nothing is fetched or removed


def test_built_prefix_must_match_the_bundle(tmp_path, keys, monkeypatch):
    make_recipes()
    fake_toolchain()
    # The fake programs are not ELF files, which `bundle` insists on.
    monkeypatch.setattr(bundle.elfcheck, "check", lambda *args: None)
    monkeypatch.setenv("MOGRIX_Y2_KEY", str(keys.private_key))
    # The env.txt of this recipe holds build paths, which are refused.
    path = recipe.TARGETS / "game" / "recipe.yaml"
    data = yaml.safe_load(path.read_text())
    data["steps"] = GAME_STEPS[:-1]
    path.write_text(yaml.safe_dump(data))
    build.build("game", "arm", say=lambda text: None)
    bundle.bundle_app("game", "arm", say=lambda text: None)
    ok(keys, tmp_path / "good")

    path.write_text(path.read_text() + "# changed\n")
    assert "has changed since it was built" in failed(tmp_path, keys)

    more = 'echo more >> "$PREFIX/share/tiny-game/data.txt"'
    data["steps"] = [*GAME_STEPS[:-1], more]
    path.write_text(yaml.safe_dump(data))
    build.build("game", "arm", say=lambda text: None)
    assert "not what is built now" in failed(tmp_path, keys)


def test_says_when_there_is_no_build_to_compare_with(tmp_path, keys):
    make_recipes()
    make_bundle(tmp_path, keys)
    assert "not compared" in ok(keys, tmp_path / "web").output


def test_two_bundles_of_one_app_are_refused(tmp_path, keys):
    make_recipes()
    make_bundle(tmp_path, keys, name="one.run")
    make_bundle(tmp_path, keys, name="two.run", files={"share/x": "x"})
    output = failed(tmp_path, keys)
    assert "one.run" in output and "two.run" in output


def test_no_bundles_is_an_error(tmp_path, keys):
    make_recipes()
    make_bundle(tmp_path, keys, arch="x86_64")
    assert "no armv7hf bundle" in failed(tmp_path, keys)


@pytest.mark.parametrize("what", ["folder with a file", "file"])
def test_out_must_be_absent_or_empty(tmp_path, keys, what):
    make_recipes()
    make_bundle(tmp_path, keys)
    out = tmp_path / "web" / "y2"
    write(out / "old" if what == "folder with a file" else out, "kept")
    before = files_of(tmp_path / "web")
    assert run(keys, out).exit_code == 1
    assert files_of(tmp_path / "web") == before


def test_a_failure_while_writing_leaves_nothing(tmp_path, keys, monkeypatch):
    make_recipes()
    make_bundle(tmp_path, keys)

    def full(*args):
        raise OSError("disk full")

    monkeypatch.setattr(os, "rename", full)
    assert "disk full" in failed(tmp_path, keys)


def test_no_key_home_or_build_path_in_the_output(tmp_path, keys):
    out = published(tmp_path, keys)
    secret = keys.private_key.read_text().splitlines()[1].encode()
    needles = [
        secret, b"PRIVATE KEY", str(Path.home()).encode(),
        str(recipe.WORK).encode(), str(tmp_path).encode(), str(ROOT).encode(),
    ]

    def search(name, data):
        for needle in needles:
            assert needle not in data, (name, needle)
        if name.endswith((".tar.gz", ".run")):
            start = 16384 if name.endswith(".run") else 0
            with tarfile.open(fileobj=io.BytesIO(data[start:])) as tar:
                for member in tar:
                    assert member.uname == member.gname == "" and member.uid == 0
                    for needle in needles:
                        assert needle not in member.name.encode(), member.name
                    if member.isreg():
                        search(member.name, tar.extractfile(member).read())

    for name in files_of(out):
        search(name, (out / name).read_bytes())


@pytest.mark.parametrize("where", ["bundle", "recipe"])
@pytest.mark.parametrize("which", ["home", "work", "prefix"])
def test_output_that_would_hold_a_private_path_is_refused(
    tmp_path, keys, where, which
):
    make_recipes()
    path = {
        "home": Path.home(), "work": recipe.WORK, "prefix": tmp_path / "root",
    }[which]
    make_bundle(
        tmp_path, keys,
        files={"share/x": f"built in {path}/src\n"} if where == "bundle" else {},
    )
    if where == "recipe":
        rules = recipe.TARGETS / "libs" / "files" / "extra.txt"
        rules.write_text(f"{path}/x\n")
    output = failed(tmp_path, keys)
    assert "path" in output and str(path) not in output


def test_nothing_is_sent_over_the_network(tmp_path, keys, monkeypatch):
    def refuse(*args, **kwargs):
        raise AssertionError("a network connection was tried")

    monkeypatch.setattr(socket, "socket", refuse)
    monkeypatch.setattr(socket, "create_connection", refuse)
    published(tmp_path, keys)
    for name in ("publish.py", "cmd_publish.py"):
        source = (ROOT / "mogrix/y2" / name).read_text()
        assert not re.search(
            r"urllib\.request|http\.client|socket|requests|ftplib|smtplib"
            r"|\b(scp|rsync|ssh|curl)\b\s*[\"']",
            source,
        ), name


def with_sound(on):
    """APP, with the optional key 'sound' only when `on` is true."""
    return {**APP, **({"sound": True} if on else {})}


def resigned(made, keys, sound):
    """The same bundle, its manifest's 'sound' set to `sound` and signed again."""
    data = made.read_bytes()
    start = bundle._STUB_LEN + bundle._SIGNATURE_LEN
    manifest = json.loads(data[start:bundle._HEADER_LEN])
    manifest["sound"] = sound
    section = json.dumps(manifest, separators=(",", ":")).encode()
    section = section.ljust(bundle._MANIFEST_LEN, b"\n")
    signature = bundle._sign(str(keys.private_key), section)
    made.write_bytes(
        data[:bundle._STUB_LEN] + signature + section + data[bundle._HEADER_LEN:]
    )


def test_an_app_with_sound_is_published(tmp_path, keys):
    make_recipes(app=with_sound(True))
    made = make_bundle(tmp_path, keys, app=with_sound(True))
    out = tmp_path / "web" / "y2"
    ok(keys, out)
    assert (out / "tiny.run").read_bytes() == made.read_bytes()


@pytest.mark.parametrize("in_bundle, in_recipe", [(True, False), (False, True)])
def test_sound_must_be_as_in_the_recipe(tmp_path, keys, in_bundle, in_recipe):
    make_recipes(app=with_sound(in_recipe))
    make_bundle(tmp_path, keys, app=with_sound(in_bundle))
    output = failed(tmp_path, keys)
    assert "tiny.run" in output and "sound" in output


def test_a_manifest_with_sound_false_is_refused(tmp_path, keys):
    make_recipes(app=with_sound(True))
    made = make_bundle(tmp_path, keys, app=with_sound(True))
    resigned(made, keys, False)
    output = failed(tmp_path, keys)
    assert "tiny.run" in output and "sound" in output


@pytest.mark.parametrize("which", ["game", "libs"], ids=["the-app", "a-need"])
def test_publish_refuses_a_private_source(tmp_path, keys, which):
    make_recipes()
    make_bundle(tmp_path, keys)
    path = recipe.TARGETS / which / "recipe.yaml"
    data = yaml.safe_load(path.read_text())
    data["source"] = f"private:{which}-1.0.tar.gz"
    path.write_text(yaml.safe_dump(data))
    kept = recipe.WORK / "private-src" / f"{which}-1.0.tar.gz"
    kept.parent.mkdir(parents=True)
    shutil.copyfile(recipe.WORK / "dl" / data["sha256"], kept)
    output = failed(tmp_path, keys)
    assert f"{which} is private: its source has to be public first" in output
