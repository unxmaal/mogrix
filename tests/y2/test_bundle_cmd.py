"""`mogrix y2 bundle`: collect a built app and write its signed `.run` file.

The recipes are tiny: a C program, a library it needs, a second library that
the first one needs, one that nothing needs and one that is linked statically.

The end-to-end test needs the installer, built with the project's toolchain:

    cargo +1.99.0 build --manifest-path targets/y2/apphost/Cargo.toml
"""

import contextlib
import fcntl
import hashlib
import io
import json
import os
import subprocess
import tarfile
import threading
from pathlib import Path

import pytest
import yaml
from click.testing import CliRunner

from mogrix.y2 import build, cli, recipe
from mogrix.y2.bundle import bundle_for_test

ROOT = Path(__file__).resolve().parents[2]
INSTALLER = ROOT / "targets/y2/apphost/target/debug/mogrix-app"
# The real ARM compiler, for the slow test.
TOOLCHAIN = Path("/mnt/build/y2/toolchain")
PAYLOAD_START = 16384

# The program prints what the libraries return and its data file.
PROGRAM = r"""
#include <stdio.h>
#include <stdlib.h>
int a(void);
int s(void);
int main(void) {
    char path[4096], line[64] = "no data";
    snprintf(path, sizeof path, "%s/share/tiny-game/data.txt",
             getenv("MOGRIX_APP_DIR"));
    FILE *file = fopen(path, "r");
    if (file && !fgets(line, sizeof line, file)) return 2;
    printf("%d %d %s", a(), s(), line);
    return 0;
}
"""

LIBS_SOURCE = {
    "a.c": "int b(void);\nint a(void) { return b() + 1; }\n",
    "b.c": "int b(void) { return 41; }\n",
    "unused.c": "int unused(void) { return 0; }\n",
    "COPYING": "libs licence\n",
    "docs/NOTICE": "libs notice\n",
}
CC = "$CC $CFLAGS $LDFLAGS -g"
SHARED = f"{CC} -shared -fPIC"
LIBS_STEPS = [
    'mkdir -p "$PREFIX/lib"',
    # b is installed as a file and two links, as real libraries are.
    f'{SHARED} -Wl,-soname,libb.so.1 -o "$PREFIX/lib/libb.so.1.0" b.c',
    'ln -s libb.so.1.0 "$PREFIX/lib/libb.so.1"',
    'ln -s libb.so.1 "$PREFIX/lib/libb.so"',
    f'{SHARED} -Wl,-soname,liba.so -o "$PREFIX/lib/liba.so" a.c -lb',
    f'{SHARED} -Wl,-soname,libunused.so -o "$PREFIX/lib/libunused.so" unused.c',
]
STATIC_SOURCE = {"s.c": "int s(void) { return 7; }\n", "COPYING": "static licence\n"}
STATIC_STEPS = [
    'mkdir -p "$PREFIX/lib"',
    f"{CC} -c s.c",
    '${AR:-ar} rcs "$PREFIX/lib/libs.a" s.o',
]
GAME_SOURCE = {"game.c": PROGRAM, "COPYING": "game licence\n"}
GAME_STEPS = [
    'mkdir -p "$PREFIX/bin" "$PREFIX/share/tiny-game/levels"',
    f'{CC} -o "$PREFIX/bin/game" game.c -la -ls -Wl,-rpath-link,"$PREFIX/lib"',
    'echo "level data" > "$PREFIX/share/tiny-game/data.txt"',
    'echo one > "$PREFIX/share/tiny-game/levels/1"',
]
APP = {"id": "tiny-game", "name": "Tiny Game", "exec": "bin/game"}


@pytest.fixture(autouse=True)
def isolated(tmp_path, monkeypatch):
    monkeypatch.setattr(recipe, "WORK", tmp_path / "work")
    monkeypatch.setattr(recipe, "TARGETS", tmp_path / "targets")
    monkeypatch.setenv("Y2_PREFIX", str(tmp_path / "root"))
    monkeypatch.delenv("MOGRIX_Y2_KEY", raising=False)


@pytest.fixture
def keys(tmp_path, monkeypatch):
    """A test key in MOGRIX_Y2_KEY. Return the pair."""
    made = bundle_for_test(tmp_path / "keys")
    monkeypatch.setenv("MOGRIX_Y2_KEY", str(made.private_key))
    return made


def make(tmp_path, name, source, steps, **changes):
    """Write a recipe with its own source archive."""
    archive = tmp_path / f"{name}.tar.gz"
    with tarfile.open(archive, "w:gz") as tar:
        for member, text in source.items():
            info = tarfile.TarInfo(f"{name}-1.0/{member}")
            info.size = len(text.encode())
            tar.addfile(info, io.BytesIO(text.encode()))
    data = {
        "name": name,
        "version": "1.0",
        "source": archive.as_uri(),
        "sha256": hashlib.sha256(archive.read_bytes()).hexdigest(),
        "steps": steps,
        "licenses": ["COPYING"],
        **changes,
    }
    folder = recipe.TARGETS / name
    folder.mkdir(parents=True, exist_ok=True)
    (folder / "recipe.yaml").write_text(yaml.safe_dump(data))


def make_game(tmp_path, steps=(), target="host", **changes):
    """Write and build the three recipes. Return the target's prefix."""
    make(tmp_path, "libs", LIBS_SOURCE, LIBS_STEPS,
         licenses=["COPYING", "docs/NOTICE"])
    make(tmp_path, "static", STATIC_SOURCE, STATIC_STEPS)
    make(tmp_path, "game", GAME_SOURCE, [*GAME_STEPS, *steps],
         needs=["libs", "static"], **{"app": APP, **changes})
    return build.build("game", target, say=lambda text: None)


def run(*args):
    result = CliRunner().invoke(cli.y2, ["bundle", *args])
    if result.exception and not isinstance(result.exception, SystemExit):
        raise result.exception
    return result


def ok(*args):
    result = run("game", *args)
    assert result.exit_code == 0, result.output
    return result


def failed(name="game", *args):
    result = run(name, *args)
    assert result.exit_code == 1, result.output
    assert result.output.startswith("Error: ") or "\nError: " in result.output
    return result.output


def out_folder(tmp_path):
    return tmp_path / "root" / "out"


def outputs(tmp_path):
    """Everything in the out folder, hidden files too."""
    folder = out_folder(tmp_path)
    return sorted(path.name for path in folder.iterdir()) if folder.exists() else []


def only_run(tmp_path):
    names = outputs(tmp_path)
    assert len(names) == 1, names
    return out_folder(tmp_path) / names[0]


def manifest_of(run_file):
    return json.loads(run_file.read_bytes()[8256:PAYLOAD_START])


def unpack(run_file, folder):
    """The payload's files, unpacked into `folder`. Return their names."""
    payload = io.BytesIO(run_file.read_bytes()[PAYLOAD_START:])
    with tarfile.open(fileobj=payload, mode="r:gz") as tar:
        names = sorted(m.name for m in tar.getmembers() if not m.isdir())
        assert all(m.isdir() or m.isreg() for m in tar.getmembers())
        tar.extractall(folder, filter="data")
    return names


def sections(path):
    return subprocess.run(
        ["readelf", "-W", "-S", str(path)], capture_output=True, text=True,
        check=True,
    ).stdout


def run_program(folder):
    return subprocess.run(
        [str(folder / "bin/game")], capture_output=True, text=True, timeout=30,
        env={"MOGRIX_APP_DIR": str(folder), "LD_LIBRARY_PATH": str(folder / "lib")},
    )


GAME_FILES = [
    "bin/game",
    "lib/liba.so",
    "lib/libb.so.1",
    "licenses/game/COPYING",
    "licenses/libs/COPYING",
    "licenses/libs/docs/NOTICE",
    "licenses/static/COPYING",
    "share/tiny-game/data.txt",
    "share/tiny-game/levels/1",
]


def test_bundle_collects_program_libraries_data_and_licenses(tmp_path, keys):
    make_game(tmp_path)
    ok()
    staged = tmp_path / "unpacked"
    assert unpack(only_run(tmp_path), staged) == GAME_FILES
    assert (staged / "licenses/static/COPYING").read_text() == "static licence\n"
    assert (staged / "licenses/libs/docs/NOTICE").read_text() == "libs notice\n"
    assert os.access(staged / "bin/game", os.X_OK)
    done = run_program(staged)
    assert done.stdout == "42 7 level data\n", done.stderr


def test_unneeded_libraries_are_left_out(tmp_path, keys):
    prefix = make_game(tmp_path)
    assert (prefix / "lib/libunused.so").is_file()
    ok()
    names = unpack(only_run(tmp_path), tmp_path / "unpacked")
    assert [n for n in names if n.startswith("lib/")] == [
        "lib/liba.so", "lib/libb.so.1",
    ]


def test_host_target_uses_x86_64(tmp_path, keys):
    make_game(tmp_path)
    ok("--target", "host")
    manifest = manifest_of(only_run(tmp_path))
    assert manifest["arch"] == "x86_64"
    assert manifest["id"] == "tiny-game"
    assert manifest["name"] == "Tiny Game"
    assert manifest["version"] == "1.0"
    assert manifest["exec"] == "bin/game"


def test_names_the_file_and_prints_path_hash_and_size(tmp_path, keys):
    make_game(tmp_path)
    output = ok().output
    made = only_run(tmp_path)
    assert made.name == f"tiny-game-1.0-{manifest_of(made)['build']}.run"
    assert str(made) in output
    assert hashlib.sha256(made.read_bytes()).hexdigest() in output
    assert f"{made.stat().st_size / (1 << 20):.1f} MiB" in output


def test_without_y2_prefix_it_writes_to_the_work_folder(
    tmp_path, keys, monkeypatch
):
    monkeypatch.delenv("Y2_PREFIX")
    make_game(tmp_path)
    ok()
    assert len(list((recipe.WORK / "out").iterdir())) == 1


def test_only_the_staged_copies_are_stripped(tmp_path, keys):
    prefix = make_game(tmp_path)
    ok()
    staged = tmp_path / "unpacked"
    unpack(only_run(tmp_path), staged)
    for name in ("bin/game", "lib/liba.so", "lib/libb.so.1"):
        assert ".debug_info" in sections(prefix / name), name
        assert ".debug_info" not in sections(staged / name), name
        assert ".symtab" not in sections(staged / name), name
    assert run_program(staged).returncode == 0


def test_bundling_twice_gives_the_same_file(tmp_path, keys):
    make_game(tmp_path)
    ok()
    first = only_run(tmp_path).read_bytes()
    ok()
    assert only_run(tmp_path).read_bytes() == first


def test_elfcheck_failure_stops_it(tmp_path, keys):
    # Needs a library that is neither in the firmware nor in the prefix.
    make_game(tmp_path, steps=[
        'echo "int ghost(void) { return 0; }" > ghost.c',
        f"{SHARED} -Wl,-soname,libghost.so -o libghost.so ghost.c",
        'echo "int ghost(void); int main(void) { return ghost(); }" > main.c',
        f'{CC} -o "$PREFIX/bin/game" main.c -L. -lghost',
    ])
    output = failed()
    assert "bin/game: needs libghost.so" in output
    assert outputs(tmp_path) == []


def test_link_leading_outside_the_prefix_is_refused(tmp_path, keys):
    secret = tmp_path / "secret"
    secret.write_text("not for bundles\n")
    make_game(tmp_path, steps=[
        f'ln -s "{secret}" "$PREFIX/share/tiny-game/leak"',
    ])
    output = failed()
    assert "leak" in output and "outside" in output
    assert outputs(tmp_path) == []


def assert_names_build(output, target="host"):
    assert f"uv run mogrix y2 build game --target {target}" in output
    assert len(output.strip().splitlines()) == 1


def test_not_built_is_one_error_with_the_build_command(tmp_path, keys):
    make(tmp_path, "game", GAME_SOURCE, GAME_STEPS, app=APP)
    assert_names_build(failed())
    assert not (tmp_path / "root").exists()


@pytest.mark.parametrize("changed", ["game", "libs"])
def test_changed_recipe_is_one_error_with_the_build_command(
    tmp_path, keys, changed
):
    prefix = make_game(tmp_path)
    path = recipe.TARGETS / changed / "recipe.yaml"
    path.write_text(path.read_text() + "# changed\n")
    record = prefix / ".y2/records/game.json"
    before = record.read_bytes()
    output = failed()
    assert_names_build(output)
    assert changed in output
    assert record.read_bytes() == before  # it did not build
    assert outputs(tmp_path) == []


@pytest.mark.parametrize("harm", ["lost file", "unfinished build"])
def test_damaged_prefix_is_one_error_with_the_build_command(tmp_path, keys, harm):
    prefix = make_game(tmp_path)
    if harm == "lost file":
        (prefix / "lib/liba.so").unlink()
    else:
        (prefix / ".y2/pending.json").write_text(
            json.dumps({"name": "libs", "before": {}})
        )
    assert_names_build(failed())
    assert (prefix / "bin/game").exists()  # nothing was cleaned up either
    assert outputs(tmp_path) == []


def test_waits_for_the_prefix_lock(tmp_path, keys):
    prefix = make_game(tmp_path)
    handle = open(prefix / ".y2/lock", "w")
    fcntl.flock(handle, fcntl.LOCK_EX)
    release = threading.Timer(1, handle.close)
    release.start()
    try:
        assert "waiting" in ok().output
    finally:
        release.join()
        handle.close()


def test_recipe_without_app_is_an_error(tmp_path, keys):
    make_game(tmp_path)
    output = failed("libs")
    assert "libs" in output and "app" in output
    assert len(output.strip().splitlines()) == 1


@pytest.mark.parametrize("key", [None, "/nonexistent/key.pem"])
def test_without_a_key_is_one_error_before_any_work(tmp_path, monkeypatch, key):
    # Not built, so a later check would complain about that instead.
    make(tmp_path, "game", GAME_SOURCE, GAME_STEPS, app=APP)
    if key:
        monkeypatch.setenv("MOGRIX_Y2_KEY", key)
    output = failed()
    assert "key" in output
    assert len(output.strip().splitlines()) == 1


@pytest.mark.parametrize(
    "args, word",
    [(("ghost",), "ghost"), (("game", "--target", "vax"), "unknown target")],
)
def test_other_errors_are_one_line(tmp_path, keys, args, word):
    make(tmp_path, "game", GAME_SOURCE, GAME_STEPS, app=APP)
    output = failed(*args)
    assert word in output
    assert len(output.strip().splitlines()) == 1


def test_bundle_installs_and_runs(tmp_path, keys):
    make_game(tmp_path)
    ok()
    root = tmp_path / "apps"
    done = subprocess.run(
        [str(INSTALLER), "--root", str(root), "--key", str(keys.public_key),
         "install", str(only_run(tmp_path))],
        capture_output=True, text=True, timeout=60,
    )
    assert done.returncode == 0, done.stderr
    done = run_program(root / "tiny-game" / "current")
    assert done.stdout == "42 7 level data\n", done.stderr


@pytest.mark.slow
def test_arm_target_uses_armv7hf(tmp_path, keys):
    """The real ARM compiler, its strip and elfcheck for armv7hf."""
    if not TOOLCHAIN.is_dir():
        pytest.fail(f"{TOOLCHAIN} is missing; the slow test needs it")
    recipe.WORK.mkdir(parents=True)
    with contextlib.suppress(FileExistsError):
        (recipe.WORK / "toolchain").symlink_to(TOOLCHAIN)
    prefix = make_game(tmp_path, target="arm")
    ok("--target", "arm")
    made = only_run(tmp_path)
    assert manifest_of(made)["arch"] == "armv7hf"
    staged = tmp_path / "unpacked"
    assert unpack(made, staged) == GAME_FILES
    assert ".debug_info" in sections(prefix / "bin/game")
    assert ".debug_info" not in sections(staged / "bin/game")
