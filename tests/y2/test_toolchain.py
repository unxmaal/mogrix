"""The ARM compiler: `mogrix y2 toolchain` and what `environment("arm")` returns."""

import hashlib
import io
import os
import subprocess
import tarfile
import threading
from pathlib import Path

import pytest
import yaml
from click.testing import CliRunner

from mogrix.y2 import build, cli, recipe, toolchain

NAME = "armv7-eabihf--glibc--stable-2026.08-1"
TRIPLET = "arm-buildroot-linux-gnueabihf"
QEMU = Path("/mnt/build/y2/bin/qemu-arm-static")
ROOTFS = Path("/mnt/build/y2/rootfs")
# What a step may run with: nothing from the owner's environment.
CLEAN = {"PATH": "/usr/bin:/bin", "LC_ALL": "C"}


@pytest.fixture
def isolated(tmp_path, monkeypatch):
    monkeypatch.setattr(recipe, "WORK", tmp_path / "work")
    monkeypatch.setattr(toolchain, "CONFIG", tmp_path / "toolchain.yaml")
    monkeypatch.setenv("Y2_PREFIX", str(tmp_path / "prefix"))


def fake_compiler(path: Path) -> None:
    path.write_text(
        "#!/bin/sh\n"
        f'if [ "$1" = "-dumpmachine" ]; then echo {TRIPLET}; exit 0; fi\n'
        "exit 1\n"
    )
    path.chmod(0o755)


def fake_toolchain(root: Path) -> Path:
    """A folder with the compilers' names, which print their triplet."""
    (root / "bin").mkdir(parents=True)
    fake_compiler(root / "bin" / "arm-linux-gcc")
    fake_compiler(root / "bin" / "arm-linux-g++")
    write_config(toolchain.CONFIG, "file:///none", "a" * 64)
    (root / toolchain.STAMP).write_text("a" * 64 + "\n")
    return root


def fake_archive(path: Path) -> None:
    """A tar.xz with the real layout in miniature: one top folder."""
    top = NAME
    with tarfile.open(path, "w:xz") as tar:
        folder = tarfile.TarInfo(top)
        folder.type = tarfile.DIRTYPE
        folder.mode = 0o755
        tar.addfile(folder)
        for name in ("arm-linux-gcc", "arm-linux-g++"):
            script = (
                "#!/bin/sh\n"
                f'if [ "$1" = "-dumpmachine" ]; then echo {TRIPLET}; exit 0; fi\n'
                "exit 1\n"
            ).encode()
            info = tarfile.TarInfo(f"{top}/bin/{name}")
            info.size = len(script)
            info.mode = 0o755
            tar.addfile(info, io.BytesIO(script))


def write_config(path: Path, url: str, sha256: str) -> None:
    path.write_text(yaml.safe_dump({"name": NAME, "url": url, "sha256": sha256}))


def run_toolchain():
    result = CliRunner().invoke(cli.y2, ["toolchain"])
    if isinstance(result.exception, NotImplementedError):
        raise result.exception
    return result


def test_wrong_hash_is_refused(isolated, tmp_path):
    archive = tmp_path / "toolchain.tar.xz"
    fake_archive(archive)
    actual = hashlib.sha256(archive.read_bytes()).hexdigest()
    write_config(toolchain.CONFIG, archive.as_uri(), "0" * 64)
    result = run_toolchain()
    assert result.exit_code == 1, result.output
    assert "0" * 64 in result.output and actual in result.output
    assert not (recipe.WORK / "toolchain").exists()


def test_environment_points_at_the_arm_compiler(isolated):
    root = fake_toolchain(recipe.WORK / "toolchain")
    env = toolchain.environment("arm")
    assert env["CC"] == str(root / "bin" / "arm-linux-gcc")
    assert env["CXX"] == str(root / "bin" / "arm-linux-g++")
    assert env["HOST"] == TRIPLET
    assert "PATH" not in env
    assert env["PKG_CONFIG_LIBDIR"] == "{prefix}/lib/pkgconfig:{prefix}/share/pkgconfig"
    cmake = env["CMAKE_ARGS"].split()
    assert {
        "-DCMAKE_SYSTEM_NAME=Linux",
        "-DCMAKE_SYSTEM_PROCESSOR=armv7l",
        "-DCMAKE_FIND_ROOT_PATH_MODE_LIBRARY=ONLY",
        "-DCMAKE_FIND_ROOT_PATH_MODE_INCLUDE=ONLY",
        "-DCMAKE_FIND_ROOT_PATH_MODE_PACKAGE=ONLY",
        "-DCMAKE_FIND_ROOT_PATH_MODE_PROGRAM=NEVER",
        f"-DCMAKE_C_COMPILER={env['CC']}",
        f"-DCMAKE_CXX_COMPILER={env['CXX']}",
    } <= set(cmake)
    assert any(part.startswith("-DCMAKE_FIND_ROOT_PATH={prefix}") for part in cmake)
    for tool in ("AR", "RANLIB", "STRIP", "NM", "OBJCOPY", "READELF"):
        assert env[tool].startswith(str(root / "bin")), tool


def test_flags_are_cortex_a7_hard_float(isolated):
    fake_toolchain(recipe.WORK / "toolchain")
    env = toolchain.environment("arm")
    flags = {"-mtune=cortex-a7", "-mfpu=neon-vfpv4", "-mfloat-abi=hard",
             "-ffile-prefix-map={prefix}=."}
    assert flags <= set(env["CFLAGS"].split())
    assert flags <= set(env["CXXFLAGS"].split())
    assert env["LDFLAGS"] == "-static-libgcc -static-libstdc++"
    assert not {"-O0", "-O1", "-O2", "-O3", "-Os", "-Og"} & set(env["CFLAGS"].split())


def offer(tmp_path: Path, name: str = "toolchain.tar.xz", extra: str = "") -> str:
    """Publish a fake compiler archive in the config. Return its hash."""
    archive = tmp_path / name
    fake_archive(archive)
    if extra:  # xz allows padding in fours, which changes only the hash
        with archive.open("ab") as out:
            out.write(b"\0" * 4)
    digest = hashlib.sha256(archive.read_bytes()).hexdigest()
    write_config(toolchain.CONFIG, archive.as_uri(), digest)
    return digest


def test_install_then_again_does_nothing(isolated, tmp_path, monkeypatch):
    offer(tmp_path)
    assert run_toolchain().exit_code == 0
    assert toolchain.environment("arm")["HOST"] == TRIPLET

    def never(*args):
        raise AssertionError("unpacked again")

    monkeypatch.setattr(build, "_unpack", never)
    result = run_toolchain()
    assert result.exit_code == 0 and "already installed" in result.output


def test_new_hash_replaces_the_compiler_and_rebuilds(isolated, tmp_path):
    first = offer(tmp_path)
    assert run_toolchain().exit_code == 0
    before = toolchain.environment("arm")
    (recipe.WORK / "toolchain" / "old-file").touch()
    second = offer(tmp_path, "new.tar.xz", extra="x")
    assert first != second
    with pytest.raises(toolchain.ToolchainError, match="mogrix y2 toolchain"):
        toolchain.environment("arm")  # never build with the wrong compiler
    assert run_toolchain().exit_code == 0
    assert not (recipe.WORK / "toolchain" / "old-file").exists()
    # These values are in the rebuild key, so apps are built again.
    assert toolchain.environment("arm") != before


@pytest.mark.parametrize("installed", [False, True])
def test_stopped_install_is_not_taken_for_whole(
    isolated, tmp_path, monkeypatch, installed
):
    offer(tmp_path)
    if installed:
        assert run_toolchain().exit_code == 0
        offer(tmp_path, "new.tar.xz", extra="x")

    class Killed(BaseException):
        pass

    def die(archive, folder):
        (folder / "bin").mkdir(parents=True)
        fake_compiler(folder / "bin" / "arm-linux-gcc")
        raise Killed

    with monkeypatch.context() as patch:
        patch.setattr(build, "_unpack", die)
        with pytest.raises(Killed):
            toolchain.install(say=lambda text: None)
    assert (recipe.WORK / "toolchain").exists() == installed
    with pytest.raises(toolchain.ToolchainError):
        toolchain.environment("arm")
    assert run_toolchain().exit_code == 0
    assert toolchain.environment("arm")["HOST"] == TRIPLET
    left = {path.name for path in recipe.WORK.iterdir()}
    assert left == {"dl", "toolchain", "toolchain.lock"}


def test_missing_compiler_is_one_line_with_the_command(isolated):
    write_config(toolchain.CONFIG, "file:///none", "a" * 64)
    with pytest.raises(toolchain.ToolchainError) as error:
        toolchain.environment("arm")
    assert "uv run mogrix y2 toolchain" in str(error.value)
    assert len(str(error.value).splitlines()) == 1


def test_two_installs_take_turns(isolated, tmp_path, monkeypatch):
    offer(tmp_path)
    waiting, unpacked, said, errors = threading.Event(), [], [], []
    real = build._unpack

    def slow(archive, folder):
        unpacked.append(folder)
        waiting.wait(10)
        real(archive, folder)

    def say(text):
        said.append(text)
        if "waiting" in text:
            waiting.set()

    def work():
        try:
            toolchain.install(say=say)
        except BaseException as error:
            errors.append(error)

    monkeypatch.setattr(build, "_unpack", slow)
    threads = [threading.Thread(target=work) for _ in range(2)]
    for thread in threads:
        thread.start()
    for thread in threads:
        thread.join(30)
    assert errors == [] and len(unpacked) == 1
    assert any("already installed" in text for text in said)


@pytest.mark.slow
def test_hello_world_runs_under_qemu(tmp_path, monkeypatch):
    """The real compiler: C and C++ hello, a CMake library, and a recipe."""
    env = toolchain.environment("arm")  # one line if the compiler is missing
    for path in (QEMU, ROOTFS):
        if not path.exists():
            pytest.fail(f"{path} is missing; the slow test needs it")
    flags = env["CFLAGS"].split()
    readelf = env["READELF"]

    def compile_(compiler: str, source: Path, output: Path) -> None:
        subprocess.run(
            [compiler, *flags, *env["LDFLAGS"].split(), "-o", str(output), str(source)],
            check=True, env=CLEAN, timeout=120, capture_output=True,
        )

    def run(binary: Path) -> str:
        done = subprocess.run(
            [str(QEMU), "-L", str(ROOTFS), str(binary)],
            capture_output=True, text=True, timeout=30, check=True,
        )
        return done.stdout

    def check_binary(binary: Path) -> None:
        header = subprocess.run(
            [readelf, "-h", str(binary)], capture_output=True, text=True, check=True,
        ).stdout
        assert "ELF32" in header and "ARM" in header
        assert "hard-float ABI" in header
        needed = subprocess.run(
            [readelf, "-d", str(binary)], capture_output=True, text=True, check=True,
        ).stdout
        assert "libstdc++" not in needed and "libgcc_s" not in needed

    c_source = tmp_path / "hello.c"
    c_source.write_text(
        '#include <stdio.h>\nint main(void) { puts("hello from C"); return 0; }\n'
    )
    c_binary = tmp_path / "hello_c"
    compile_(env["CC"], c_source, c_binary)
    check_binary(c_binary)
    assert run(c_binary) == "hello from C\n"

    cxx_source = tmp_path / "hello.cc"
    cxx_source.write_text(
        "#include <cstdio>\n#include <stdexcept>\n"
        "int main() {\n"
        "  try { throw std::runtime_error(\"boom\"); }\n"
        "  catch (const std::exception &) { std::puts(\"hello from C++\"); }\n"
        "  return 0;\n}\n"
    )
    cxx_binary = tmp_path / "hello_cxx"
    compile_(env["CXX"], cxx_source, cxx_binary)
    check_binary(cxx_binary)
    assert run(cxx_binary) == "hello from C++\n"

    # A CMake project with a shared library that uses the sysroot's libm.
    prefix = tmp_path / "prefix" / "arm"
    source = tmp_path / "greet"
    source.mkdir()
    (source / "CMakeLists.txt").write_text(
        "cmake_minimum_required(VERSION 3.16)\n"
        "project(greet C)\n"
        "find_library(MATH_LIB m REQUIRED)\n"
        "add_library(greet SHARED greet.c)\n"
        "target_link_libraries(greet PRIVATE ${MATH_LIB})\n"
        "install(TARGETS greet LIBRARY DESTINATION lib)\n"
    )
    (source / "greet.c").write_text(
        "#include <math.h>\nint greet(void) { return (int)sqrt(16.0); }\n"
    )
    cmake_args = [
        part.replace("{prefix}", str(prefix)) for part in env["CMAKE_ARGS"].split()
    ]
    build_dir = tmp_path / "greet-build"
    subprocess.run(
        ["cmake", "-S", str(source), "-B", str(build_dir), *cmake_args,
         f"-DCMAKE_INSTALL_PREFIX={prefix}"],
        check=True, env=CLEAN, timeout=300, capture_output=True,
    )
    subprocess.run(
        ["cmake", "--build", str(build_dir), "--parallel", "4"],
        check=True, env=CLEAN, timeout=300, capture_output=True,
    )
    library = build_dir / "libgreet.so"
    assert library.is_file()
    check_binary(library)

    # A recipe through `mogrix y2 build` for arm, into a temporary prefix.
    monkeypatch.setattr(recipe, "TARGETS", tmp_path / "targets")
    monkeypatch.setenv("Y2_PREFIX", str(tmp_path / "prefix"))
    archive = tmp_path / "demo source.tar.gz"
    with tarfile.open(archive, "w:gz") as tar:
        for name, text in {
            "demo-1.0/hello.c": c_source.read_text(),
            "demo-1.0/COPYING": "licence text\n",
        }.items():
            data = text.encode()
            info = tarfile.TarInfo(name)
            info.size = len(data)
            tar.addfile(info, io.BytesIO(data))
    digest = hashlib.sha256(archive.read_bytes()).hexdigest()
    folder = recipe.TARGETS / "demo"
    folder.mkdir(parents=True)
    (folder / "recipe.yaml").write_text(yaml.safe_dump({
        "name": "demo",
        "version": "1.0",
        "source": archive.as_uri(),
        "sha256": digest,
        "steps": [
            'mkdir -p "$PREFIX/bin" && $CC $CFLAGS $LDFLAGS -o "$PREFIX/bin/demo" hello.c',
        ],
        "licenses": ["COPYING"],
    }))
    result = CliRunner().invoke(cli.y2, ["build", "demo", "--target", "arm"])
    if isinstance(result.exception, NotImplementedError):
        raise result.exception
    assert result.exit_code == 0, result.output + repr(result.exception)
    built = tmp_path / "prefix" / "arm" / "bin" / "demo"
    check_binary(built)
    assert run(built) == "hello from C\n"
