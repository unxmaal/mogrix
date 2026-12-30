"""Write a `.run` file: an `sh` stub, a signature, a manifest and a tar.gz.

`make_run` writes one from a staged folder. `bundle_app` makes that folder
from what a recipe and the recipes it needs have built.

The player's installer (targets/y2/apphost) decides what is accepted. All it
would refuse is refused here, so that such a file is never written.

The private key is only ever read by `openssl`. No message repeats the key's
path or what openssl says, in case the key itself was given as the path.
"""

from __future__ import annotations

import gzip
import hashlib
import json
import os
import re
import shutil
import stat
import subprocess
import tarfile
import tempfile
import unicodedata
from dataclasses import dataclass
from pathlib import Path

from mogrix.y2 import build, elfcheck, toolchain
from mogrix.y2 import recipe as recipes

_STUB_LEN = 8192
_SIGNATURE_LEN = 64
_MANIFEST_LEN = 8128
_HEADER_LEN = _STUB_LEN + _SIGNATURE_LEN + _MANIFEST_LEN

_STUB = (
    b"#!/bin/sh\n"
    b"command -v mogrix-app >/dev/null || "
    b'{ echo "This player needs the mogrix app host." >&2; exit 1; }\n'
    b'exec mogrix-app install "$0"\n'
).ljust(_STUB_LEN, b"\n")

# What the installer unpacks at most.
_MAX_ENTRIES = 10_000
_MAX_BYTES = 256 << 20

_FIELDS = ("id", "name", "version", "arch", "exec")
_ARCHES = ("armv7hf", "x86_64")
# The `--target` of a build, and the arch of the bundle made from it.
_TARGET_ARCH = {"host": "x86_64", "arm": "armv7hf"}
_ALLOWED = {
    "x86_64": elfcheck.ALLOWED_X86_64,
    "armv7hf": elfcheck.ALLOWED_ARMV7HF,
}

_OPENSSL = "/usr/bin/openssl"
_TIMEOUT = 60
# An Ed25519 public key in DER is this, then its 32 bytes.
_ED25519_PUBLIC = bytes.fromhex("302a300506032b6570032100")


class BundleError(Exception):
    """A bundle that cannot be written. The message is one line."""


@dataclass(frozen=True)
class RunFile:
    path: Path  # `out`
    build: str  # the manifest's build, for a file name
    sha256: str  # of the whole file, for checksums


@dataclass(frozen=True)
class _Entry:
    name: str  # in the archive
    source: str | None  # the file to read; None for a folder
    size: int
    mode: int


def make_run(staged_dir, manifest, key, out) -> RunFile:
    """Write the app in `staged_dir` to `out`, signed with `key`.

    `manifest` has id, name, version, arch and exec, and may have `sound`,
    which must be True, `key_file`, a plain file name, `opens`, with a
    `folder` and a list of `types`, `reads`, which must be "sd", `near`,
    a list of "wifi" and "bluetooth", and `network`,
    which must be True. `key` is the path of a private Ed25519 key, or None for the path in MOGRIX_Y2_KEY. `out` appears whole or not at
    all: after an error, what was there before is left as it was.
    """
    fields = _check_fields(manifest)
    key = _check_key(key)
    try:
        entries = _collect(Path(staged_dir))
    except OSError as error:
        raise BundleError(f"cannot read the staged folder: {error}") from error
    _check_contents(entries, fields["exec"])
    try:
        return _write(entries, fields, key, Path(out))
    except OSError as error:
        raise BundleError(f"cannot write {str(out)!r}: {error}") from error


def _check_fields(manifest) -> dict:
    for field in manifest:
        if field not in (*_FIELDS, "sound", "key_file", "opens", "reads", "near", "network"):
            raise BundleError(f"manifest has an unknown field {field!r}")
    for field in _FIELDS:
        if field not in manifest:
            raise BundleError(f"manifest is missing the field '{field}'")
    fields = {field: manifest[field] for field in _FIELDS}

    def bad(field: str, why: str):
        raise BundleError(f"manifest '{field}' {why}: {fields[field]!r}")

    for field, value in fields.items():
        if not isinstance(value, str):
            bad(field, "must be text")
    if not re.fullmatch(r"[a-z0-9][a-z0-9-]{0,31}", fields["id"]):
        bad("id", "is not allowed")
    if fields["id"] in ("state", "y2player"):
        bad("id", "is reserved")
    # Cc is what the installer calls a control character; Cs is not text.
    if not 1 <= len(fields["name"]) <= 32 or any(
        unicodedata.category(c) in ("Cc", "Cs") for c in fields["name"]
    ):
        bad("name", "must be 1 to 32 characters with no control characters")
    if not re.fullmatch(r"[0-9A-Za-z.+-]{1,32}", fields["version"]):
        bad("version", "must be 1 to 32 of 0-9 A-Z a-z . + -")
    if fields["arch"] not in _ARCHES:
        bad("arch", f"must be one of {', '.join(_ARCHES)}")
    if any(part in ("", ".", "..") for part in fields["exec"].split("/")):
        bad("exec", "must be a plain relative path")

    if "sound" in manifest:
        if manifest["sound"] is not True:
            raise BundleError(
                f"manifest 'sound' must be true or left out: {manifest['sound']!r}"
            )
        fields["sound"] = True
    if "key_file" in manifest:
        value = manifest["key_file"]
        if not isinstance(value, str) or not re.fullmatch(recipes.KEY_FILE, value):
            raise BundleError(
                f"manifest 'key_file' must be a file name {recipes.KEY_FILE}: {value!r}"
            )
        fields["key_file"] = value
    if "opens" in manifest:
        value = manifest["opens"]
        if why := recipes.bad_opens(value):
            raise BundleError(f"manifest 'opens' {why}")
        fields["opens"] = {"folder": value["folder"], "types": value["types"]}
    if "reads" in manifest:
        if manifest["reads"] != "sd":
            raise BundleError(
                f"manifest 'reads' must be sd or left out: {manifest['reads']!r}"
            )
        fields["reads"] = "sd"
    if "near" in manifest:
        if why := recipes.bad_near(manifest["near"]):
            raise BundleError(f"manifest 'near' {why}")
        fields["near"] = list(manifest["near"])
    if "network" in manifest:
        if manifest["network"] is not True:
            raise BundleError(
                f"manifest 'network' must be true or left out: {manifest['network']!r}"
            )
        fields["network"] = True

    # With the longest values that make_run itself could add.
    longest = _manifest_bytes(fields, 10**10, "0" * 64)
    if len(longest) > _MANIFEST_LEN:
        raise BundleError(f"manifest is longer than {_MANIFEST_LEN} bytes")
    return fields


def _manifest_bytes(fields: dict, size: int, sha256: str) -> bytes:
    return json.dumps(
        {
            "schema": 1,
            "id": fields["id"],
            "name": fields["name"],
            "version": fields["version"],
            "build": sha256[:8],
            "abi": 1,
            "arch": fields["arch"],
            "exec": fields["exec"],
            **({"sound": True} if "sound" in fields else {}),
            **({"key_file": fields["key_file"]} if "key_file" in fields else {}),
            **({"opens": fields["opens"]} if "opens" in fields else {}),
            **({"reads": fields["reads"]} if "reads" in fields else {}),
            **({"near": fields["near"]} if "near" in fields else {}),
            **({"network": True} if "network" in fields else {}),
            "payload_size": size,
            "payload_sha256": sha256,
        },
        ensure_ascii=False,
        separators=(",", ":"),
    ).encode("utf-8", "surrogatepass")  # a bad exec is reported as missing


def _openssl(*args: str) -> subprocess.CompletedProcess:
    try:
        return subprocess.run(
            [_OPENSSL, *args],
            capture_output=True,
            stdin=subprocess.DEVNULL,
            env={"PATH": "/usr/bin:/bin"},
            start_new_session=True,  # no terminal to ask for a passphrase on
            timeout=_TIMEOUT,
        )
    except (OSError, subprocess.TimeoutExpired) as error:
        raise BundleError(f"cannot run {_OPENSSL}: {type(error).__name__}") from None


def _check_key(key) -> str:
    if key is None:
        key = os.environ.get("MOGRIX_Y2_KEY") or None
    if key is None:
        raise BundleError("no signing key: give one or set MOGRIX_Y2_KEY")
    path = os.fspath(key)
    if not os.path.isfile(path):  # False, too, for a "path" too long to be one
        raise BundleError("the signing key is not a file that can be found")
    public = _openssl(
        "pkey", "-in", path, "-passin", "pass:", "-pubout", "-outform", "DER"
    )
    if public.returncode != 0 or not public.stdout.startswith(_ED25519_PUBLIC):
        raise BundleError(
            "the signing key is not an Ed25519 private key without a passphrase"
        )
    return path


def _collect(staged: Path) -> list[_Entry]:
    """All in the staged folder, links followed, sorted by name in bytes."""
    root = os.path.realpath(staged, strict=True)
    entries: list[_Entry] = []
    total = 0
    # Each folder to read, its name, and the real folders it is inside of,
    # itself included: a link to one of those would never end.
    pending = [("", root, frozenset([root]))]
    while pending:
        prefix, folder, above = pending.pop()
        with os.scandir(folder) as found:
            for item in found:
                name = prefix + item.name
                try:
                    name.encode()
                except UnicodeEncodeError:
                    raise BundleError(f"file name is not UTF-8: {name!r}") from None
                if name == "app.json":
                    raise BundleError(
                        "the staged folder has an app.json, which only the "
                        "installer writes"
                    )
                real = item.path
                if item.is_symlink():
                    try:
                        real = os.path.realpath(real, strict=True)
                    except OSError:
                        raise BundleError(f"link {name!r} is broken or loops") from None
                    if os.path.commonpath([root, real]) != root:
                        raise BundleError(
                            f"link {name!r} leads outside the staged folder"
                        )
                info = os.stat(real)
                if stat.S_ISDIR(info.st_mode):
                    if real in above:
                        raise BundleError(f"link {name!r} makes a loop of folders")
                    pending.append((name + "/", real, above | {real}))
                    entries.append(_Entry(name, None, 0, 0o755))
                elif stat.S_ISREG(info.st_mode):
                    total += info.st_size
                    mode = 0o755 if info.st_mode & 0o111 else 0o644
                    entries.append(_Entry(name, real, info.st_size, mode))
                else:
                    raise BundleError(f"{name!r} is not a file or a folder")
                if len(entries) > _MAX_ENTRIES:
                    raise BundleError(
                        f"more than {_MAX_ENTRIES} files and folders to bundle"
                    )
                if total > _MAX_BYTES:
                    raise BundleError(
                        f"more than {_MAX_BYTES >> 20} MiB of files to bundle"
                    )
    return sorted(entries, key=lambda entry: entry.name.encode())


def _check_contents(entries: list[_Entry], exec_: str) -> None:
    program = next((e for e in entries if e.name == exec_), None)
    if program is None or program.source is None:
        raise BundleError(f"exec {exec_!r} is not a file in the staged folder")
    if program.mode != 0o755:
        raise BundleError(f"exec {exec_!r} may not be run: it has no execute bit")
    if not any(e.source and e.name.startswith("licenses/") for e in entries):
        raise BundleError("the staged folder has no license file in licenses/")


def _write_payload(entries: list[_Entry], out) -> None:
    """The tar.gz, the same for the same names, contents and execute bits."""
    with gzip.GzipFile(filename="", mode="wb", fileobj=out, mtime=0) as packed:
        # GNU long names are read by the installer. TarInfo starts with time 0,
        # owner 0 and no owner names.
        with tarfile.open(fileobj=packed, mode="w", format=tarfile.GNU_FORMAT) as tar:
            for entry in entries:
                info = tarfile.TarInfo(entry.name)
                info.mode = entry.mode
                if entry.source is None:
                    info.type = tarfile.DIRTYPE
                    tar.addfile(info)
                    continue
                info.size = entry.size
                with open(entry.source, "rb") as data:
                    tar.addfile(info, data)


def _sign(key: str, message: bytes) -> bytes:
    # Ed25519 needs the whole message in a file of known size.
    with tempfile.TemporaryDirectory() as folder:
        source = Path(folder, "message")
        source.write_bytes(message)
        signature = Path(folder, "signature")
        done = _openssl(
            "pkeyutl", "-sign", "-rawin", "-inkey", key, "-passin", "pass:",
            "-in", str(source), "-out", str(signature),
        )
        signed = signature.read_bytes() if done.returncode == 0 else b""
    if len(signed) != _SIGNATURE_LEN:
        raise BundleError("openssl could not sign with the signing key")
    return signed


@dataclass(frozen=True)
class BundleForTest:
    """What `bundle_for_test` made, for the tests that need it."""

    run: Path  # the signed `.run` file
    public_key: Path  # verifies `run`
    private_key: Path  # signs `run`, and any other bundle a test makes
    staged: Path  # the folder that `run` was made from
    result: RunFile  # what make_run returned for `run`


def bundle_for_test(tmp_path) -> BundleForTest:
    """A small signed x86_64 app, with its keys, written under `tmp_path`.

    For tests only. It makes its own Ed25519 key pair with openssl. It never
    reads the owner's key, nor MOGRIX_Y2_KEY.
    """
    folder = Path(tmp_path)
    folder.mkdir(parents=True, exist_ok=True)
    staged = folder / "staged"
    _write_file(staged / "bin/game", b"#!/bin/sh\necho 'game started'\n", 0o755)
    _write_file(staged / "licenses/COPYING", b"Test license text.\n")
    _write_file(staged / "data/levels.txt", b"1 2 3\n")
    _write_file(staged / "data/empty.dat", b"")
    _write_file(staged / "data/hello world.txt", b"with a space\n")
    _write_file(staged / "data/caf\u00e9.txt", b"non-ASCII name\n")
    # Stored as a copy, not as a link.
    os.symlink("levels.txt", staged / "data/levels-link.txt")
    (staged / "saves").mkdir()
    # Longer than 100 bytes, in parts that are each under 255.
    _write_file(staged / ("m" * 90) / ("level-" + "n" * 60 + ".map"), b"map\n")

    private = folder / "private.pem"
    public = folder / "public.pem"
    for args in (
        ["genpkey", "-algorithm", "ed25519", "-out", str(private)],
        ["pkey", "-in", str(private), "-pubout", "-out", str(public)],
    ):
        if _openssl(*args).returncode != 0:
            raise RuntimeError("openssl could not make a test key")

    result = make_run(
        staged,
        {
            "id": "lbreakouthd",
            "name": "LBreakoutHD",
            "version": "1.2.4",
            "arch": "x86_64",
            "exec": "bin/game",
        },
        private,
        folder / "game.run",
    )
    return BundleForTest(
        run=result.path,
        public_key=public,
        private_key=private,
        staged=staged,
        result=result,
    )


def _write_file(path: Path, data: bytes, mode: int = 0o644) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data)
    path.chmod(mode)


def _write(entries: list[_Entry], fields, key: str, out: Path) -> RunFile:
    handle, temporary = tempfile.mkstemp(
        dir=out.parent, prefix=".mogrix-", suffix=".run.tmp"
    )
    try:
        with open(handle, "w+b") as file:
            file.seek(_HEADER_LEN)
            _write_payload(entries, file)
            size = file.tell() - _HEADER_LEN
            file.seek(_HEADER_LEN)
            sha256 = hashlib.file_digest(file, "sha256").hexdigest()

            section = _manifest_bytes(fields, size, sha256).ljust(_MANIFEST_LEN, b"\n")
            file.seek(0)
            file.write(_STUB + _sign(key, section) + section)
            file.seek(0)
            whole = hashlib.file_digest(file, "sha256").hexdigest()

            os.fchmod(file.fileno(), 0o755)
            file.flush()
            os.fsync(file.fileno())
        os.replace(temporary, out)
    except BaseException:
        os.unlink(temporary)
        raise
    return RunFile(out, sha256[:8], whole)


def bundle_app(
    name: str, target: str = "host", say=print, folder: Path | None = None
) -> RunFile:
    """Bundle the app of a recipe, which must already be built.

    Nothing is built. The `.run` file, signed with the key in MOGRIX_Y2_KEY,
    goes to `folder`, else to $Y2_PREFIX/out if Y2_PREFIX is set, else to
    <WORK>/out. A file of the same name there is replaced.
    """
    one = recipes.load(name)
    if one.app is None:
        raise BundleError(f"recipe '{name}' has no 'app', so it cannot be bundled")
    _check_key(None)  # before anything slow
    tool = toolchain.environment(target)
    arch = _TARGET_ARCH[target]

    with tempfile.TemporaryDirectory(prefix="mogrix-bundle-") as temporary:
        staged = Path(temporary, "staged")
        staged.mkdir()
        _stage(one, target, tool, arch, staged, say)
        for path in _elf_files(staged):
            _strip(path, tool.get("STRIP", "strip"), staged)
        elfcheck.check(staged, arch)

        folder = folder or (recipes._root() or recipes.WORK) / "out"
        folder.mkdir(parents=True, exist_ok=True)
        # The name has the build in it, which only make_run knows.
        handle, unnamed = tempfile.mkstemp(
            dir=folder, prefix=".mogrix-bundle-", suffix=".run"
        )
        os.close(handle)
        unnamed = Path(unnamed)
        try:
            made = make_run(
                staged,
                {
                    "id": one.app.id,
                    "name": one.app.name,
                    "version": one.version,
                    "arch": arch,
                    "exec": one.app.exec,
                    **({"sound": True} if one.app.sound else {}),
                    **({"key_file": one.app.key_file} if one.app.key_file else {}),
                    **({"opens": one.app.opens} if one.app.opens else {}),
                    **({"reads": one.app.reads} if one.app.reads else {}),
                    **({"near": one.app.near} if one.app.near else {}),
                    **({"network": True} if one.app.network else {}),
                },
                None,
                unnamed,
            )
            out = folder / f"{one.app.id}-{one.version}-{made.build}.run"
            os.replace(unnamed, out)
        finally:
            unnamed.unlink(missing_ok=True)
    return RunFile(out, made.build, made.sha256)


def _stage(one, target, tool, arch: str, staged: Path, say) -> None:
    """Copy all that the app's bundle holds from the prefix into `staged`."""
    wanted = recipes.order(one.name)
    prefix = recipes.prefix_dir(target)
    command = f"uv run mogrix y2 build {one.name} --target {target}"

    def stale(recipe: str, why: str):
        raise BundleError(f"{recipe}: {why}; run `{command}`")

    if not (prefix / ".y2" / "records").is_dir():
        stale(one.name, "is not built")

    with build._lock(prefix, say):  # so no build changes what is being read
        if (prefix / ".y2" / "pending.json").exists():
            stale(one.name, "a build in this prefix did not finish")
        keys: dict[str, str] = {}
        for each in wanted:
            keys[each.name] = build._key(each, target, tool, keys)
            record = build._read_record(prefix, each.name)
            if record is None:
                stale(each.name, "is not built")
            if record["key"] != keys[each.name]:
                stale(each.name, "has changed since it was built")
            if not all(os.path.lexists(prefix / f) for f in record["files"]):
                stale(each.name, "has lost installed files")

        _copy(prefix, one.app.exec, staged)
        data = f"share/{one.app.id}"
        if os.path.lexists(prefix / data):
            _copy(prefix, data, staged)
        _copy_libraries(prefix, arch, staged)
        # Every recipe's, also of those that are linked statically or whose
        # libraries the app does not need: what came of them cannot be told.
        for each in wanted:
            for license in each.licenses:
                _copy(prefix, f"share/licenses/{each.name}/{license}", staged,
                      f"licenses/{each.name}/{license}")


def _copy(
    prefix: Path, name: str, staged: Path, to: str | None = None,
    above: frozenset = frozenset(),
) -> None:
    """Copy a file or folder of the prefix, following links that stay in it."""
    to = name if to is None else to
    source = prefix / name
    if not build._inside(source, prefix):
        raise BundleError(f"'{name}' in the prefix leads outside it")
    if source.is_dir():
        real = os.path.realpath(source)
        if real in above:
            raise BundleError(f"'{name}' in the prefix makes a loop of folders")
        (staged / to).mkdir(parents=True, exist_ok=True)
        for child in sorted(os.listdir(source)):
            _copy(prefix, f"{name}/{child}", staged, f"{to}/{child}",
                  above | {real})
    elif source.is_file():
        (staged / to).parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(source, staged / to)
        (staged / to).chmod(0o755 if source.stat().st_mode & 0o111 else 0o644)
    else:
        raise BundleError(f"'{name}' is not a file or folder in {prefix}")


def _elf_files(folder: Path) -> list[Path]:
    found = []
    for path in sorted(folder.rglob("*")):
        if path.is_file():
            with open(path, "rb") as handle:
                if handle.read(4) == elfcheck._MAGIC:
                    found.append(path)
    return found


def _copy_libraries(prefix: Path, arch: str, staged: Path) -> None:
    """Put in lib/ what the staged programs need that the firmware lacks.

    A library that is not in the prefix either is left for elfcheck to report.
    """
    pending = _elf_files(staged)
    while pending:
        path = pending.pop()
        text, _ = elfcheck._readelf(path, path.relative_to(staged).as_posix())
        for name in re.findall(r"\(NEEDED\)\s+Shared library: \[(.+?)\]", text or ""):
            library = f"lib/{name}"
            if (
                name in _ALLOWED[arch] or "/" in name or name in (".", "..")
                or (staged / library).exists() or not (prefix / library).is_file()
            ):
                continue
            _copy(prefix, library, staged)
            pending.append(staged / library)


def _strip(path: Path, strip: str, staged: Path) -> None:
    """Take the symbols and debug information out of a staged copy."""
    name = path.relative_to(staged).as_posix()
    try:
        done = subprocess.run(
            [strip, str(path)],
            env={"PATH": toolchain.SYSTEM_PATH, "LC_ALL": "C"},
            capture_output=True, text=True, errors="replace", timeout=_TIMEOUT,
        )
    except (OSError, subprocess.TimeoutExpired) as error:
        raise BundleError(f"cannot run {strip} on {name}: {error}") from None
    if done.returncode != 0:
        detail = " ".join(done.stderr.split()) or f"exit status {done.returncode}"
        raise BundleError(f"cannot strip {name}: {detail}")
