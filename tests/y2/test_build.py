"""`mogrix y2 build`: download, unpack, transform, run the steps, install."""

import hashlib
import io
import os
import tarfile
import threading

import pytest
import yaml
from click.testing import CliRunner

from mogrix.y2 import build, cli, recipe, toolchain

# Longer than any step here should take; a hung step fails the test.
STEP_LIMIT = 20

INSTALL = 'mkdir -p "$PREFIX/bin" && cp hello.txt "$PREFIX/bin/{name}.txt"'


@pytest.fixture(autouse=True)
def isolated(tmp_path, monkeypatch):
    monkeypatch.setattr(recipe, "WORK", tmp_path / "work")
    monkeypatch.setattr(recipe, "TARGETS", tmp_path / "targets")
    monkeypatch.setenv("Y2_PREFIX", str(tmp_path / "prefix"))
    monkeypatch.setattr(build, "STEP_TIMEOUT", STEP_LIMIT, raising=False)


@pytest.fixture
def prefix(tmp_path):
    return tmp_path / "prefix" / "host"


def archive(path, members):
    """Write a tar.gz. A str value is file content; a tuple ("link", to)."""
    with tarfile.open(path, "w:gz") as tar:
        for name, content in members.items():
            info = tarfile.TarInfo(name)
            if isinstance(content, tuple):
                info.type = tarfile.SYMTYPE
                info.linkname = content[1]
                tar.addfile(info)
            else:
                data = content.encode()
                info.size = len(data)
                info.mode = 0o644
                tar.addfile(info, io.BytesIO(data))
    return hashlib.sha256(path.read_bytes()).hexdigest()


SOURCE = {"pkg-1.0/hello.txt": "hello\n", "pkg-1.0/COPYING": "licence text\n"}


def make(tmp_path, name="demo", steps=None, members=None, **changes):
    """Write a recipe with its own source archive."""
    source = tmp_path / f"{name} source.tar.gz"
    digest = archive(source, members or SOURCE)
    data = {
        "name": name,
        "version": "1.0",
        "source": source.as_uri(),
        "sha256": digest,
        "steps": steps or [INSTALL.format(name=name)],
        "licenses": ["COPYING"],
    }
    data.update(changes)
    folder = recipe.TARGETS / name
    folder.mkdir(parents=True, exist_ok=True)
    (folder / "recipe.yaml").write_text(yaml.safe_dump(data))
    return folder


def run(name="demo", *args):
    result = CliRunner().invoke(cli.y2, ["build", name, *args])
    if isinstance(result.exception, NotImplementedError):
        raise result.exception
    return result


def ok(name="demo", *args):
    result = run(name, *args)
    assert result.exit_code == 0, result.output + repr(result.exception)
    return result


def failed(name="demo", *args):
    result = run(name, *args)
    assert result.exit_code == 1, result.output + repr(result.exception)
    assert isinstance(result.exception, SystemExit), repr(result.exception)
    return result.output


def installed(prefix):
    """Every installed file, leaving out sources and the build's own records."""
    return sorted(
        path.relative_to(prefix).as_posix()
        for path in prefix.rglob("*")
        if not path.is_dir()
        and path.relative_to(prefix).parts[0] not in ("src", ".y2")
    )


def lines(path):
    return path.read_text().splitlines()


def test_builds_and_installs(tmp_path, prefix):
    make(tmp_path)
    ok()
    assert installed(prefix) == ["bin/demo.txt", "share/licenses/demo/COPYING"]
    assert (prefix / "src" / "demo" / "hello.txt").read_text() == "hello\n"
    assert (prefix / "share/licenses/demo/COPYING").read_text() == "licence text\n"
    assert build.installed_files("demo", "host") == [
        "bin/demo.txt", "share/licenses/demo/COPYING",
    ]
    assert recipe.load("demo").archive.is_file()
    assert recipe.load("demo").archive.parent == recipe.WORK / "dl"


def test_wrong_sha256_stops_before_unpacking(tmp_path, prefix):
    make(tmp_path, sha256="0" * 64)
    output = failed()
    actual = hashlib.sha256((tmp_path / "demo source.tar.gz").read_bytes())
    assert "0" * 64 in output and actual.hexdigest() in output
    assert not (prefix / "src" / "demo").exists()
    assert not (recipe.WORK / "dl" / ("0" * 64)).exists()
    assert list((recipe.WORK / "dl").iterdir()) == []
    assert installed(prefix) == []


def test_damaged_cached_download_is_deleted_so_a_retry_works(tmp_path, prefix):
    make(tmp_path)
    cached = recipe.load("demo").archive
    cached.parent.mkdir(parents=True)
    cached.write_text("damaged")
    assert hashlib.sha256(b"damaged").hexdigest() in failed()
    assert not cached.exists()
    ok()


def test_missing_download_is_an_error(tmp_path):
    make(tmp_path, source=(tmp_path / "absent.tar.gz").as_uri())
    assert "absent.tar.gz" in failed()


@pytest.mark.parametrize(
    "members",
    [
        {"pkg/../../escaped": "bad"},
        {"../escaped": "bad"},
        {"{tmp}/escaped": "bad"},
        {"pkg/link": ("link", "{tmp}"), "pkg/link/escaped": "bad"},
        {"pkg/link": ("link", "../../../../../.."), "pkg/ok": "x"},
        {"pkg/link": ("link", ".."), "pkg/ok": "x"},
    ],
    ids=["dotdot-inside", "dotdot", "absolute", "through-link", "link-out",
         "link-above-top"],
)
def test_archive_cannot_write_outside(tmp_path, prefix, members):
    members = {
        name.format(tmp=tmp_path): (
            ("link", value[1].format(tmp=tmp_path))
            if isinstance(value, tuple) else value
        )
        for name, value in members.items()
    }
    make(tmp_path, members={**members, "pkg/COPYING": "x", "pkg/hello.txt": "x"})
    failed()
    assert not list(tmp_path.rglob("escaped"))
    assert list((prefix / "src").iterdir()) == []


@pytest.mark.parametrize(
    "members, word",
    [
        ({"a/COPYING": "x", "b/hello.txt": "x"}, "2"),
        ({"a/COPYING": "x", "loose": "x"}, "2"),
        ({"COPYING": "x"}, "top folder"),
        ({}, "top folder"),
    ],
    ids=["two-folders", "folder-and-file", "no-folder", "empty"],
)
def test_archive_needs_exactly_one_top_folder(tmp_path, prefix, members, word):
    if members:
        make(tmp_path, members=members)
    else:
        source = tmp_path / "empty.tar.gz"
        digest = archive(source, {})
        make(tmp_path, source=source.as_uri(), sha256=digest)
    output = failed()
    assert "top folder" in output and word in output
    assert list((prefix / "src").iterdir()) == []


def rules(folder, **content):
    (folder / "transform.yaml").write_text(
        yaml.safe_dump({"project": "demo", **content})
    )


def replacement(new="patched", count=1):
    return [{"file": "hello.txt", "match": "hello", "replace": new,
             "expected_count": count}]


def test_transform_is_applied(tmp_path, prefix):
    folder = make(tmp_path, steps=[INSTALL.format(name="demo")
                                   + ' && cp extra.txt "$PREFIX/bin/"'])
    (folder / "files").mkdir()
    (folder / "files" / "extra.txt").write_text("extra\n")
    rules(folder, text_replacements=replacement(),
          add_files=[{"from": "files/extra.txt", "to": "extra.txt"}])
    ok()
    assert (prefix / "bin/demo.txt").read_text() == "patched\n"
    assert (prefix / "bin/extra.txt").read_text() == "extra\n"
    assert (prefix / "src/demo/hello.txt").read_text() == "patched\n"


@pytest.mark.parametrize(
    "content, word",
    [
        ({"text_replacements": replacement(count=3)}, "expected 3"),
        ({"postconditions": {"present_strings": ["not there"]}}, "not there"),
        ({"add_files": [{"from": "files/none", "to": "x"}]}, "files/none"),
        ({"remove_blocks": [{"file": "hello.txt"}]}, "KeyError"),
    ],
    ids=["count", "postcondition", "add-files", "exception"],
)
def test_failed_transform_stops_the_build(tmp_path, prefix, content, word):
    folder = make(tmp_path)
    rules(folder, **content)
    output = failed()
    log = recipe.logs_dir() / "host-demo.log"
    assert "transform" in output and word in output and str(log) in output
    assert word in log.read_text()
    assert installed(prefix) == []
    failed()  # no stamp: the next run does not skip it


def test_steps_run_in_order_with_target_environment(tmp_path, prefix, monkeypatch):
    for name in ("CFLAGS", "PKG_CONFIG_LIBDIR", "MAKEFLAGS", "SECRET_THING"):
        monkeypatch.setenv(name, "inherited")
    steps = [
        'echo first > "$PREFIX/order"',
        'echo second >> "$PREFIX/order"; pwd > "$PREFIX/cwd"',
        'env > "$PREFIX/env"; ls -A "$STAGE" > "$PREFIX/stage"',
        'false\necho not reached > "$PREFIX/after-false" || true',
    ]
    make(tmp_path, steps=steps[:3])
    ok()
    assert lines(prefix / "order") == ["first", "second"]
    assert lines(prefix / "cwd") == [str(prefix / "src/demo")]
    assert (prefix / "stage").read_text() == ""
    env = dict(line.split("=", 1) for line in lines(prefix / "env") if "=" in line)
    assert env["PREFIX"] == str(prefix)
    assert env["TARGET"] == "host"
    assert env["CC"] == "gcc" and env["CXX"] == "g++"
    assert env["HOST"] == toolchain.environment("host")["HOST"] != ""
    assert env["JOBS"] == str(len(os.sched_getaffinity(0)))
    assert env["LC_ALL"] == "C"
    assert env["HOME"] != os.environ["HOME"] and env["HOME"].startswith(str(prefix))
    assert env["TMPDIR"].startswith(str(prefix))
    assert env["STAGE"].startswith(str(prefix))
    assert "inherited" not in env.values()
    assert not {"PKG_CONFIG_LIBDIR", "MAKEFLAGS", "SECRET_THING"} & set(env)

    make(tmp_path, steps=[steps[3]])  # sh -e: a failing line ends the step
    failed()
    assert not (prefix / "after-false").exists()


def test_programs_do_not_hold_the_build_folder(tmp_path, prefix):
    code = '#include <cstdio>\nint main(void) { std::puts(__FILE__); }\n'
    make(tmp_path, members={**SOURCE, "pkg-1.0/a.cc": code,
                            "pkg-1.0/a.c": code.replace("cstdio", "stdio.h")
                                               .replace("std::", "")},
         steps=['mkdir -p "$PREFIX/bin"',
                '$CC $CFLAGS -g -o "$PREFIX/bin/c" "$PWD/a.c"',
                '$CXX $CXXFLAGS -g -o "$PREFIX/bin/cxx" "$PWD/a.cc"'])
    ok()
    for name in ("c", "cxx"):
        data = (prefix / "bin" / name).read_bytes()
        assert str(prefix).encode() not in data
        assert b"./src/demo/a.c" in data


def test_prefix_comes_before_system_libraries(tmp_path, prefix):
    make(tmp_path, "sdl2", steps=[
        'mkdir -p "$PREFIX/bin" "$PREFIX/lib/pkgconfig"',
        "printf '#!/bin/sh\\necho ours\\n' > \"$PREFIX/bin/sdl2-config\"\n"
        'chmod +x "$PREFIX/bin/sdl2-config"',
        "printf 'Name: sdl2\\nDescription: x\\nVersion: 99.1\\n'"
        ' > "$PREFIX/lib/pkgconfig/sdl2.pc"',
    ])
    make(tmp_path, needs=["sdl2"], steps=[
        'sdl2-config > "$PREFIX/config"',
        'pkg-config --modversion sdl2 > "$PREFIX/modversion"',
        'env > "$PREFIX/env"',
        'printf "%s\\n" $CMAKE_ARGS > "$PREFIX/cmake"',
    ])
    ok()
    assert lines(prefix / "config") == ["ours"]
    assert lines(prefix / "modversion") == ["99.1"]
    env = dict(line.split("=", 1) for line in lines(prefix / "env") if "=" in line)
    assert env["PATH"].split(":")[0] == str(prefix / "bin")
    assert env["PKG_CONFIG_PATH"].split(":")[0] == str(prefix / "lib/pkgconfig")
    assert env["CPPFLAGS"].split()[0] == f"-I{prefix}/include"
    assert env["LDFLAGS"].split()[0] == f"-L{prefix}/lib"
    assert env["LD_LIBRARY_PATH"].split(":")[0] == str(prefix / "lib")
    assert {
        f"-DCMAKE_INSTALL_PREFIX={prefix}",
        f"-DCMAKE_PREFIX_PATH={prefix}",
        "-DCMAKE_INSTALL_LIBDIR=lib",
    } <= set(lines(prefix / "cmake"))


def test_toolchain_values_are_added_after_the_prefix(tmp_path, prefix, monkeypatch):
    fake = {
        "CC": "/x/arm gcc", "CXX": "/x/g++", "HOST": "arm-x",
        "PATH": "/x/bin", "CFLAGS": "-mfpu=neon-vfpv4",
        "LDFLAGS": "-static-libgcc", "CPPFLAGS": "-DARM",
        "CMAKE_ARGS": "-DCMAKE_SYSTEM_NAME=Linux -DCMAKE_FIND_ROOT_PATH={prefix}",
        "PKG_CONFIG_LIBDIR": "{prefix}/lib/pkgconfig",
    }
    monkeypatch.setattr(toolchain, "environment", lambda target: dict(fake))
    make(tmp_path, steps=['env > "$PREFIX/env"'])
    ok("demo", "--target", "arm")
    arm = tmp_path / "prefix" / "arm"
    env = dict(line.split("=", 1) for line in lines(arm / "env") if "=" in line)
    assert env["TARGET"] == "arm" and env["CC"] == "/x/arm gcc"
    assert env["PATH"].split(":")[:2] == [str(arm / "bin"), "/x/bin"]
    assert env["CFLAGS"] == "-mfpu=neon-vfpv4"
    assert env["LDFLAGS"] == f"-L{arm}/lib -static-libgcc"
    assert env["CPPFLAGS"] == f"-I{arm}/include -DARM"
    assert env["PKG_CONFIG_LIBDIR"] == f"{arm}/lib/pkgconfig"
    assert env["CMAKE_ARGS"].endswith(
        f"-DCMAKE_SYSTEM_NAME=Linux -DCMAKE_FIND_ROOT_PATH={arm}"
    )
    assert not prefix.exists()


@pytest.mark.parametrize("target", ["vax"])
def test_unknown_target_is_one_line(tmp_path, target):
    make(tmp_path)
    output = failed("demo", "--target", target)
    assert len(output.strip().splitlines()) == 1
    assert "unknown target" in output and target in output


def test_bad_recipe_is_one_line(tmp_path):
    output = failed("ghost")
    assert len(output.strip().splitlines()) == 1 and "ghost" in output


@pytest.mark.parametrize("name", ["with space", "star*", "co:lon"])
def test_prefix_that_would_split_flags_is_refused(tmp_path, monkeypatch, name):
    monkeypatch.setenv("Y2_PREFIX", str(tmp_path / name))
    make(tmp_path)
    output = failed()
    assert str(tmp_path / name) in output and "space" in output
    assert not (tmp_path / name).exists()


def test_quotes_in_a_value_are_not_run_as_code(tmp_path, monkeypatch, prefix):
    monkeypatch.setattr(toolchain, "environment", lambda target: {
        "CC": '"; touch pwned; echo "', "CXX": "g++", "HOST": "x",
    })
    make(tmp_path, steps=['echo "$CC" > "$PREFIX/cc"'])
    ok()
    assert lines(prefix / "cc") == ['"; touch pwned; echo "']
    assert not list(tmp_path.rglob("pwned"))


def test_failed_step_shows_the_log_path(tmp_path, prefix):
    make(tmp_path, steps=[
        "echo earlier step",
        "i=1; while [ $i -le 30 ]; do echo line-$i; i=$((i+1)); done; "
        "echo oops >&2; exit 7",
    ])
    output = failed()
    log = recipe.logs_dir() / "host-demo.log"
    assert "step 2" in output and "exit code 7" in output and str(log) in output
    shown = output.splitlines()
    assert "line-12" in shown and "oops" in shown
    assert "line-11" not in shown
    text = log.read_text()
    assert "earlier step" in text and "line-1\n" in text and "oops" in text


def test_step_that_hangs_is_stopped(tmp_path, prefix, monkeypatch):
    monkeypatch.setattr(build, "STEP_TIMEOUT", 0.5)
    make(tmp_path, steps=["sleep 10"])
    assert "time limit" in failed()


def test_missing_license_stops_the_build(tmp_path, prefix):
    make(tmp_path, licenses=["COPYING", "docs/NOTICE"])
    assert "docs/NOTICE" in failed()
    assert installed(prefix) == []


def test_unchanged_recipe_is_not_rebuilt(tmp_path, prefix):
    count = 'echo x >> "{}"'.format(tmp_path / "count")
    make(tmp_path, steps=[count, INSTALL.format(name="demo")])
    ok()
    assert "up to date" in ok().output
    assert lines(tmp_path / "count") == ["x"]
    (prefix / "bin/demo.txt").unlink()  # a lost file is rebuilt
    ok()
    assert lines(tmp_path / "count") == ["x", "x"]
    assert (prefix / "bin/demo.txt").exists()


def test_change_in_recipe_transform_files_or_a_needed_recipe_rebuilds(
    tmp_path, monkeypatch
):
    def step(name):
        return 'echo {} >> "{}"'.format(name, tmp_path / "count")

    make(tmp_path, "lib", steps=[step("lib")])
    folder = make(tmp_path, needs=["lib"], steps=[step("demo")])
    (folder / "files").mkdir()
    (folder / "files" / "a.c").write_text("one")
    rules(folder, text_replacements=replacement())

    def built():
        (tmp_path / "count").write_text("")
        ok()
        return lines(tmp_path / "count")

    assert built() == ["lib", "demo"]
    assert built() == []
    with (folder / "recipe.yaml").open("a") as out:
        out.write("# a comment\n")
    assert built() == ["demo"]
    rules(folder, text_replacements=replacement("other"))
    assert built() == ["demo"]
    (folder / "files" / "a.c").write_text("two")
    assert built() == ["demo"]
    (folder / "files" / "sub").mkdir()
    (folder / "files" / "sub" / "b.c").write_text("new")
    assert built() == ["demo"]
    (folder / "transform.yaml").unlink()
    assert built() == ["demo"]
    make(tmp_path, "lib", steps=[step("lib"), "true"])
    assert built() == ["lib", "demo"]
    real = toolchain.environment
    monkeypatch.setattr(
        toolchain, "environment", lambda target: {**real(target), "CC": "cc"}
    )
    assert built() == ["lib", "demo"]


def test_rebuild_removes_the_old_files(tmp_path, prefix):
    make(tmp_path, "lib")
    old = ('mkdir -p "$PREFIX/share/deep/er"; echo > "$PREFIX/share/deep/er/old"; '
           'ln -s er "$PREFIX/share/deep/link"; echo > "$PREFIX/old-top"')
    make(tmp_path, needs=["lib"], steps=[old])
    ok()
    assert "old-top" in installed(prefix)
    make(tmp_path, needs=["lib"])
    ok()
    assert installed(prefix) == [
        "bin/demo.txt", "bin/lib.txt",
        "share/licenses/demo/COPYING", "share/licenses/lib/COPYING",
    ]
    assert not (prefix / "share/deep").exists()


def test_failed_build_leaves_no_files_and_no_stamp(tmp_path, prefix):
    half = 'echo > "$PREFIX/half"; test -e "{}"'.format(tmp_path / "flag")
    make(tmp_path, steps=[half])
    failed()
    assert installed(prefix) == []
    (tmp_path / "flag").touch()
    ok()
    assert "half" in installed(prefix)


def test_failed_rebuild_does_not_keep_the_old_build(tmp_path, prefix):
    make(tmp_path)
    ok()
    make(tmp_path, steps=["false"])
    failed()
    assert installed(prefix) == []
    make(tmp_path)  # back to the first recipe: it must build again
    ok()
    assert "bin/demo.txt" in installed(prefix)


def test_interrupted_build_is_cleaned_up_by_the_next(tmp_path, prefix, monkeypatch):
    make(tmp_path, steps=['echo > "$PREFIX/half"', "sleep 10"])

    class Killed(BaseException):
        pass

    real = build.run_step

    def die(command, *args, **kwargs):
        if command == "sleep 10":
            raise Killed
        return real(command, *args, **kwargs)

    # As if the process were killed: nothing gets to clean up.
    monkeypatch.setattr(build, "run_step", die)
    monkeypatch.setattr(build, "discard", lambda *args, **kwargs: None)
    with pytest.raises(Killed):
        build.build("demo")
    monkeypatch.undo()
    monkeypatch.setattr(recipe, "WORK", tmp_path / "work")
    monkeypatch.setattr(recipe, "TARGETS", tmp_path / "targets")
    monkeypatch.setenv("Y2_PREFIX", str(tmp_path / "prefix"))
    assert (prefix / "half").exists()
    make(tmp_path)
    ok()
    assert installed(prefix) == ["bin/demo.txt", "share/licenses/demo/COPYING"]


@pytest.mark.parametrize(
    "harm", ['echo mine > "$PREFIX/bin/lib.txt"', 'rm "$PREFIX/bin/lib.txt"'],
    ids=["overwrites", "deletes"],
)
def test_another_recipes_files_are_never_taken_over(tmp_path, prefix, harm):
    make(tmp_path, "lib")
    make(tmp_path, needs=["lib"], steps=[harm + '; echo > "$PREFIX/own"'])
    output = failed()
    assert "bin/lib.txt" in output and "lib" in output
    assert "own" not in installed(prefix)
    assert build.installed_files("demo", "host") == []
    make(tmp_path, needs=["lib"])
    ok()  # lib is built again, so its file is its own once more
    assert (prefix / "bin/lib.txt").read_text() == "hello\n"


def test_two_builds_in_one_prefix_take_turns(tmp_path):
    log = tmp_path / "turns"
    for name in ("one", "two"):
        make(tmp_path, name, steps=[
            f'echo start-{name} >> "{log}"; sleep 0.5; echo end-{name} >> "{log}"'
        ])
    said, errors = [], []

    def work(name):
        try:
            build.build(name, say=said.append)
        except BaseException as error:
            errors.append(error)

    threads = [threading.Thread(target=work, args=(n,)) for n in ("one", "two")]
    for thread in threads:
        thread.start()
    for thread in threads:
        thread.join(30)
    assert errors == []
    order = lines(log)
    assert [line.split("-")[0] for line in order] == ["start", "end"] * 2
    assert any("waiting" in line for line in said)


@pytest.fixture
def no_network(monkeypatch):
    """The addresses asked for. None can be reached."""
    asked = []

    def refuse(url, *args, **kwargs):
        asked.append(url)
        raise OSError("no network in this test")

    monkeypatch.setattr(build.urllib.request, "urlopen", refuse)
    return asked


def make_private(tmp_path, **changes):
    """A recipe with a private source. Return where the owner keeps the file."""
    make(tmp_path, source="private:demo.tar.gz", **changes)
    kept = recipe.WORK / "private-src" / "demo.tar.gz"
    kept.parent.mkdir(parents=True)
    kept.write_bytes((tmp_path / "demo source.tar.gz").read_bytes())
    return kept


def test_a_private_source_is_built(tmp_path, prefix, no_network):
    kept = make_private(tmp_path)
    before = kept.read_bytes()
    ok()
    assert installed(prefix) == ["bin/demo.txt", "share/licenses/demo/COPYING"]
    assert kept.read_bytes() == before
    assert not list((recipe.WORK / "dl").glob("*"))
    assert no_network == []


def test_a_private_source_with_the_wrong_hash_is_refused(
    tmp_path, prefix, no_network
):
    kept = make_private(tmp_path, sha256="0" * 64)
    before = kept.read_bytes()
    output = failed()
    assert "wrong sha256" in output and str(kept) in output
    assert "0" * 64 in output and hashlib.sha256(before).hexdigest() in output
    assert kept.read_bytes() == before  # the owner's file is never removed
    assert not (prefix / "src" / "demo").exists()
    assert installed(prefix) == []
    assert no_network == []


def test_a_missing_private_source_says_where_it_belongs(tmp_path, no_network):
    kept = make_private(tmp_path)
    data = kept.read_bytes()
    kept.unlink()
    missing = f"demo.tar.gz is not in {recipe.WORK / 'private-src'}"
    assert missing in failed()
    # A download cache that happens to hold the same bytes is not used.
    cached = recipe.WORK / "dl" / hashlib.sha256(data).hexdigest()
    cached.parent.mkdir(parents=True, exist_ok=True)
    cached.write_bytes(data)
    assert missing in failed()
    assert no_network == []
