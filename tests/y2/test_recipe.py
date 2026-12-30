"""Recipes: what is read from recipe.yaml and what is refused."""

import pytest
import yaml
from click.testing import CliRunner

from mogrix.y2 import build, bundle, cli, recipe
from tests.y2.test_bundle_cmd import make, manifest_of

SHA = "0123456789abcdef" * 4


@pytest.fixture(autouse=True)
def isolated(tmp_path, monkeypatch):
    monkeypatch.setattr(recipe, "WORK", tmp_path / "work")
    monkeypatch.setattr(recipe, "TARGETS", tmp_path / "targets")
    monkeypatch.setenv("Y2_PREFIX", str(tmp_path / "prefix"))


def good(name="demo", **changes):
    data = {
        "name": name,
        "version": "1.0",
        "source": "file:///nowhere/demo.tar.gz",
        "sha256": SHA,
        "steps": ["true"],
        "licenses": ["COPYING"],
    }
    data.update(changes)
    return data


def write(name, data):
    folder = recipe.TARGETS / name
    folder.mkdir(parents=True, exist_ok=True)
    (folder / "recipe.yaml").write_text(
        data if isinstance(data, str) else yaml.safe_dump(data)
    )


def refused(name, *words):
    with pytest.raises(recipe.RecipeError) as error:
        recipe.order(name)
    message = str(error.value)
    assert "\n" not in message
    for word in words:
        assert word in message
    return message


def test_good_recipe():
    write("lib", good("lib"))
    app = {"id": "demo", "name": "Demo", "exec": "bin/demo"}
    write("demo", good(needs=["lib"], app=app))
    loaded = recipe.load("demo")
    assert (loaded.name, loaded.version, loaded.sha256) == ("demo", "1.0", SHA)
    assert loaded.source == "file:///nowhere/demo.tar.gz"
    assert loaded.steps == ("true",)
    assert loaded.needs == ("lib",)
    assert loaded.licenses == ("COPYING",)
    assert (loaded.app.id, loaded.app.name, loaded.app.exec) == (
        "demo", "Demo", "bin/demo",
    )
    assert loaded.folder == recipe.TARGETS / "demo"
    assert recipe.load("lib").needs == ()
    assert recipe.load("lib").app is None
    assert [r.name for r in recipe.order("demo")] == ["lib", "demo"]


@pytest.mark.parametrize(
    "field", ["name", "version", "source", "sha256", "steps", "licenses"]
)
def test_each_missing_field_is_named(field):
    data = good()
    del data[field]
    write("demo", data)
    refused("demo", "demo", f"'{field}'")


@pytest.mark.parametrize("field", ["id", "name", "exec"])
def test_each_missing_app_field_is_named(field):
    app = {"id": "demo", "name": "Demo", "exec": "bin/demo"}
    del app[field]
    write("demo", good(app=app))
    refused("demo", f"'app.{field}'")


@pytest.mark.parametrize(
    "changes, word",
    [
        ({"colour": "red"}, "colour"),
        ({"app": {"id": "d", "name": "D", "exec": "bin/d", "icon": "x"}}, "icon"),
        ({"name": "other"}, "other"),
        ({"version": 1.2}, "version"),
        ({"sha256": "abc"}, "sha256"),
        ({"sha256": SHA.upper()}, "sha256"),
        ({"source": ""}, "source"),
        ({"steps": []}, "steps"),
        ({"steps": "make"}, "steps"),
        ({"steps": [1]}, "steps"),
        ({"licenses": []}, "licenses"),
        ({"licenses": ["../COPYING"]}, "licenses"),
        ({"licenses": ["/etc/passwd"]}, "licenses"),
        ({"needs": "lib"}, "needs"),
        ({"needs": ["../x"]}, "../x"),
        ({"app": {"id": "state", "name": "D", "exec": "bin/d"}}, "app.id"),
        ({"app": {"id": "Demo", "name": "D", "exec": "bin/d"}}, "app.id"),
        ({"app": {"id": "d", "name": "x" * 33, "exec": "bin/d"}}, "app.name"),
        ({"app": {"id": "d", "name": "D", "exec": "bin/../d"}}, "app.exec"),
        ({"app": {"id": "d", "name": "D", "exec": "bin/"}}, "app.exec"),
    ],
)
def test_bad_values_are_refused(changes, word):
    write("demo", good(**changes))
    refused("demo", word)


def test_recipe_sound_reaches_the_manifest(tmp_path, monkeypatch):
    keys = bundle.bundle_for_test(tmp_path / "keys")
    monkeypatch.setenv("MOGRIX_Y2_KEY", str(keys.private_key))
    steps = [
        'mkdir -p "$PREFIX/bin"',
        'echo "int main(void) { return 0; }" > demo.c',
        '$CC $CFLAGS $LDFLAGS -o "$PREFIX/bin/demo" demo.c',
    ]
    app = {"id": "demo", "name": "Demo", "exec": "bin/demo"}
    for asked in (True, False):
        make(tmp_path, "demo", {"COPYING": "licence\n"}, steps,
             app=app | ({"sound": True} if asked else {}))
        assert recipe.load("demo").app.sound is asked
        build.build("demo", "host", say=lambda text: None)
        made = bundle.bundle_app("demo", say=lambda text: None)
        manifest = manifest_of(made.path)
        assert manifest.get("sound", "absent") == (True if asked else "absent")


def test_a_bundle_can_go_to_another_folder(tmp_path, monkeypatch):
    """A test's bundle has the name of the real one: it must not replace it."""
    keys = bundle.bundle_for_test(tmp_path / "keys")
    monkeypatch.setenv("MOGRIX_Y2_KEY", str(keys.private_key))
    steps = [
        'mkdir -p "$PREFIX/bin"',
        'echo "int main(void) { return 0; }" > demo.c',
        '$CC $CFLAGS $LDFLAGS -o "$PREFIX/bin/demo" demo.c',
    ]
    app = {"id": "demo", "name": "Demo", "exec": "bin/demo"}
    make(tmp_path, "demo", {"COPYING": "licence\n"}, steps, app=app)
    build.build("demo", "host", say=lambda text: None)
    real = bundle.bundle_app("demo", say=lambda text: None).path
    before = real.read_bytes()
    other = bundle.bundle_app("demo", say=lambda text: None, folder=tmp_path / "new")
    assert other.path == tmp_path / "new" / real.name
    assert real.read_bytes() == before


@pytest.mark.parametrize(
    "lines, why",
    [
        ("sound: false", "must be true"),
        ("sound: 1", "must be true"),
        ('sound: "true"', "must be true"),
        ("sound: null", "must be true"),
        ("sound:", "must be true"),
        ("sound: true\n  sound: true", "twice"),
        ("sound: false\n  sound: true", "twice"),
    ],
)
def test_sound_must_be_true(lines, why):
    app = f"app:\n  id: demo\n  name: Demo\n  exec: bin/demo\n  {lines}\n"
    write("demo", yaml.safe_dump(good()) + app)
    refused("demo", "'app.sound'", why)


def test_recipe_key_file_reaches_the_manifest(tmp_path, monkeypatch):
    keys = bundle.bundle_for_test(tmp_path / "keys")
    monkeypatch.setenv("MOGRIX_Y2_KEY", str(keys.private_key))
    steps = [
        'mkdir -p "$PREFIX/bin"',
        'echo "int main(void) { return 0; }" > demo.c',
        '$CC $CFLAGS $LDFLAGS -o "$PREFIX/bin/demo" demo.c',
    ]
    app = {"id": "demo", "name": "Demo", "exec": "bin/demo"}
    longest = "0" + "a_-" * 21
    assert len(longest) == 64
    for name in ("k", longest, None):
        asked = {} if name is None else {"sound": True, "key_file": name}
        make(tmp_path, "demo", {"COPYING": "licence\n"}, steps, app=app | asked)
        assert recipe.load("demo").app.key_file == name
        build.build("demo", "host", say=lambda text: None)
        made = bundle.bundle_app("demo", say=lambda text: None)
        manifest = manifest_of(made.path)
        assert manifest.get("key_file") == name
        after = ["exec", "sound", "key_file"] if asked else ["exec"]
        assert list(manifest)[7:] == [*after, "payload_size", "payload_sha256"]


@pytest.mark.parametrize(
    "value",
    [
        "null", "", "1", "true", "[key]", '""', "a.key", "..", "a/key", "/key",
        "Key", "-key", "_key", "a key", '"key\\n"', "a" * 65,
    ],
)
def test_key_file_must_be_a_plain_name(value):
    app = f"app:\n  id: demo\n  name: Demo\n  exec: bin/demo\n  key_file: {value}\n"
    write("demo", yaml.safe_dump(good()) + app)
    refused("demo", "'app.key_file' must be")


@pytest.mark.parametrize("first", ["other", "null"])
def test_key_file_given_twice_is_refused(first):
    app = "app:\n  id: demo\n  name: Demo\n  exec: bin/demo\n"
    app += f"  key_file: {first}\n  key_file: key\n"
    write("demo", yaml.safe_dump(good()) + app)
    refused("demo", "'app.key_file'", "twice")


def test_recipe_opens_reaches_the_manifest(tmp_path, monkeypatch):
    keys = bundle.bundle_for_test(tmp_path / "keys")
    monkeypatch.setenv("MOGRIX_Y2_KEY", str(keys.private_key))
    steps = [
        'mkdir -p "$PREFIX/bin"',
        'echo "int main(void) { return 0; }" > demo.c',
        '$CC $CFLAGS $LDFLAGS -o "$PREFIX/bin/demo" demo.c',
    ]
    app = {"id": "demo", "name": "Demo", "exec": "bin/demo"}
    opens = {"types": ["epub", "txt"], "folder": "Books"}
    for asked in ({"key_file": "k", "opens": opens, "reads": "sd", "near": ["wifi"], "network": True}, {}):
        make(tmp_path, "demo", {"COPYING": "licence\n"}, steps, app=app | asked)
        assert recipe.load("demo").app.opens == asked.get("opens")
        build.build("demo", "host", say=lambda text: None)
        made = bundle.bundle_app("demo", say=lambda text: None)
        manifest = manifest_of(made.path)
        assert manifest.get("opens") == asked.get("opens")
        after = ["exec", "key_file", "opens", "reads", "near", "network"] if asked else ["exec"]
        assert list(manifest)[7:] == [*after, "payload_size", "payload_sha256"]
        if asked:
            assert list(manifest["opens"]) == ["folder", "types"]


GOOD_OPENS = [
    {"folder": "B", "types": ["a"]},
    {"folder": "My \u00e9 books.d", "types": ["epub", "7z", "x" * 8]},
    {"folder": "\u00e9" * 64, "types": [f"t{n}" for n in range(16)]},
]
BAD_OPENS = [
    None, True, "Books", ["Books", ["epub"]], {},
    {"folder": "Books"}, {"types": ["epub"]},
    {"folder": "Books", "types": ["epub"], "more": 1},
    *(
        {"folder": folder, "types": ["epub"]}
        for folder in [
            None, 1, "", "b" * 65, "a/b", "/", ".", "..", ".books", " a", "a ",
            "a\nb", "a\x00", "a\x7f", "a\x85", "\ud800",
        ]
    ),
    *(
        {"folder": "Books", "types": types}
        for types in [
            None, "epub", [], ["a", "a"], [f"t{n}" for n in range(17)], [""],
            ["x" * 9], ["Epub"], [".epub"], ["a b"], ["a\n"], ["\u00e9"], [1],
            [None], [["a"]],
        ]
    ),
]


@pytest.mark.parametrize("value", GOOD_OPENS)
def test_good_opens(value):
    app = {"id": "demo", "name": "Demo", "exec": "bin/demo", "opens": value}
    write("demo", good(app=app))
    assert recipe.load("demo").app.opens == value


@pytest.mark.parametrize("value", BAD_OPENS)
def test_bad_opens_is_refused(value):
    app = {"id": "demo", "name": "Demo", "exec": "bin/demo", "opens": value}
    write("demo", good(app=app))
    refused("demo", "'app.opens' must")


@pytest.mark.parametrize(
    "lines, field",
    [
        ("  opens: null\n  opens: {folder: B, types: [a]}\n", "'app.opens'"),
        ("  opens: {folder: A, folder: B, types: [a]}\n", "'app.opens.folder'"),
        ("  opens: {folder: B, types: [a], types: [a]}\n", "'app.opens.types'"),
    ],
)
def test_opens_given_twice_is_refused(lines, field):
    app = "app:\n  id: demo\n  name: Demo\n  exec: bin/demo\n"
    write("demo", yaml.safe_dump(good()) + app + lines)
    refused("demo", field, "twice")


BAD_READS = [None, True, "", "SD", "sd ", "internal", ["sd"], {"sd": True}]
BAD_NEAR = [None, True, "wifi", [], [""], ["WiFi"], ["wifi", 1], ["wifi", "wifi"], ["nfc"], {"wifi": 1}]
GOOD_NEAR = [["wifi"], ["bluetooth"], ["wifi", "bluetooth"], ["bluetooth", "wifi"]]


def test_recipe_network():
    app = {"id": "demo", "name": "Demo", "exec": "bin/demo"}
    for asked in ({"network": True}, {}):
        write("demo", good(app=app | asked))
        assert recipe.load("demo").app.network is bool(asked)
    for value in (None, False, 1, "wifi"):
        write("demo", good(app=app | {"network": value}))
        refused("demo", "'app.network' must be true or left out")


def test_recipe_reads_the_card():
    app = {"id": "demo", "name": "Demo", "exec": "bin/demo"}
    for asked in ({"reads": "sd"}, {}):
        write("demo", good(app=app | asked))
        assert recipe.load("demo").app.reads == asked.get("reads")


@pytest.mark.parametrize("value", BAD_READS)
def test_bad_reads_is_refused(value):
    app = {"id": "demo", "name": "Demo", "exec": "bin/demo", "reads": value}
    write("demo", good(app=app))
    refused("demo", "'app.reads' must be sd or left out")


def test_reads_given_twice_is_refused():
    app = "app:\n  id: demo\n  name: Demo\n  exec: bin/demo\n"
    write("demo", yaml.safe_dump(good()) + app + "  reads: x\n  reads: sd\n")
    refused("demo", "'app.reads'", "twice")


def test_recipe_finds_what_is_near():
    app = {"id": "demo", "name": "Demo", "exec": "bin/demo"}
    for asked in (*({"near": value} for value in GOOD_NEAR), {}):
        write("demo", good(app=app | asked))
        assert recipe.load("demo").app.near == asked.get("near")


@pytest.mark.parametrize("value", BAD_NEAR)
def test_bad_near_is_refused(value):
    app = {"id": "demo", "name": "Demo", "exec": "bin/demo", "near": value}
    write("demo", good(app=app))
    refused("demo", "'app.near' must be a list of wifi and bluetooth")


def test_near_given_twice_is_refused():
    app = "app:\n  id: demo\n  name: Demo\n  exec: bin/demo\n"
    write("demo", yaml.safe_dump(good()) + app + "  near: x\n  near: [wifi]\n")
    refused("demo", "'app.near'", "twice")


@pytest.mark.parametrize("text", ["- a list\n", "name: [\n"])
def test_unreadable_recipe_is_refused(text):
    write("demo", text)
    refused("demo", "demo")


def test_unknown_recipe_and_unknown_need():
    refused("ghost", "unknown recipe", "ghost")
    refused("../ghost", "../ghost")
    write("demo", good(needs=["ghost"]))
    refused("demo", "unknown recipe", "ghost")


def test_cycle_in_needs():
    write("a", good("a", needs=["b"]))
    write("b", good("b", needs=["a"]))
    refused("a", "a -> b -> a")


def test_shared_need_is_listed_once():
    write("base", good("base"))
    write("left", good("left", needs=["base"]))
    write("top", good("top", needs=["left", "base"]))
    assert [r.name for r in recipe.order("top")] == ["base", "left", "top"]


def test_prefix_is_under_work_unless_y2_prefix_is_set(monkeypatch, tmp_path):
    assert recipe.prefix_dir("host") == tmp_path / "prefix" / "host"
    assert recipe.logs_dir() == tmp_path / "prefix" / "logs"
    monkeypatch.delenv("Y2_PREFIX")
    assert recipe.prefix_dir("host") == tmp_path / "work" / "prefix" / "host"
    assert recipe.logs_dir() == tmp_path / "work" / "logs"


def run(*args):
    result = CliRunner().invoke(cli.y2, list(args))
    if isinstance(result.exception, NotImplementedError):
        raise result.exception
    return result


def test_new_cmd_file_becomes_a_command(tmp_path, monkeypatch):
    import sys

    import mogrix.y2

    folder = tmp_path / "commands"
    folder.mkdir()
    (folder / "cmd_hello.py").write_text(
        "import click\n\n\n@click.command()\n"
        "def command():\n    \"\"\"Say hello.\"\"\"\n    click.echo('hello there')\n"
    )
    (folder / "cmd_broken.py").write_text("import no_such_module\n")
    monkeypatch.setattr(mogrix.y2, "__path__", [*mogrix.y2.__path__, str(folder)])
    try:
        assert run("hello").output == "hello there\n"
        listing = run("--help")
        assert listing.exit_code == 0
        assert "hello" in listing.output and "Say hello." in listing.output
        broken = run("broken")
        assert broken.exit_code == 1
        assert "cmd_broken.py" in broken.output
        assert "no_such_module" in broken.output
    finally:
        for name in ("mogrix.y2.cmd_hello", "mogrix.y2.cmd_broken"):
            sys.modules.pop(name, None)


def test_y2_is_a_mogrix_command():
    from mogrix.cli import main

    result = CliRunner().invoke(main, ["y2", "--help"])
    if isinstance(result.exception, NotImplementedError):
        raise result.exception
    assert result.exit_code == 0
    assert "build" in result.output


def test_a_private_source_name_is_plain():
    for name in ("demo.tar.gz", "demo-1.0.tar.xz", "demo.tgz", "demo.tar"):
        write("demo", good(source=f"private:{name}"))
        assert recipe.load("demo").archive == recipe.WORK / "private-src" / name
    for name in (
        "", "demo", "demo.zip", "a/demo.tar.gz", "/demo.tar.gz",
        "../demo.tar.gz", "a..b.tar.gz", ".demo.tar.gz", ".tar.gz",
        "a\nb.tar.gz", "a\0b.tar.gz",
    ):
        write("demo", good(source=f"private:{name}"))
        refused("demo", "'source'", "private:")
