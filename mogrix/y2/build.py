"""Build recipes into a prefix.

What a recipe installed is found by comparing the prefix before and after its
steps, so a step may write into $PREFIX directly or go through $STAGE. The
list is kept in <prefix>/.y2/records/<name>.json with the rebuild key. It is
used to remove the old files before a rebuild and after a failed build.
<prefix>/.y2/pending.json holds the "before" picture while steps run, so that
the next build can clean up after one that was killed.
"""

from __future__ import annotations

import contextlib
import fcntl
import hashlib
import http.client
import json
import logging
import os
import shutil
import signal
import stat
import subprocess
import tarfile
import urllib.request
import zlib
from pathlib import Path

from mogrix.source_transform import transform_project
from mogrix.text_transforms import TransformStats
from mogrix.y2 import recipe as recipes
from mogrix.y2 import toolchain

# Seconds one step may take.
STEP_TIMEOUT = 2 * 60 * 60
# Seconds a download may stall.
DOWNLOAD_TIMEOUT = 60
# Folders at the top of a prefix that are not installed files.
_NOT_INSTALLED = ("src", ".y2")


class BuildError(Exception):
    pass


def build(name: str, target: str = "host", say=print) -> Path:
    """Build a recipe and what it needs. Return the target's prefix."""
    tool = toolchain.environment(target)
    wanted = recipes.order(name)
    prefix = recipes.prefix_dir(target)
    if any(c.isspace() or c in "*?[:" for c in str(prefix)):
        raise BuildError(
            f"the prefix '{prefix}' cannot contain a space, ':', '*', '?' or '[': "
            "compiler and CMake flags would be split"
        )
    keys: dict[str, str] = {}
    for one in wanted:
        keys[one.name] = _key(one, target, tool, keys)

    (prefix / ".y2" / "records").mkdir(parents=True, exist_ok=True)
    with _lock(prefix, say):
        discard(prefix)  # whatever a killed build left behind
        for one in wanted:
            _build_one(one, keys[one.name], target, tool, prefix, say)
    return prefix


def installed_files(name: str, target: str) -> list[str]:
    """What a built recipe installed, relative to the prefix."""
    record = _read_record(recipes.prefix_dir(target), name)
    return record["files"] if record else []


@contextlib.contextmanager
def _lock(prefix: Path, say):
    with open(prefix / ".y2" / "lock", "w") as handle:
        try:
            fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            say(f"waiting for another build in {prefix} ...")
            fcntl.flock(handle, fcntl.LOCK_EX)
        yield


def _key(one: recipes.Recipe, target: str, tool: dict, keys: dict) -> str:
    """A hash of everything whose change must rebuild this recipe."""
    digest = hashlib.sha256()

    def add(*parts: str | bytes) -> None:
        for part in parts:
            data = part.encode() if isinstance(part, str) else part
            digest.update(f"{len(data)}:".encode() + data)

    add(target, json.dumps(tool, sort_keys=True))
    add("recipe", (one.folder / "recipe.yaml").read_bytes())
    rules = one.folder / "transform.yaml"
    if rules.exists():
        add("transform", rules.read_bytes())
    for path in sorted((one.folder / "files").rglob("*")):
        relative = path.relative_to(one.folder).as_posix()
        if path.is_symlink():
            add("link", relative, os.readlink(path))
        elif path.is_file():
            add("file", relative, str(path.stat().st_mode & 0o111), path.read_bytes())
    for need in one.needs:
        add("needs", need, keys[need])
    return digest.hexdigest()


def _record_path(prefix: Path, name: str) -> Path:
    return prefix / ".y2" / "records" / f"{name}.json"


def _read_record(prefix: Path, name: str) -> dict | None:
    try:
        return json.loads(_record_path(prefix, name).read_text())
    except FileNotFoundError:
        return None


def _write_json(path: Path, data: dict) -> None:
    part = path.with_name(path.name + ".part")
    part.write_text(json.dumps(data))
    os.replace(part, path)


def _owned_by_others(prefix: Path, name: str) -> dict[str, str]:
    """Installed path -> the other recipe that installed it."""
    owned = {}
    for path in (prefix / ".y2" / "records").glob("*.json"):
        if path.stem != name:
            for file in json.loads(path.read_text())["files"]:
                owned[file] = path.stem
    return owned


def _snapshot(prefix: Path) -> dict[str, list | str]:
    """Every installed path, with enough about it to see a change."""
    found: dict[str, list | str] = {}
    for folder, dirs, files in os.walk(prefix):
        if folder == str(prefix):
            dirs[:] = [d for d in dirs if d not in _NOT_INSTALLED]
        for name in dirs + files:
            path = os.path.join(folder, name)
            info = os.lstat(path)
            found[os.path.relpath(path, prefix)] = (
                "dir" if stat.S_ISDIR(info.st_mode) else
                [info.st_mode, info.st_size, info.st_mtime_ns,
                 info.st_ctime_ns, info.st_ino]
            )
    return found


def _changes(prefix: Path, name: str, before: dict):
    """(files, folders) a build added, and others' files it changed or removed."""
    now = _snapshot(prefix)
    owned = _owned_by_others(prefix, name)
    files, folders = [], []
    for path, seen in now.items():
        if before.get(path) == seen or path in owned:
            continue
        if seen != "dir":
            files.append(path)
        elif path not in before:
            folders.append(path)
    harmed = {
        path: owner for path, owner in owned.items()
        if path in before and now.get(path) != before[path]
    }
    return sorted(files), sorted(folders), harmed


def _delete(prefix: Path, name: str, files: list, folders: list) -> None:
    """Remove installed files, never another recipe's, then emptied folders."""
    owned = _owned_by_others(prefix, name)
    for path in files:
        if path not in owned:
            with contextlib.suppress(FileNotFoundError, IsADirectoryError):
                os.unlink(prefix / path)
    for path in sorted(folders, key=len, reverse=True):
        with contextlib.suppress(OSError):  # not empty: something else uses it
            os.rmdir(prefix / path)


def _remove(prefix: Path, name: str) -> None:
    """Uninstall what a recipe's last build installed."""
    record = _read_record(prefix, name)
    if record:
        _delete(prefix, name, record["files"], record["folders"])
        _record_path(prefix, name).unlink()


def discard(prefix: Path) -> None:
    """Undo the install of a build that did not finish, if there is one."""
    pending = prefix / ".y2" / "pending.json"
    try:
        data = json.loads(pending.read_text())
    except FileNotFoundError:
        return
    files, folders, harmed = _changes(prefix, data["name"], data["before"])
    _delete(prefix, data["name"], files, folders)
    # A recipe whose files were touched must be built again.
    for owner in set(harmed.values()):
        record = _read_record(prefix, owner)
        _write_json(_record_path(prefix, owner), {**record, "key": None})
    pending.unlink()


def _build_one(one, key, target, tool, prefix: Path, say) -> None:
    source = prefix / "src" / one.name
    record = _read_record(prefix, one.name)
    if (
        record and record["key"] == key and source.is_dir()
        and all(os.path.lexists(prefix / f) for f in record["files"])
    ):
        say(f"{one.name}: up to date")
        return

    _remove(prefix, one.name)
    if source.exists():
        shutil.rmtree(source)
    logs = recipes.logs_dir()
    logs.mkdir(parents=True, exist_ok=True)
    log_path = logs / f"{target}-{one.name}.log"
    say(f"{one.name}: building for {target} (log: {log_path})")

    with open(log_path, "wb") as log:
        try:
            _unpack(_fetch(one), source)
            _transform(one, source, log)
            for license in one.licenses:
                _license_file(source, license)
            _install(one, key, target, tool, prefix, source, log)
        except (BuildError, OSError) as error:
            log.write(f"\n{error}\n".encode())
            raise BuildError(f"{one.name}: {error}\nlog: {log_path}") from None
    say(f"{one.name}: installed into {prefix}")


def _hash(path: Path) -> str:
    with open(path, "rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def _wrong_hash(source: str | Path, expected: str, found: str) -> BuildError:
    return BuildError(
        f"wrong sha256 for {source}\nexpected {expected}\nfound    {found}"
    )


def _private_source(one: recipes.Recipe) -> Path:
    """The owner's file. It is only read, and nothing is downloaded."""
    path = one.archive
    if not path.is_file():
        raise BuildError(f"{path.name} is not in {path.parent}; put it there")
    found = _hash(path)
    if found != one.sha256:
        raise _wrong_hash(path, one.sha256, found)
    return path


def _fetch(one: recipes.Recipe) -> Path:
    """The source archive, with the right hash.

    It is the owner's file, or comes from the download cache or its URL.
    """
    if one.private:
        return _private_source(one)
    cached = one.archive
    cached.parent.mkdir(parents=True, exist_ok=True)
    part = cached.with_name(f".{one.sha256}.{os.getpid()}.part")
    try:
        if not cached.exists():
            try:
                with urllib.request.urlopen(
                    one.source, timeout=DOWNLOAD_TIMEOUT
                ) as reply, open(part, "wb") as out:
                    shutil.copyfileobj(reply, out)
            except (
                OSError, ValueError, http.client.HTTPException,
            ) as error:
                raise BuildError(f"cannot download {one.source}: {error}") from None
        found = _hash(part if part.exists() else cached)
        if found != one.sha256:
            cached.unlink(missing_ok=True)  # so that a retry downloads again
            raise _wrong_hash(one.source, one.sha256, found)
        if part.exists():
            os.replace(part, cached)
    finally:
        part.unlink(missing_ok=True)
    return cached


def _inside(path: str | Path, folder: str | Path) -> bool:
    folder = os.path.realpath(folder)
    return os.path.commonpath([folder, os.path.realpath(path)]) == folder


def _unpack(archive: Path, source: Path) -> None:
    """Unpack the archive's one top folder as `source`, or nothing at all."""
    source.parent.mkdir(parents=True, exist_ok=True)
    temporary = source.with_name(f".{source.name}.unpack")
    shutil.rmtree(temporary, ignore_errors=True)
    temporary.mkdir()
    try:
        try:
            with tarfile.open(archive) as tar:
                for member in tar:
                    if member.name.startswith("/") or ".." in member.name.split("/"):
                        raise BuildError(f"unsafe name in archive: {member.name}")
                tar.extractall(temporary, filter="data")
        except (tarfile.TarError, OSError, EOFError, zlib.error) as error:
            raise BuildError(f"cannot unpack the source: {error}") from None
        entries = sorted(os.listdir(temporary))
        top = temporary / entries[0] if len(entries) == 1 else None
        if top is None or top.is_symlink() or not top.is_dir():
            raise BuildError(
                "the source archive must have exactly one top folder; it has "
                f"{len(entries)} entries: {', '.join(entries[:5])}"
            )
        for folder, dirs, files in os.walk(top):
            for name in dirs + files:
                path = os.path.join(folder, name)
                if os.path.islink(path) and not _inside(path, top):
                    raise BuildError(
                        "a link in the source leads outside it: "
                        f"{os.path.relpath(path, top)}"
                    )
        os.rename(top, source)
    finally:
        shutil.rmtree(temporary, ignore_errors=True)


def _transform(one: recipes.Recipe, source: Path, log) -> None:
    """Apply the recipe's transform.yaml, if it has one."""
    rules = one.folder / "transform.yaml"
    if not rules.exists():
        return
    log.write(f"== transform {rules}\n".encode())
    log.flush()
    logger = logging.getLogger("mogrix")
    handler = logging.FileHandler(log.name)
    level = logger.level
    logger.addHandler(handler)
    logger.setLevel(logging.INFO)
    stats = TransformStats()
    try:
        _, checks_passed = transform_project(
            str(rules), source_override=str(source), stats=stats
        )
    except Exception as error:
        raise BuildError(
            f"transform failed: {type(error).__name__}: {error}"
        ) from None
    finally:
        logger.removeHandler(handler)
        logger.setLevel(level)
        handler.close()
        log.seek(0, os.SEEK_END)  # the handler wrote behind our back
    if stats.errors:
        errors = "\n".join(str(error) for error in stats.errors)
        raise BuildError(f"transform failed:\n{errors}")
    if not checks_passed:
        failures = "\n".join(
            message
            for message in Path(log.name).read_text(errors="replace").splitlines()
            if message.lstrip().startswith("FAIL")
        )
        raise BuildError(f"transform failed: postconditions\n{failures}")


def _license_file(source: Path, license: str) -> Path:
    path = source / license
    if not path.is_file() or not _inside(path, source):
        raise BuildError(f"licence file not found in the source: {license}")
    return path


def _join(separator: str, *parts: str | None) -> str:
    return separator.join(part for part in parts if part)


def _step_environment(target, tool, prefix: Path, work: Path) -> dict[str, str]:
    """The whole environment of a step: nothing is inherited."""
    env = {name: value.replace("{prefix}", str(prefix)) for name, value in tool.items()}
    env["PATH"] = _join(":", f"{prefix}/bin", env.get("PATH"), toolchain.SYSTEM_PATH)
    env["PKG_CONFIG_PATH"] = _join(
        ":", f"{prefix}/lib/pkgconfig", f"{prefix}/share/pkgconfig",
        env.get("PKG_CONFIG_PATH"),
    )
    # So that programs that configure builds and runs find our libraries.
    env["LD_LIBRARY_PATH"] = _join(":", f"{prefix}/lib", env.get("LD_LIBRARY_PATH"))
    env["CPPFLAGS"] = _join(" ", f"-I{prefix}/include", env.get("CPPFLAGS"))
    env["LDFLAGS"] = _join(" ", f"-L{prefix}/lib", env.get("LDFLAGS"))
    env["CMAKE_ARGS"] = _join(
        " ",
        f"-DCMAKE_INSTALL_PREFIX={prefix}",
        "-DCMAKE_INSTALL_LIBDIR=lib",
        f"-DCMAKE_PREFIX_PATH={prefix}",
        env.get("CMAKE_ARGS"),
    )
    env.update(
        PREFIX=str(prefix),
        TARGET=target,
        STAGE=str(work / "stage"),
        JOBS=str(len(os.sched_getaffinity(0))),
        HOME=str(work / "home"),
        TMPDIR=str(work / "tmp"),
        LC_ALL="C",
    )
    return env


def run_step(command: str, env: dict, cwd: Path, log) -> int:
    """Run one shell step, writing to the log. Leave no process behind."""
    process = subprocess.Popen(
        ["/bin/sh", "-e", "-c", command],
        env=env, cwd=cwd, stdin=subprocess.DEVNULL, stdout=log,
        stderr=subprocess.STDOUT, start_new_session=True,
    )
    try:
        return process.wait(timeout=STEP_TIMEOUT)
    finally:
        with contextlib.suppress(ProcessLookupError):
            os.killpg(process.pid, signal.SIGKILL)
        process.wait(timeout=30)


def _run_steps(one, env, source: Path, log) -> None:
    for number, command in enumerate(one.steps, 1):
        log.write(f"== step {number}: {command}\n".encode())
        log.flush()
        start = log.tell()
        try:
            code = run_step(command, env, source, log)
            problem = f"exit code {code}" if code else None
        except subprocess.TimeoutExpired:
            problem = f"over the time limit of {STEP_TIMEOUT} seconds"
        log.seek(0, os.SEEK_END)
        if problem:
            with open(log.name, "rb") as written:
                written.seek(start)
                last = written.read().decode(errors="replace").splitlines()[-20:]
            raise BuildError(
                "\n".join([f"step {number} failed, {problem}: {command}", *last])
            )


def _install(one, key, target, tool, prefix: Path, source: Path, log) -> None:
    """Run the steps and record what they installed."""
    work = prefix / ".y2" / "work" / one.name
    shutil.rmtree(work, ignore_errors=True)
    for scratch in ("stage", "home", "tmp"):
        (work / scratch).mkdir(parents=True)
    env = _step_environment(target, tool, prefix, work)
    before = _snapshot(prefix)
    _write_json(prefix / ".y2" / "pending.json", {"name": one.name, "before": before})
    try:
        _run_steps(one, env, source, log)
        licenses = prefix / "share" / "licenses" / one.name
        for license in one.licenses:
            path = _license_file(source, license)
            (licenses / license).parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(path, licenses / license)
        files, folders, harmed = _changes(prefix, one.name, before)
        if harmed:
            raise BuildError(
                "it changed files that another recipe installed: "
                + ", ".join(f"{path} ({owner})" for path, owner in harmed.items())
            )
        _write_json(
            _record_path(prefix, one.name),
            {"key": key, "files": files, "folders": folders},
        )
        (prefix / ".y2" / "pending.json").unlink()
    except BaseException:
        discard(prefix)
        raise
    shutil.rmtree(work, ignore_errors=True)
