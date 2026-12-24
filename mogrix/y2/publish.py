"""Write the folder of files for the website. Nothing is uploaded.

The folder holds the signed `.run` files, for each app one archive with all
that is needed to build it again, the licence files, a page and SHA256SUMS.

Every bundle is checked in full with the release's public key, and against the
recipes as they are now. What the second check can tell depends on the arm
prefix: with the app built there, the payload is made again and must be the
same. Without it, only the name, version, program and licence files are known.
"""

from __future__ import annotations

import hashlib
import html
import io
import json
import os
import re
import shlex
import shutil
import tarfile
import tempfile
from dataclasses import dataclass
from pathlib import Path
from urllib.parse import quote

from mogrix.y2 import bundle, elfcheck, toolchain
from mogrix.y2 import recipe as recipes

ARCH = "armv7hf"
# The release whose libraries the ARM programs are built for.
RELEASE = "Y2Linux 1.0.0 beta 9.3.71 (baseline-324)"

_REPOSITORY = Path(__file__).resolve().parents[2]
# What applies a recipe's transform.yaml. It needs nothing else of mogrix.
_ENGINE = ("__init__.py", "source_transform.py", "text_transforms.py",
           "ast_transforms.py")


class PublishError(Exception):
    """A folder that cannot be written. The message is one line."""


@dataclass(frozen=True)
class _App:
    file: str  # the bundle's file name
    data: bytes  # the whole bundle, as checked
    fields: dict  # the manifest's id, name, version, arch and exec
    licences: dict  # "<recipe>/<path>" -> contents
    source: str  # the source archive's file name
    archive: bytes  # its contents


def publish(key, out, bundles=(), say=print) -> Path:
    """Write the website's files into `out`, which must be absent or empty.

    `key` is the release's public key. Without `bundles`, every armv7hf bundle
    in the bundle output folder is taken. `out` appears whole or not at all.
    """
    out = Path(os.path.abspath(out))
    if out.is_symlink() or (out.exists() and (not out.is_dir() or any(out.iterdir()))):
        raise PublishError(f"{out} must be absent or an empty folder")
    _check_key(key)

    apps: dict[str, _App] = {}
    names: set[str] = set()
    for path, data in _select(bundles):
        app = _app(path.name, data, key, say)
        other = apps.get(app.fields["id"])
        if other:
            raise PublishError(
                f"{other.file} and {app.file} are both {app.fields['id']}; "
                "name the one to publish"
            )
        if app.file in names:
            raise PublishError(f"two bundles are called {app.file}")
        names.add(app.file)
        apps[app.fields["id"]] = app

    _write(out, [apps[name] for name in sorted(apps)])
    say(f"wrote {out}; nothing was uploaded")
    return out


def _check_key(key) -> None:
    done = bundle._openssl(
        "pkey", "-pubin", "-in", os.fspath(key), "-pubout", "-outform", "DER"
    )
    if done.returncode != 0 or not done.stdout.startswith(bundle._ED25519_PUBLIC):
        raise PublishError("--key is not an Ed25519 public key that can be read")


def _manifest(data: bytes) -> dict:
    """What the manifest section says, not yet checked. {} if unreadable."""
    try:
        found = json.loads(data[bundle._STUB_LEN + bundle._SIGNATURE_LEN:
                                bundle._HEADER_LEN])
    except ValueError:
        return {}
    return found if isinstance(found, dict) else {}


def _select(bundles) -> list[tuple[Path, bytes]]:
    """The bundles to publish, each read once."""
    named = [Path(path) for path in bundles]
    if not named:
        folder = (recipes._root() or recipes.WORK) / "out"
        named = sorted(
            path for path in folder.glob("*.run") if not path.name.startswith(".")
        )
    chosen = []
    for path in named:
        if not (path.name.endswith(".run") and path.name.isprintable()
                and "\\" not in path.name):
            raise PublishError(f"{path.name!r} is not a usable .run file name")
        data = path.read_bytes()
        arch = _manifest(data).get("arch")
        if isinstance(arch, str) and arch != ARCH:
            if bundles:
                raise PublishError(
                    f"{path.name} is for {arch}; only {ARCH} bundles are published"
                )
            continue
        chosen.append((path, data))
    if not chosen:
        raise PublishError(f"there is no {ARCH} bundle to publish")
    return chosen


def _verify(name: str, data: bytes, key) -> tuple[dict, bytes]:
    """The manifest's fields and the payload of a bundle the key signed."""

    def fail(why: str):
        raise PublishError(f"{name}: {why}")

    if len(data) < bundle._HEADER_LEN:
        fail("is too short to be a bundle")
    if data[:bundle._STUB_LEN] != bundle._STUB:
        fail("its sh stub is not the one mogrix writes")
    start = bundle._STUB_LEN + bundle._SIGNATURE_LEN
    signature = data[bundle._STUB_LEN:start]
    section = data[start:bundle._HEADER_LEN]
    with tempfile.TemporaryDirectory() as folder:
        Path(folder, "message").write_bytes(section)
        Path(folder, "signature").write_bytes(signature)
        done = bundle._openssl(
            "pkeyutl", "-verify", "-rawin", "-pubin", "-inkey", os.fspath(key),
            "-in", str(Path(folder, "message")),
            "-sigfile", str(Path(folder, "signature")),
        )
    if done.returncode != 0:
        fail("its signature does not verify with this key")

    manifest = _manifest(data)
    names = [*bundle._FIELDS, *(["sound"] if "sound" in manifest else [])]
    try:
        fields = bundle._check_fields({field: manifest[field] for field in names})
    except (KeyError, bundle.BundleError) as error:
        fail(f"its manifest is not valid: {error}")
    payload = data[bundle._HEADER_LEN:]
    sha256 = hashlib.sha256(payload).hexdigest()
    if (manifest.get("payload_size"), manifest.get("payload_sha256")) != (
        len(payload), sha256,
    ):
        fail("the payload's size or hash is not what the manifest says")
    # All the other rules at once: the section is exactly what make_run writes.
    expected = bundle._manifest_bytes(fields, len(payload), sha256)
    if section != expected.ljust(bundle._MANIFEST_LEN, b"\n"):
        fail("its manifest is not one that mogrix writes")
    if fields["arch"] != ARCH:
        fail(f"is for {fields['arch']}; only {ARCH} bundles are published")
    return fields, payload


def _payload_files(name: str, payload: bytes) -> dict[str, bytes]:
    files = {}
    with tarfile.open(fileobj=io.BytesIO(payload), mode="r:gz") as tar:
        for member in tar:
            parts = member.name.split("/")
            if not (member.isreg() or member.isdir()) or any(
                part in ("", ".", "..") for part in parts
            ):
                raise PublishError(f"{name}: unsafe entry {member.name!r}")
            if member.isreg():
                files[member.name] = tar.extractfile(member).read()
    return files


def _recipe_of(app_id: str) -> recipes.Recipe | None:
    found = []
    for path in sorted(recipes.TARGETS.glob("*/recipe.yaml")):
        one = recipes.load(path.parent.name)
        if one.app and one.app.id == app_id:
            found.append(one)
    if len(found) > 1:
        raise PublishError(f"more than one recipe has the app id {app_id}")
    return found[0] if found else None


def _app(name: str, data: bytes, key, say) -> _App:
    fields, payload = _verify(name, data, key)
    files = _payload_files(name, payload)

    def changed(why: str):
        raise PublishError(
            f"{name}: {why}; the recipe is not the one it was bundled from"
        )

    one = _recipe_of(fields["id"])
    if one is None:
        changed(f"no recipe makes the app {fields['id']}")
    for field, value in (
        ("name", one.app.name), ("exec", one.app.exec), ("version", one.version),
    ):
        if fields[field] != value:
            changed(f"its {field} is {fields[field]!r}, the recipe's is {value!r}")
    if fields.get("sound", False) != one.app.sound:
        changed(
            f"its sound is {fields.get('sound', False)!r}, "
            f"the recipe's is {one.app.sound!r}"
        )
    wanted = recipes.order(one.name)
    for each in wanted:
        if each.private:
            raise PublishError(
                f"{each.name} is private: its source has to be public first"
            )
    expected = {f"licenses/{r.name}/{each}" for r in wanted for each in r.licenses}
    if {f for f in files if f.startswith("licenses/")} != expected:
        changed("its licence files are not those of the recipe and what it needs")

    _compare_with_build(name, one, wanted, payload, say)
    for path, content in files.items():
        _check_private(content, f"{name}: {path}")

    top = f"{fields['id']}-{fields['version']}-source"
    return _App(
        file=name,
        data=data,
        fields=fields,
        licences={f.removeprefix("licenses/"): files[f] for f in sorted(expected)},
        source=f"{top}.tar.gz",
        archive=_source_archive(top, fields, wanted),
    )


def _compare_with_build(name, one, wanted, payload: bytes, say) -> None:
    """Make the payload again from the arm prefix, if the app is built there."""
    prefix = recipes.prefix_dir("arm")
    if not (prefix / ".y2" / "records" / f"{one.name}.json").is_file():
        say(
            f"note: {name}: {one.name} is not built for arm here, so it was not "
            "compared with a build; only its name, version, program and licence "
            "files were checked against the recipe"
        )
        return
    tool = toolchain.environment("arm")
    with tempfile.TemporaryDirectory(prefix="mogrix-publish-") as temporary:
        staged = Path(temporary, "staged")
        staged.mkdir()
        bundle._stage(one, "arm", tool, ARCH, staged, say)  # refuses a stale build
        for path in bundle._elf_files(staged):
            bundle._strip(path, tool["STRIP"], staged)
        again = io.BytesIO()
        bundle._write_payload(bundle._collect(staged), again)
    if again.getvalue() != payload:
        raise PublishError(f"{name}: it is not what is built now; bundle it again")


def _check_private(data: bytes, where: str) -> None:
    """Refuse contents that name a folder of this computer."""
    folders = {
        "the home folder": Path.home(),
        "the build folder": recipes.WORK,
        "the build prefix": recipes._root(),
        "the mogrix checkout": _REPOSITORY,
    }
    for what, folder in folders.items():
        if folder and len(folder.parts) > 1 and os.fsencode(folder) in data:
            raise PublishError(f"{where} holds the path of {what}")


def _original(one: recipes.Recipe) -> bytes:
    """The source archive as it was downloaded. Nothing is fetched."""
    try:
        data = one.archive.read_bytes()
    except FileNotFoundError:
        raise PublishError(
            f"{one.name}: its source archive is not in the download cache; "
            "build the recipe first"
        ) from None
    if hashlib.sha256(data).hexdigest() != one.sha256:
        raise PublishError(f"{one.name}: its source archive has the wrong sha256")
    return data


def _archive_name(one: recipes.Recipe) -> str:
    for part in reversed(one.source.split("/")):
        if re.fullmatch(recipes.TAR_NAME, part, re.ASCII):
            return f"archives/{one.name}/{part}"
    return f"archives/{one.name}/{one.name}.tar"  # tar finds the compression


def _source_archive(top: str, fields: dict, wanted: list) -> bytes:
    """The archive that builds the app again: the same for the same input."""
    with tempfile.TemporaryDirectory(prefix="mogrix-publish-") as temporary:
        root = Path(temporary, "root")
        folder = root / top

        def put(name: str, data: bytes, mode: int = 0o644) -> None:
            _check_private(data, f"{top}: {name}")
            bundle._write_file(folder / name, data, mode)

        for one in wanted:
            # Upstream's own bytes: not searched for our paths.
            bundle._write_file(folder / _archive_name(one), _original(one))
            for name in ("recipe.yaml", "transform.yaml"):
                path = one.folder / name
                if path.exists():
                    put(f"recipes/{one.name}/{name}", path.read_bytes())
            if (one.folder / "files").is_dir():
                copy = folder / "recipes" / one.name / "files"
                shutil.copytree(one.folder / "files", copy, symlinks=True)
                for path in copy.rglob("*"):
                    if path.is_file():
                        _check_private(path.read_bytes(), f"{top}: {path.name}")
        for name in _ENGINE:
            put(f"mogrix/{name}", (_REPOSITORY / "mogrix" / name).read_bytes())
        put("LICENSE-mogrix", (_REPOSITORY / "LICENSE").read_bytes())
        put("apply-rules.py", _APPLY_RULES.encode())
        put("build.sh", _build_script(fields, wanted).encode(), 0o755)
        put("README.txt", _readme(fields, wanted).encode())

        out = io.BytesIO()
        bundle._write_payload(bundle._collect(root), out)
    return out.getvalue()


_APPLY_RULES = '''\
"""Apply one transform.yaml: apply-rules.py RULES SOURCE"""

import logging
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from mogrix.source_transform import transform_project
from mogrix.text_transforms import TransformStats

logging.basicConfig(level=logging.INFO, format="%(message)s")
stats = TransformStats()
_, passed = transform_project(sys.argv[1], source_override=sys.argv[2], stats=stats)
if stats.errors or not passed:
    sys.exit("the rules did not apply")
'''


def _build_script(fields: dict, wanted: list) -> str:
    """A shell script that does what `mogrix y2 build --target arm` does."""
    # As mogrix/y2/toolchain.py and build.py set them; a test compares the two.
    cross = "$TOOLCHAIN/bin/arm-linux"
    flags = f"{toolchain.ARM_FLAGS} {toolchain.PATH_FLAGS}".replace("{prefix}", "$PREFIX")
    cmake = " ".join([
        "-DCMAKE_INSTALL_PREFIX=$PREFIX",
        "-DCMAKE_INSTALL_LIBDIR=lib",
        "-DCMAKE_PREFIX_PATH=$PREFIX",
        "-DCMAKE_SYSTEM_NAME=Linux",
        "-DCMAKE_SYSTEM_PROCESSOR=armv7l",
        f"-DCMAKE_C_COMPILER={cross}-gcc",
        f"-DCMAKE_CXX_COMPILER={cross}-g++",
        "-DCMAKE_FIND_ROOT_PATH=$PREFIX;$TOOLCHAIN/$HOST/sysroot",
        "-DCMAKE_FIND_ROOT_PATH_MODE_LIBRARY=ONLY",
        "-DCMAKE_FIND_ROOT_PATH_MODE_INCLUDE=ONLY",
        "-DCMAKE_FIND_ROOT_PATH_MODE_PACKAGE=ONLY",
        "-DCMAKE_FIND_ROOT_PATH_MODE_PROGRAM=NEVER",
    ])
    environment = {
        "PATH": f"$PREFIX/bin:{toolchain.SYSTEM_PATH}",
        "CC": f"{cross}-gcc",
        "CXX": f"{cross}-g++",
        "HOST": "$HOST",
        "TOOLCHAIN_SHA256": toolchain._config()["sha256"],
        "CFLAGS": flags,
        "CXXFLAGS": flags,
        "CPPFLAGS": "-I$PREFIX/include",
        "LDFLAGS": "-L$PREFIX/lib -static-libgcc -static-libstdc++",
        "AR": f"{cross}-ar",
        "RANLIB": f"{cross}-ranlib",
        "STRIP": f"{cross}-strip",
        "NM": f"{cross}-nm",
        "OBJCOPY": f"{cross}-objcopy",
        "READELF": f"{cross}-readelf",
        "PKG_CONFIG_PATH": "$PREFIX/lib/pkgconfig:$PREFIX/share/pkgconfig",
        "PKG_CONFIG_LIBDIR": "$PREFIX/lib/pkgconfig:$PREFIX/share/pkgconfig",
        "LD_LIBRARY_PATH": "$PREFIX/lib",
        "CMAKE_ARGS": cmake,
        "PREFIX": "$PREFIX",
        "TARGET": "arm",
        "STAGE": "$WORK/stage",
        "JOBS": "$(nproc)",
        "HOME": "$WORK/home",
        "TMPDIR": "$WORK/tmp",
        "LC_ALL": "C",
    }
    settings = " \\\n".join(f'    {k}="{v}"' for k, v in environment.items())
    lines = [
        "#!/bin/sh",
        f"# Build {fields['id']} {fields['version']} for the player. See README.txt.",
        "set -eu",
        ': "${TOOLCHAIN:?set TOOLCHAIN to the folder of the unpacked compiler}"',
        'HERE=$(cd "$(dirname "$0")" && pwd)',
        'case "$HERE$TOOLCHAIN" in',
        '    *[[:space:]:*?[]*) echo "these paths cannot contain spaces, '
        "':', '*', '?' or '['\" >&2; exit 1 ;;",
        "esac",
        'BUILD="$HERE/build"',
        'mkdir "$BUILD"  # fails if it is there: remove it to build again',
        'PREFIX="$BUILD/prefix"',
        'HOST=$("$TOOLCHAIN/bin/arm-linux-gcc" -dumpmachine)',
        "",
        "# One step, in the source folder, with nothing else in its environment.",
        "step() {",
        "    env -i \\",
        settings + " \\",
        '    /bin/sh -e -c "$1"',
        "}",
    ]
    for one in wanted:
        source = f'"$BUILD/src/{one.name}"'
        archive = _archive_name(one)
        lines += [
            "",
            f"echo '== {one.name}'",
            f'(cd "$HERE" && echo "{one.sha256}  {archive}" | sha256sum -c -)',
            f'WORK="$BUILD/work/{one.name}"',
            f'mkdir -p {source} "$WORK/stage" "$WORK/home" "$WORK/tmp" "$PREFIX"',
            f'tar -xf "$HERE/{archive}" -C {source} --strip-components=1',
        ]
        if (one.folder / "transform.yaml").exists():
            lines.append(
                'python3 -B "$HERE/apply-rules.py" '
                f'"$HERE/recipes/{one.name}/transform.yaml" {source}'
            )
        lines.append(f"cd {source}")
        lines += [f"step {shlex.quote(command)}" for command in one.steps]
        for each in one.licenses:
            to = f"$PREFIX/share/licenses/{one.name}/{each}"
            lines.append(
                f'mkdir -p "$(dirname "{to}")" && cp {shlex.quote(each)} "{to}"'
            )
    data = f"share/{fields['id']}"
    program = shlex.quote(fields["exec"])
    lines += [
        "",
        "# The app's folder, as in the bundle.",
        'APP="$BUILD/app"',
        'mkdir -p "$APP/lib" "$APP/share"',
        'cd "$PREFIX"',
        f'mkdir -p "$APP/$(dirname {program})" && cp -L {program} "$APP/"{program}',
        f'if [ -e {data} ]; then cp -RL {data} "$APP/share/"; fi',
        'for lib in lib/*.so*; do if [ -f "$lib" ]; then cp -L "$lib" "$APP/lib/"; '
        "fi; done",
        'cp -RL share/licenses "$APP/licenses"',
        'echo "built: $APP"',
    ]
    return "\n".join(lines) + "\n"


def _readme(fields: dict, wanted: list) -> str:
    config = toolchain._config()
    archive = config["url"].rsplit("/", 1)[-1]
    licences = "\n".join(
        f"  {one.name} {one.version}: {', '.join(one.licenses)} "
        f"(in {_archive_name(one)})\n    from {one.source}"
        for one in wanted
    )
    provided = ", ".join(sorted(elfcheck.ALLOWED_ARMV7HF))
    return f"""\
Source code of {fields['id']} {fields['version']} for the Innioasis Y2
This is an unofficial project with no connection to Innioasis or to the makers
of Y2Linux. It is built for {RELEASE}.

WHAT IS HERE

  archives/      the original source archives, exactly as downloaded
  recipes/       for each: recipe.yaml (the build steps), and our changes to
                 the source, transform.yaml and files/, where there are any
  apply-rules.py, mogrix/
                 the part of mogrix that applies those changes
  build.sh       does all the steps in order

TO BUILD

You need a Linux computer on x86-64 with sh, tar, sha256sum, python3 with
PyYAML, and the tools the steps call, such as make, CMake and pkg-config.
Changes to C or C++ syntax trees, if a transform.yaml has any, also need the
Python packages of tree-sitter.

The compiler is {config['name']}:

  curl -LO {config['url']}
  echo "{config['sha256']}  {archive}" | sha256sum -c -
  tar -xf {archive}

Then, in this folder:

  TOOLCHAIN=/full/path/to/{config['name']} ./build.sh

The app's folder is then build/app. The published bundle holds the same files,
less the libraries in lib/ that the programs do not need, with the programs and
libraries stripped by arm-linux-strip. The player's own libraries, which are
not in the bundle, are: {provided}.

The published .run file is signed. A build of your own is not, and this archive
holds no key, so the player's app installer will not accept it as it is.

LICENCES

Each part has its own licence. Its licence files are in its original archive
and, after a build, in build/app/licenses/:

{licences}

apply-rules.py and mogrix/ are from mogrix, under the MIT licence in
LICENSE-mogrix.
"""


def _page(apps: list[_App]) -> str:
    text = html.escape

    def link(path: str, label: str) -> str:
        return f'<a href="{text(quote(path))}">{text(label)}</a>'

    sections = []
    for app in apps:
        size = len(app.data)
        licences = "\n".join(
            "<li>" + link(f"licenses/{app.fields['id']}/{name}", name) + "</li>"
            for name in app.licences
        )
        sections.append(f"""\
<section>
<h2>{text(app.fields['name'])}</h2>
<dl>
<dt>Version</dt><dd>{text(app.fields['version'])}</dd>
<dt>File size</dt><dd>{size:,} bytes ({size / (1 << 20):.1f} MiB)</dd>
<dt>SHA-256</dt><dd><code>{hashlib.sha256(app.data).hexdigest()}</code></dd>
<dt>Download</dt><dd>{link(app.file, app.file)}</dd>
<dt>Source code</dt><dd>{link(app.source, app.source)}: the original source,
our changes and the steps that build it</dd>
<dt>Licences</dt><dd><ul>
{licences}
</ul></dd>
</dl>
</section>
""")
    return f"""\
<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>mogrix apps for the Innioasis Y2</title>
<style>
body {{ font-family: sans-serif; line-height: 1.5; max-width: 40em;
  margin: 0 auto; padding: 1em; overflow-wrap: anywhere; }}
.warning {{ border: 3px solid; padding: 0 1em; }}
dt {{ font-weight: bold; margin-top: .5em; }}
dd {{ margin-left: 0; }}
</style>
</head>
<body>
<h1>mogrix apps for the Innioasis Y2</h1>
<div class="warning">
<p><strong>Not yet tried on a real player.</strong> Nothing here has been
installed or run on a Y2. What this page says about using the player is how it
is meant to work.</p>
</div>
<p>This is an unofficial project. It has no connection to Innioasis or to the
makers of Y2Linux.</p>
<h2>Before you start</h2>
<ul>
<li>These apps are for {text(RELEASE)}.</li>
<li>Your player needs firmware with the mogrix app host. Y2Linux as its makers
publish it does not have it, and this page does not offer that firmware.</li>
<li>Installing apps or firmware changes your player. You do it at your own
risk. There is no warranty.</li>
</ul>
<h2>How to install (not yet tried on a real player)</h2>
<ol>
<li>Connect the player to a computer with USB.</li>
<li>Copy the <code>.run</code> file into the <code>Apps</code> folder on the
player. If there is no <code>Apps</code> folder, make one.</li>
<li>Disconnect the player. From here on, use only the player's controls to
install the app.</li>
</ol>
{"".join(sections)}<h2>Checking a download</h2>
<p>{link("SHA256SUMS", "SHA256SUMS")} lists the SHA-256 of every file here. In
the folder with your downloads, run
<code>sha256sum -c --ignore-missing SHA256SUMS</code>.</p>
</body>
</html>
"""


def _write(out: Path, apps: list[_App]) -> None:
    """Write the folder beside `out`, then give it its name."""
    files: dict[str, bytes] = {}
    for app in apps:
        files[app.file] = app.data
        files[app.source] = app.archive
        for name, content in app.licences.items():
            files[f"licenses/{app.fields['id']}/{name}"] = content
    page = _page(apps).encode()
    _check_private(page, "index.html")
    files["index.html"] = page
    files["SHA256SUMS"] = "".join(
        f"{hashlib.sha256(files[name]).hexdigest()}  {name}\n"
        for name in sorted(files)
    ).encode()

    out.parent.mkdir(parents=True, exist_ok=True)
    temporary = Path(tempfile.mkdtemp(dir=out.parent, prefix=".mogrix-publish-"))
    try:
        for name, data in files.items():
            bundle._write_file(temporary / name, data)
        for folder, _, _ in os.walk(temporary):
            os.chmod(folder, 0o755)
        os.rename(temporary, out)
    except BaseException:
        shutil.rmtree(temporary, ignore_errors=True)
        raise
