"""Read and check `targets/y2/<name>/recipe.yaml`, and say where things go."""

from __future__ import annotations

import os
import re
import unicodedata
from dataclasses import dataclass
from pathlib import Path, PurePosixPath

import yaml

# Large builds and caches. Tests point both of these at temporary folders.
WORK = Path("/mnt/build/y2")
TARGETS = Path(__file__).resolve().parents[2] / "targets" / "y2"

_REQUIRED = ("name", "version", "source", "sha256", "steps", "licenses")
_FIELDS = (*_REQUIRED, "needs", "app")
_APP_FIELDS = ("id", "name", "exec")
# A source that starts so is the owner's own file, never downloaded.
_PRIVATE = "private:"
# The names that tar archives have.
TAR_NAME = r"[\w.+-]+\.(tar(\.\w+)?|tgz|tbz2|txz)"
# The names that a key file may have. The installer has the same rule.
KEY_FILE = r"[a-z0-9][a-z0-9_-]{0,63}"


def bad_near(value) -> str | None:
    """What is wrong with a `near`, or None."""
    good = (["wifi"], ["bluetooth"], ["wifi", "bluetooth"], ["bluetooth", "wifi"])
    if value in good:
        return None
    return f"must be a list of wifi and bluetooth, each once, not {value!r}"


class RecipeError(Exception):
    """A recipe that cannot be used. The message is one line."""


@dataclass(frozen=True)
class App:
    id: str
    name: str
    exec: str  # relative to the prefix, and to MOGRIX_APP_DIR
    sound: bool = False  # it hands its sound to the player
    key_file: str | None = None  # a key the owner copies over, by file name
    opens: dict | None = None  # the documents it can be handed: folder and types
    reads: str | None = None  # "sd": it may read the SD card
    near: list | None = None  # it may see what is near: "wifi", "bluetooth"
    network: bool = False  # it may use the network, as one with a key_file may


@dataclass(frozen=True)
class Recipe:
    name: str
    version: str
    source: str  # URL of a tar archive with one top folder, or private:NAME
    sha256: str
    steps: tuple[str, ...]
    needs: tuple[str, ...]
    licenses: tuple[str, ...]  # files inside the unpacked source
    app: App | None
    folder: Path

    @property
    def private(self) -> bool:
        """Whether the source is the owner's own file, not to be given out."""
        return self.source.startswith(_PRIVATE)

    @property
    def archive(self) -> Path:
        """Where the source is: the download cache, or the owner's folder."""
        if self.private:
            return WORK / "private-src" / self.source.removeprefix(_PRIVATE)
        return WORK / "dl" / self.sha256


def _root() -> Path | None:
    value = os.environ.get("Y2_PREFIX")
    return Path(os.path.abspath(value)) if value else None


def prefix_dir(target: str) -> Path:
    """The folder that builds for this target install into."""
    return (_root() or WORK / "prefix") / target


def logs_dir() -> Path:
    return (_root() or WORK) / "logs"


def _check_name(name: object) -> str:
    if not isinstance(name, str) or not re.fullmatch(r"[a-z0-9][a-z0-9_-]*", name):
        raise RecipeError(f"bad recipe name {name!r}")
    return name


def _is_relative(path: str, parts_refused: tuple[str, ...]) -> bool:
    return bool(path) and not any(p in parts_refused for p in path.split("/"))


def bad_opens(value: object) -> str | None:
    """What is wrong with `opens`, if anything. The installer has the same rules."""
    if not isinstance(value, dict) or set(value) != {"folder", "types"}:
        return f"must have the fields folder and types, not {value!r}"
    folder, types = value["folder"], value["types"]
    # Cc is what the installer calls a control character; Cs is not text.
    if (
        not isinstance(folder, str)
        or not 1 <= len(folder) <= 64
        or folder.startswith((".", " "))
        or folder.endswith(" ")
        or any(c == "/" or unicodedata.category(c) in ("Cc", "Cs") for c in folder)
    ):
        return (
            "must have a folder with a plain name of 1 to 64 characters, "
            f"not {folder!r}"
        )
    if (
        not isinstance(types, list)
        or not 1 <= len(types) <= 16
        or not all(isinstance(t, str) and re.fullmatch(r"[a-z0-9]{1,8}", t) for t in types)
        or len(set(types)) != len(types)
    ):
        return f"must have 1 to 16 different types [a-z0-9]{{1,8}}, not {types!r}"
    return None


def _app_twice(text: bytes, *path: str) -> bool:
    """Whether the last field of `path`, which starts below 'app', is there twice.

    The loaded data keeps only one.
    """
    folders = [yaml.compose(text, yaml.SafeLoader)]
    for name in ("app", *path[:-1]):
        folders = [
            value
            for folder in folders
            for key, value in folder.value
            if key.value == name and isinstance(value, yaml.MappingNode)
        ]
    return any([k.value for k, _ in f.value].count(path[-1]) > 1 for f in folders)


def load(name: str) -> Recipe:
    """Read one recipe. Raise RecipeError if anything about it is wrong."""
    _check_name(name)
    folder = TARGETS / name
    path = folder / "recipe.yaml"
    if not path.is_file():
        raise RecipeError(f"unknown recipe '{name}' (no {path})")

    def fail(message: str):
        raise RecipeError(f"recipe '{name}': {message}")

    try:
        source = path.read_bytes()
        data = yaml.safe_load(source)
    except (OSError, UnicodeError, yaml.YAMLError) as error:
        fail(f"cannot read {path}: {' '.join(str(error).split())}")
    if not isinstance(data, dict):
        fail(f"{path} is not a list of fields")

    def check_fields(found: dict, allowed, required, prefix: str) -> None:
        for field in found:
            if field not in allowed:
                fail(f"unknown field '{prefix}{field}'")
        for field in required:
            if field not in found:
                fail(f"missing field '{prefix}{field}'")

    def text(value: object, field: str) -> str:
        if not isinstance(value, str) or not value.strip():
            fail(f"'{field}' must be non-empty text (quote numbers)")
        return value

    def texts(value: object, field: str) -> tuple[str, ...]:
        if not isinstance(value, list):
            fail(f"'{field}' must be a list")
        return tuple(text(item, field) for item in value)

    check_fields(data, _FIELDS, _REQUIRED, "")
    if data["name"] != name:
        fail(f"'name' is {data['name']!r} but the folder is '{name}'")
    sha256 = text(data["sha256"], "sha256")
    if not re.fullmatch(r"[0-9a-f]{64}", sha256):
        fail("'sha256' must be 64 lower-case hex digits")
    steps = texts(data["steps"], "steps")
    if not steps:
        fail("'steps' is empty")
    licenses = texts(data["licenses"], "licenses")
    if not licenses:
        fail("'licenses' is empty")
    for license in licenses:
        if not _is_relative(license, ("", ".", "..")):
            fail(f"'licenses' must be plain relative paths, not {license!r}")
    needs = texts(data.get("needs", []), "needs")
    for need in needs:
        _check_name(need)

    app = None
    if "app" in data:
        fields = data["app"]
        if not isinstance(fields, dict):
            fail("'app' must have the fields id, name and exec")
        optional = ("sound", "key_file", "opens", "reads", "near", "network")
        check_fields(fields, (*_APP_FIELDS, *optional), _APP_FIELDS, "app.")
        for path in (*((f,) for f in optional), ("opens", "folder"), ("opens", "types")):
            if _app_twice(source, *path):
                fail(f"'app.{'.'.join(path)}' is given twice")
        if "sound" in fields and fields["sound"] is not True:
            fail("'app.sound' must be true or left out")
        if "network" in fields and fields["network"] is not True:
            fail("'app.network' must be true or left out")
        key_file = fields.get("key_file")
        if "key_file" in fields and not (
            isinstance(key_file, str) and re.fullmatch(KEY_FILE, key_file)
        ):
            fail(f"'app.key_file' must be a file name {KEY_FILE}, not {key_file!r}")
        if "opens" in fields and (why := bad_opens(fields["opens"])):
            fail(f"'app.opens' {why}")
        if fields.get("reads", "sd") != "sd":
            fail(f"'app.reads' must be sd or left out, not {fields['reads']!r}")
        if "near" in fields and (why := bad_near(fields["near"])):
            fail(f"'app.near' {why}")
        app = App(
            **{f: text(fields[f], f"app.{f}") for f in _APP_FIELDS},
            sound="sound" in fields,
            key_file=key_file,
            opens=fields.get("opens"),
            reads=fields.get("reads"),
            near=fields.get("near"),
            network="network" in fields,
        )
        if not re.fullmatch(r"[a-z0-9][a-z0-9-]{0,31}", app.id) or app.id in (
            "state", "y2player",
        ):
            fail(f"'app.id' is not allowed: {app.id!r}")
        if len(app.name) > 32 or any(
            unicodedata.category(c).startswith("C") for c in app.name
        ):
            fail("'app.name' must be 1 to 32 characters with no control characters")
        if not _is_relative(app.exec, ("", ".", "..")):
            fail(f"'app.exec' must be a plain relative path, not {app.exec!r}")

    where = text(data["source"], "source")
    if where.startswith(_PRIVATE):
        file = where.removeprefix(_PRIVATE)
        if (
            not re.fullmatch(TAR_NAME, file)
            or file.startswith(".") or ".." in file
        ):
            fail(
                f"'source' must be {_PRIVATE} and one plain tar file name (no '/', "
                f"no '..', no leading dot), not {where!r}"
            )

    return Recipe(
        name=name,
        version=text(data["version"], "version"),
        source=where,
        sha256=sha256,
        steps=steps,
        needs=needs,
        licenses=licenses,
        app=app,
        folder=folder,
    )


def order(name: str) -> list[Recipe]:
    """The recipe and all it needs, each once, needed ones first."""
    done: dict[str, Recipe] = {}
    path: list[str] = []

    def visit(name: str) -> None:
        if name in done:
            return
        if name in path:
            cycle = [*path[path.index(name):], name]
            raise RecipeError(f"'needs' goes in a circle: {' -> '.join(cycle)}")
        recipe = load(name)
        path.append(name)
        for need in recipe.needs:
            visit(need)
        path.pop()
        done[name] = recipe

    visit(name)
    return list(done.values())
