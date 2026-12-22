"""`elfcheck.check`: what an app folder's programs and libraries need."""

import os
import shutil
import subprocess
from pathlib import Path

import pytest

from mogrix.y2 import elfcheck, toolchain

HELLO = '#include <stdio.h>\nint main(void) { puts("hello"); return 0; }\n'
GREET = "#include <math.h>\nint greet(void) { return (int)sqrt(16.0); }\n"
USE_GREET = "int greet(void);\nint main(void) { return greet(); }\n"
CXX_THROW = (
    "#include <stdexcept>\n"
    "int main() { try { throw std::runtime_error(\"x\"); }\n"
    "catch (const std::exception &) { return 0; } }\n"
)
NO_LIBC = "int soft_value(void) { return 1; }\n"
PRIVATE_MAP = "GLIBC_PRIVATE { global: pv_sym; local: *; };\n"
PRIVATE_LIB = "int pv_sym(void) { return 2; }\n"
PRIVATE_USE = "int pv_sym(void);\nint main(void) { return pv_sym(); }\n"
# Two runpath entries by build folder, used to tell apart the refusals.
BUILD_PATH = "/mnt/build/y2/prefix/host/lib"
BAD_RUNPATHS = ["/usr/lib", "lib", "$LIB/x", "$ORIGIN/../../x"]


def _run(argv, what):
    try:
        subprocess.run(argv, check=True, capture_output=True, text=True, timeout=300)
    except subprocess.CalledProcessError as error:
        pytest.fail(f"{what} failed: {error.stderr}")


@pytest.fixture(scope="session")
def built(tmp_path_factory):
    """Small programs for every case, compiled once for the whole run."""
    out = tmp_path_factory.mktemp("elf-programs")
    env = toolchain.environment("arm")
    cc, cxx = env["CC"], env["CXX"]
    flags = env["CFLAGS"].split()
    static = env["LDFLAGS"].split()

    def source(name, text):
        path = out / name
        path.write_text(text)
        return path

    hello_c = source("hello.c", HELLO)
    greet_c = source("greet.c", GREET)
    use_c = source("use.c", USE_GREET)
    cxx_cc = source("cxx.cc", CXX_THROW)
    nolibc_c = source("nolibc.c", NO_LIBC)
    pv_map = source("pv.map", PRIVATE_MAP)
    pv_c = source("pvlib.c", PRIVATE_LIB)
    pvuse_c = source("pvuse.c", PRIVATE_USE)

    programs = {}
    _run([cc, *flags, *static, "-o", str(out / "hello_arm"), str(hello_c)], "arm hello")
    programs["arm_hello"] = out / "hello_arm"
    _run([cc, *flags, "-shared", "-fPIC", "-Wl,-soname,libgreet.so.1",
          "-o", str(out / "libgreet.so.1"), str(greet_c), "-lm"], "arm greet library")
    programs["arm_greet"] = out / "libgreet.so.1"
    _run([cc, *flags, "-o", str(out / "use_arm"), str(use_c), f"-L{out}",
          "-l:libgreet.so.1", "-Wl,-rpath,$ORIGIN"], "arm program using greet")
    programs["arm_use"] = out / "use_arm"
    _run([cxx, *flags, "-o", str(out / "cxx_arm"), str(cxx_cc)], "arm C++ program")
    programs["arm_cxx"] = out / "cxx_arm"
    _run([cc, *flags, "-shared", "-nostdlib", "-mfloat-abi=soft",
          "-o", str(out / "libsoft.so"), str(nolibc_c)], "arm soft-float library")
    programs["arm_soft"] = out / "libsoft.so"
    _run([cc, *flags, *static, "-Wl,--dynamic-linker=/lib/ld-linux.so.3",
          "-o", str(out / "interp_arm"), str(hello_c)], "arm program, other interpreter")
    programs["arm_interp"] = out / "interp_arm"

    _run(["gcc", "-o", str(out / "hello_host"), str(hello_c)], "host hello")
    programs["host_hello"] = out / "hello_host"
    _run(["gcc", "-o", str(out / "rpath_host"), str(hello_c),
          f"-Wl,-rpath,{BUILD_PATH}"], "host program with build path")
    programs["host_build_path"] = out / "rpath_host"
    _run(["gcc", "-o", str(out / "origin_host"), str(hello_c),
          "-Wl,-rpath,$ORIGIN/../lib"], "host program with origin")
    programs["host_origin"] = out / "origin_host"
    for index, entry in enumerate(BAD_RUNPATHS):
        path = out / f"runpath_{index}"
        _run(["gcc", "-o", str(path), str(hello_c), f"-Wl,-rpath,{entry}"],
             f"host program with runpath {entry}")
        programs[f"runpath {entry}"] = path

    _run(["gcc", "-shared", "-fPIC", "-Wl,-soname,libpv.so.1",
          f"-Wl,--version-script={pv_map}", "-o", str(out / "libpv.so.1"),
          str(pv_c)], "host library with GLIBC_PRIVATE")
    programs["host_private_lib"] = out / "libpv.so.1"
    _run(["gcc", "-o", str(out / "pvuse_host"), str(pvuse_c), f"-L{out}",
          "-l:libpv.so.1"], "host program using GLIBC_PRIVATE")
    programs["host_private"] = out / "pvuse_host"
    return programs


def app_with(tmp_path, files):
    """A folder `app` holding each file. A Path is copied, text is written."""
    app = tmp_path / "app"
    for rel, content in files.items():
        target = app / rel
        target.parent.mkdir(parents=True, exist_ok=True)
        if isinstance(content, Path):
            shutil.copy2(content, target)
        elif isinstance(content, bytes):
            target.write_bytes(content)
        else:
            target.write_text(content)
    return app


def refusal(app, arch, max_glibc="2.44") -> str:
    with pytest.raises(elfcheck.ElfError) as error:
        elfcheck.check(app, arch, max_glibc=max_glibc)
    return str(error.value)


def test_allowed_lists_are_the_firmware_libraries():
    assert elfcheck.ALLOWED_ARMV7HF == {
        "libc.so.6", "libm.so.6", "libpthread.so.0", "libdl.so.2", "librt.so.1",
        "ld-linux-armhf.so.3",
    }
    assert elfcheck.ALLOWED_X86_64 == {
        "libc.so.6", "libm.so.6", "libpthread.so.0", "libdl.so.2", "librt.so.1",
        "ld-linux-x86-64.so.2", "libstdc++.so.6", "libgcc_s.so.1",
    }


def test_good_arm_program(tmp_path, built):
    app = app_with(tmp_path, {"bin/hello": built["arm_hello"]})
    elfcheck.check(app, "armv7hf")


def test_wrong_architecture_is_refused(tmp_path, built):
    app = app_with(tmp_path, {"bin/hello": built["arm_hello"]})
    message = refusal(app, "x86_64")
    assert "bin/hello: machine is 'ARM'" in message


def test_good_host_program(tmp_path, built):
    app = app_with(tmp_path, {"bin/hello": built["host_hello"]})
    elfcheck.check(app, "x86_64")


def test_unlisted_library_is_refused_and_named(tmp_path, built):
    app = app_with(tmp_path, {"bin/cxx": built["arm_cxx"]})
    message = refusal(app, "armv7hf")
    assert "bin/cxx" in message and "libstdc++.so.6" in message


def test_library_in_the_bundle_is_accepted(tmp_path, built):
    app = app_with(tmp_path, {
        "bin/use": built["arm_use"],
        "lib/libgreet.so.1": built["arm_greet"],
    })
    elfcheck.check(app, "armv7hf")


def test_too_new_glibc_is_refused(tmp_path, built):
    app = app_with(tmp_path, {"bin/hello": built["arm_hello"]})
    message = refusal(app, "armv7hf", max_glibc="2.33")
    assert "bin/hello" in message and "GLIBC_2.34" in message


def test_build_paths_in_rpath_are_refused(tmp_path, built):
    app = app_with(tmp_path, {"bin/hello": built["host_build_path"]})
    message = refusal(app, "x86_64")
    assert "bin/hello" in message and BUILD_PATH in message


def test_missing_library_in_bundle_is_refused(tmp_path, built):
    app = app_with(tmp_path, {"bin/use": built["arm_use"]})
    message = refusal(app, "armv7hf")
    assert "bin/use" in message and "libgreet.so.1" in message


def test_glibc_versions_compare_as_numbers(tmp_path, built):
    app = app_with(tmp_path, {"bin/hello": built["arm_hello"]})
    # GLIBC_2.34 is above 2.4 as a number, though "2.34" sorts before "2.4".
    assert "GLIBC_2.34" in refusal(app, "armv7hf", max_glibc="2.4")
    elfcheck.check(app, "armv7hf", max_glibc="2.34")


def test_glibc_private_is_refused(tmp_path, built):
    app = app_with(tmp_path, {
        "bin/pvuse": built["host_private"],
        "lib/libpv.so.1": built["host_private_lib"],
    })
    message = refusal(app, "x86_64")
    assert "bin/pvuse" in message and "GLIBC_PRIVATE" in message


def test_wrong_interpreter_is_refused(tmp_path, built):
    app = app_with(tmp_path, {"bin/interp": built["arm_interp"]})
    message = refusal(app, "armv7hf")
    assert "bin/interp" in message and "/lib/ld-linux.so.3" in message


def test_soft_float_arm_library_is_refused(tmp_path, built):
    app = app_with(tmp_path, {"lib/libsoft.so": built["arm_soft"]})
    message = refusal(app, "armv7hf")
    assert "lib/libsoft.so" in message and "soft" in message


def test_origin_inside_the_folder_is_accepted(tmp_path, built):
    app = app_with(tmp_path, {
        "bin/origin": built["host_origin"],
        "lib/.keep": "",
    })
    elfcheck.check(app, "x86_64")


@pytest.mark.parametrize("entry", BAD_RUNPATHS)
def test_runpath_outside_origin_is_refused(tmp_path, built, entry):
    app = app_with(tmp_path, {"bin/runpath": built[f"runpath {entry}"]})
    message = refusal(app, "x86_64")
    assert "bin/runpath" in message and entry in message


def test_damaged_elf_is_reported_not_crashed(tmp_path):
    app = app_with(tmp_path, {"bin/damaged": b"\x7fELF" + os.urandom(40)})
    message = refusal(app, "x86_64")
    assert "bin/damaged: readelf" in message


def test_elf_is_found_by_magic_not_by_name(tmp_path, built):
    app = app_with(tmp_path, {
        "share/tool": built["host_hello"],
        "lib/libnotes.so": "not a library\n",
        "docs/readme.elf": "text\n",
    })
    message = refusal(app, "armv7hf")
    assert "share/tool" in message
    assert "libnotes" not in message and "readme" not in message


def test_link_out_of_the_folder_is_not_followed(tmp_path, built):
    app = app_with(tmp_path, {"bin/hello": built["arm_hello"]})
    (app / "bin" / "evil").symlink_to("/usr/bin/readelf")
    message = refusal(app, "armv7hf")
    assert "bin/evil" in message
    assert "/usr/bin/readelf" not in message


def test_link_to_a_plain_file_is_refused(tmp_path, built):
    app = app_with(tmp_path, {"bin/hello": built["arm_hello"], "share/a": "text"})
    (app / "share" / "b").symlink_to("a")
    assert "share/b: is a link" in refusal(app, "armv7hf")


def test_every_problem_is_reported_on_its_own_line(tmp_path, built):
    app = app_with(tmp_path, {
        "bin/a": built["host_hello"],
        "bin/b": built["arm_cxx"],
    })
    lines = refusal(app, "armv7hf").splitlines()
    assert any(line.startswith("bin/a") for line in lines)
    assert any(line.startswith("bin/b") for line in lines)


def test_folder_without_an_elf_file_is_an_error(tmp_path):
    app = app_with(tmp_path, {"README.txt": "nothing here\n"})
    assert "ELF" in refusal(app, "armv7hf")


def test_unknown_architecture_is_an_error(tmp_path, built):
    app = app_with(tmp_path, {"bin/hello": built["arm_hello"]})
    with pytest.raises(elfcheck.ElfError):
        elfcheck.check(app, "mips")
