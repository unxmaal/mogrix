"""Tests for mogrix.y2.bundle, the writer of `.run` files."""

import gzip
import hashlib
import io
import json
import os
import subprocess
import tarfile
from pathlib import Path

import pytest

from mogrix.y2.bundle import BundleError, make_run
from tests.y2.test_recipe import BAD_NEAR, BAD_OPENS, BAD_READS, GOOD_NEAR, GOOD_OPENS

STUB = (
    b"#!/bin/sh\n"
    b'command -v mogrix-app >/dev/null || { echo "This player needs the mogrix app host." >&2; exit 1; }\n'
    b'exec mogrix-app install "$0"\n'
)
MESSAGE = "This player needs the mogrix app host.\n"
FIELDS = {
    "id": "lbreakouthd",
    "name": "LBreakoutHD",
    "version": "1.2.4",
    "arch": "x86_64",
    "exec": "bin/game",
}


def run(*args, **kwargs):
    return subprocess.run(args, capture_output=True, timeout=30, **kwargs)


def openssl(*args):
    done = run("openssl", *args)
    assert done.returncode == 0, done.stderr
    return done.stdout


@pytest.fixture(scope="module")
def key(tmp_path_factory):
    path = tmp_path_factory.mktemp("key") / "private.pem"
    openssl("genpkey", "-algorithm", "ed25519", "-out", str(path))
    return path


@pytest.fixture(autouse=True)
def no_key_in_the_environment(monkeypatch):
    monkeypatch.delenv("MOGRIX_Y2_KEY", raising=False)


def put(root, name, data=b"x", mode=0o644):
    path = root / name
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data)
    path.chmod(mode)
    return path


@pytest.fixture
def staged(tmp_path):
    root = tmp_path / "staged"
    put(root, "bin/game", b"#!/bin/sh\n", 0o755)
    put(root, "licenses/COPYING", b"GPL")
    return root


def build(staged, key, tmp_path, run_name="game.run", /, **changes):
    return make_run(staged, {**FIELDS, **changes}, key, tmp_path / run_name)


def manifest_of(data):
    return json.loads(data[8256:16384])


def members(data):
    with tarfile.open(fileobj=io.BytesIO(data[16384:]), mode="r:gz") as tar:
        return {
            m.name: (m, tar.extractfile(m).read() if m.isfile() else None)
            for m in tar.getmembers()
        }


# Layout, manifest, signature


def test_offsets_match_the_contract(staged, key, tmp_path):
    result = build(staged, key, tmp_path)
    data = result.path.read_bytes()
    assert result.path == tmp_path / "game.run"
    assert result.sha256 == hashlib.sha256(data).hexdigest()
    assert data[:8192] == STUB.ljust(8192, b"\n")
    section = data[8256:16384]
    assert len(section) == 8128
    text = section.rstrip(b"\n")
    assert text.startswith(b"{") and text.endswith(b"}")
    payload = data[16384:]
    assert payload[:2] == b"\x1f\x8b"
    manifest = manifest_of(data)
    assert manifest["payload_size"] == len(payload)
    assert manifest["payload_sha256"] == hashlib.sha256(payload).hexdigest()
    assert result.build == manifest["build"]


def test_manifest_fields(staged, key, tmp_path):
    data = build(staged, key, tmp_path).path.read_bytes()
    sha = hashlib.sha256(data[16384:]).hexdigest()
    assert list(manifest_of(data).items()) == [
        ("schema", 1),
        ("id", "lbreakouthd"),
        ("name", "LBreakoutHD"),
        ("version", "1.2.4"),
        ("build", sha[:8]),
        ("abi", 1),
        ("arch", "x86_64"),
        ("exec", "bin/game"),
        ("payload_size", len(data) - 16384),
        ("payload_sha256", sha),
    ]


def test_edge_values_are_accepted(staged, key, tmp_path):
    changes = {"id": "0" + "a-" * 15 + "z", "name": "é" * 32,
               "version": "1.0+rc-1" + "a" * 24, "arch": "armv7hf"}
    data = build(staged, key, tmp_path, **changes).path.read_bytes()
    assert manifest_of(data).items() >= changes.items()


def test_signature_verifies_with_openssl(staged, key, tmp_path):
    data = build(staged, key, tmp_path).path.read_bytes()
    public = tmp_path / "public.pem"
    openssl("pkey", "-in", str(key), "-pubout", "-out", str(public))
    signature = tmp_path / "signature"
    signature.write_bytes(data[8192:8256])
    message = tmp_path / "message"

    def verify(signed):
        message.write_bytes(signed)
        return run(
            "openssl", "pkeyutl", "-verify", "-pubin", "-rawin",
            "-inkey", str(public), "-in", str(message), "-sigfile", str(signature),
        ).returncode

    assert verify(data[8256:16384]) == 0
    assert verify(data[8256:16383]) != 0


def test_no_key_gives_the_same_bytes(staged, key, tmp_path):
    data = build(staged, key, tmp_path).path.read_bytes()
    sha = hashlib.sha256(data[16384:]).hexdigest()
    expected = (
        '{"schema":1,"id":"lbreakouthd","name":"LBreakoutHD","version":"1.2.4",'
        f'"build":"{sha[:8]}","abi":1,"arch":"x86_64","exec":"bin/game",'
        f'"payload_size":{len(data) - 16384},"payload_sha256":"{sha}"}}'
    ).encode()
    assert data[8256:16384] == expected.ljust(8128, b"\n")


@pytest.mark.parametrize("value", [False, 1, "true", None])
def test_sound_must_be_true(staged, key, tmp_path, value):
    with pytest.raises(BundleError, match="'sound' must be true"):
        build(staged, key, tmp_path, sound=value)
    assert not (tmp_path / "game.run").exists()


def test_bundle_key_file_must_be_a_plain_name(staged, key, tmp_path):
    for value in [
        None, 1, True, ["key"], "", "a.key", "..", "a/key", "/key", "Key",
        "-key", "_key", "a key", "key\n", "a" * 65,
    ]:
        with pytest.raises(BundleError, match="'key_file' must be"):
            build(staged, key, tmp_path, key_file=value)
        assert not (tmp_path / "game.run").exists()
    for value in ["k", "0" + "a_-" * 21]:
        data = build(staged, key, tmp_path, key_file=value).path.read_bytes()
        assert manifest_of(data)["key_file"] == value


def test_bundle_opens_has_the_rules_of_the_recipe(staged, key, tmp_path):
    for value in BAD_OPENS:
        with pytest.raises(BundleError, match="manifest 'opens' must"):
            build(staged, key, tmp_path, opens=value)
        assert not (tmp_path / "game.run").exists()
    for value in GOOD_OPENS:
        data = build(staged, key, tmp_path, opens=value).path.read_bytes()
        assert manifest_of(data)["opens"] == value


def test_bundle_reads_the_card_or_nothing(staged, key, tmp_path):
    for value in BAD_READS:
        with pytest.raises(BundleError, match="manifest 'reads' must be sd"):
            build(staged, key, tmp_path, reads=value)
        assert not (tmp_path / "game.run").exists()
    data = build(staged, key, tmp_path, reads="sd").path.read_bytes()
    assert manifest_of(data)["reads"] == "sd"


def test_bundle_near_has_the_rules_of_the_recipe(staged, key, tmp_path):
    for value in BAD_NEAR:
        with pytest.raises(BundleError, match="manifest 'near' must be a list"):
            build(staged, key, tmp_path, near=value)
        assert not (tmp_path / "game.run").exists()
    for value in GOOD_NEAR:
        data = build(staged, key, tmp_path, near=value).path.read_bytes()
        assert manifest_of(data)["near"] == value


def test_bundle_network_is_true_or_nothing(staged, key, tmp_path):
    for value in [False, 1, "true", None]:
        with pytest.raises(BundleError, match="'network' must be true"):
            build(staged, key, tmp_path, network=value)
        assert not (tmp_path / "game.run").exists()
    data = build(staged, key, tmp_path, network=True).path.read_bytes()
    assert manifest_of(data)["network"] is True


# The payload


def test_same_input_gives_identical_payload(key, tmp_path):
    names = ["share/b", "share/a", "share-x", "Z", "é", "licenses/COPYING", "bin/game"]
    built = []
    for number, order in enumerate([names, names[::-1]]):
        root = tmp_path / f"staged{number}"
        for name in order:
            path = put(root, name, name.encode(), 0o755 if name == "bin/game" else 0o644)
            os.utime(path, (1000 + number, 2000 + number))
        built.append(build(root, key, tmp_path, f"{number}.run").path.read_bytes())
    assert built[0] == built[1]

    payload = built[0][16384:]
    assert payload[3] == 0  # gzip flags: no name, no comment
    assert payload[4:8] == bytes(4)  # gzip time
    found = members(built[0])
    assert list(found) == sorted(
        [*names, "bin", "licenses", "share"], key=str.encode
    )
    for member, _ in found.values():
        assert (member.mtime, member.uid, member.gid) == (0, 0, 0)
        assert (member.uname, member.gname, member.pax_headers) == ("", "", {})
    assert found["share/a"][1] == b"share/a"


def test_modes_are_normalised(staged, key, tmp_path):
    put(staged, "lib/setuid", mode=0o6711)
    put(staged, "lib/private", mode=0o600)
    put(staged, "lib/group-run", mode=0o610)
    (staged / "lib").chmod(0o2700)
    found = members(build(staged, key, tmp_path).path.read_bytes())
    modes = {name: member.mode for name, (member, _) in found.items()}
    assert modes["lib"] == modes["lib/setuid"] == modes["lib/group-run"] == 0o755
    assert modes["lib/private"] == 0o644


def test_links_are_stored_as_files(staged, key, tmp_path):
    put(staged, "lib/libz.so.1.3", b"library", 0o755)
    (staged / "lib/libz.so.1").symlink_to("libz.so.1.3")
    (staged / "lib/libz.so").symlink_to(staged / "lib/libz.so.1")  # a chain, absolute
    put(staged, "share/data/level", b"level")
    (staged / "share/levels").symlink_to("data")
    (staged / "bin/start").symlink_to("game")
    linked = tmp_path / "linked"
    linked.symlink_to(staged)  # the staged folder itself may be a link
    found = members(build(linked, key, tmp_path, exec="bin/start").path.read_bytes())
    assert all(m.isfile() or m.isdir() for m, _ in found.values())
    assert found["lib/libz.so"][1] == found["lib/libz.so.1"][1] == b"library"
    assert found["lib/libz.so"][0].mode == 0o755
    assert found["share/levels"][0].isdir()
    assert found["share/levels/level"][1] == b"level"
    assert found["bin/start"][1] == b"#!/bin/sh\n"


def test_hard_links_are_stored_as_separate_files(staged, key, tmp_path):
    os.link(staged / "bin/game", staged / "bin/again")
    found = members(build(staged, key, tmp_path).path.read_bytes())
    assert found["bin/again"][0].isfile() and found["bin/game"][0].isfile()
    assert found["bin/again"][1] == found["bin/game"][1] == b"#!/bin/sh\n"


@pytest.mark.parametrize(
    "links, message",
    [
        ({"lib/out": "../../outside"}, "outside"),
        ({"lib/out": "/etc/hostname"}, "outside"),
        ({"lib/out": "../.."}, "outside"),
        ({"lib/broken": "nothing"}, "broken or loops"),
        ({"lib/self": "self"}, "broken or loops"),
        ({"lib/a": "b", "lib/b": "a"}, "broken or loops"),
        ({"lib/up": ".."}, "loop"),
        ({"lib/here": "."}, "loop"),
        ({"lib/to-share": "../share", "share/to-lib": "../lib"}, "loop"),
    ],
)
def test_bad_link_is_an_error(staged, key, tmp_path, links, message):
    put(tmp_path, "outside")
    (staged / "lib").mkdir()
    (staged / "share").mkdir()
    for name, target in links.items():
        (staged / name).symlink_to(target)
    with pytest.raises(BundleError, match=message):
        build(staged, key, tmp_path)


def test_long_path_is_stored_as_a_gnu_long_name(staged, key, tmp_path):
    name = "share/" + "d" * 90 + "/" + "f" * 150
    put(staged, name, b"deep")
    data = build(staged, key, tmp_path).path.read_bytes()
    assert members(data)[name][1] == b"deep"
    raw = gzip.decompress(data[16384:])
    types = {raw[at + 156:at + 157] for at in range(0, len(raw), 512)
             if raw[at + 257:at + 263] == b"ustar "}
    # GNU long names and no pax records: what the Rust unpacker reads.
    assert b"L" in types and not types & {b"x", b"g", b"K"}


def test_special_file_is_an_error(staged, key, tmp_path):
    os.mkfifo(staged / "pipe")
    with pytest.raises(BundleError, match="pipe"):
        build(staged, key, tmp_path)


def test_name_that_is_not_utf8_is_an_error(staged, key, tmp_path):
    with open(os.fsencode(staged) + b"/bad\xff", "wb"):
        pass
    with pytest.raises(BundleError, match="UTF-8"):
        build(staged, key, tmp_path)


@pytest.mark.parametrize("kind", ["file", "folder", "link"])
def test_app_json_in_the_staged_folder_is_an_error(staged, key, tmp_path, kind):
    if kind == "file":
        put(staged, "app.json", b"{}")
    elif kind == "folder":
        (staged / "app.json").mkdir()
    else:
        (staged / "app.json").symlink_to("licenses/COPYING")
    with pytest.raises(BundleError, match="app.json"):
        build(staged, key, tmp_path)


def test_app_json_below_the_top_is_allowed(staged, key, tmp_path):
    put(staged, "share/app.json", b"{}")
    assert "share/app.json" in members(build(staged, key, tmp_path).path.read_bytes())


@pytest.mark.parametrize("shape", ["absent", "empty", "empty folders", "a file"])
def test_missing_license_is_an_error(staged, key, tmp_path, shape):
    (staged / "licenses/COPYING").unlink()
    if shape in ("absent", "a file"):
        (staged / "licenses").rmdir()
    if shape == "a file":
        put(staged, "licenses")
    if shape == "empty folders":
        (staged / "licenses/sub").mkdir()
    with pytest.raises(BundleError, match="licenses"):
        build(staged, key, tmp_path)


def test_too_many_entries_is_an_error(staged, key, tmp_path):
    # bin, bin/game, licenses, licenses/COPYING and many
    (staged / "many").mkdir()
    for number in range(10_000 - 5):
        (staged / "many" / str(number)).touch()
    build(staged, key, tmp_path)
    (staged / "many/last").touch()
    with pytest.raises(BundleError, match="10000"):
        build(staged, key, tmp_path)


def test_too_much_unpacked_data_is_an_error(staged, key, tmp_path):
    with open(staged / "big", "wb") as big:
        big.truncate(256 << 20)  # with the other files, just over the limit
    with pytest.raises(BundleError, match="256 MiB"):
        build(staged, key, tmp_path)


@pytest.mark.parametrize("exec_", ["bin/nothing", "bin", "share/data"])
def test_exec_must_be_an_executable_file(staged, key, tmp_path, exec_):
    put(staged, "share/data", mode=0o644)
    with pytest.raises(BundleError, match="exec"):
        build(staged, key, tmp_path, exec=exec_)


def test_missing_staged_folder_is_an_error(key, tmp_path):
    with pytest.raises(BundleError, match="staged"):
        build(tmp_path / "nothing", key, tmp_path)


# The caller's manifest


@pytest.mark.parametrize(
    "field, value",
    [
        ("id", ""), ("id", "Game"), ("id", "-game"), ("id", "a" * 33),
        ("id", "game\n"), ("id", "state"), ("id", "y2player"), ("id", 7),
        ("name", ""), ("name", "n" * 33), ("name", "a\tb"), ("name", "a\x7f"),
        ("name", "a\x85"), ("name", "a\udcff"), ("name", None),
        ("version", ""), ("version", "1" * 33), ("version", "1_0"),
        ("version", "1.0\n"), ("version", "é"), ("version", 1.0),
        ("arch", "aarch64"), ("arch", ""),
        ("exec", ""), ("exec", "/bin/game"), ("exec", "bin/game/"),
        ("exec", "./bin/game"), ("exec", "bin//game"), ("exec", "bin/../bin/game"),
        ("exec", Path("bin/game")),
    ],
)
def test_bad_manifest_value_is_an_error(staged, key, tmp_path, field, value):
    with pytest.raises(BundleError, match=f"'{field}'"):
        build(staged, key, tmp_path, **{field: value})
    assert not (tmp_path / "game.run").exists()


@pytest.mark.parametrize("field", ["build", "abi", "extra"])
def test_unknown_manifest_field_is_an_error(staged, key, tmp_path, field):
    with pytest.raises(BundleError, match=f"unknown.*'{field}'"):
        build(staged, key, tmp_path, **{field: "1"})


@pytest.mark.parametrize("field", list(FIELDS))
def test_missing_manifest_field_is_an_error(staged, key, tmp_path, field):
    manifest = {k: v for k, v in FIELDS.items() if k != field}
    with pytest.raises(BundleError, match=f"missing.*'{field}'"):
        make_run(staged, manifest, key, tmp_path / "game.run")


def test_manifest_that_is_too_long_is_an_error(staged, key, tmp_path):
    with pytest.raises(BundleError, match="8128"):
        build(staged, key, tmp_path, exec="d/" * 4100 + "game")


# The key


def test_key_comes_from_the_environment(staged, key, tmp_path, monkeypatch):
    monkeypatch.setenv("MOGRIX_Y2_KEY", str(key))
    assert build(staged, None, tmp_path).path.is_file()


def test_key_argument_wins_over_the_environment(staged, key, tmp_path, monkeypatch):
    monkeypatch.setenv("MOGRIX_Y2_KEY", str(tmp_path / "nothing"))
    assert build(staged, key, tmp_path).path.is_file()


@pytest.mark.parametrize(
    "kind", ["unset", "empty", "absent", "folder", "text", "rsa", "public", "encrypted"]
)
def test_missing_key_is_an_error(staged, key, tmp_path, monkeypatch, kind):
    path = tmp_path / "key.pem"
    if kind == "folder":
        path.mkdir()
    elif kind == "text":
        path.write_text("not a key\n")
    elif kind == "rsa":
        openssl("genpkey", "-algorithm", "rsa", "-out", str(path))
    elif kind == "public":
        openssl("pkey", "-in", str(key), "-pubout", "-out", str(path))
    elif kind == "encrypted":
        openssl("pkey", "-in", str(key), "-aes256", "-passout", "pass:secret",
                "-out", str(path))
    if kind != "unset":
        monkeypatch.setenv("MOGRIX_Y2_KEY", "" if kind == "empty" else str(path))
    with pytest.raises(BundleError, match="signing key") as raised:
        build(staged, None, tmp_path)
    assert "\n" not in str(raised.value)
    assert not (tmp_path / "game.run").exists()


def test_key_never_appears_in_errors_or_the_file(
    staged, key, tmp_path, monkeypatch, capfd
):
    text = key.read_text()
    secret = text.splitlines()[1]
    data = build(staged, key, tmp_path).path.read_bytes()
    assert secret.encode() not in data
    # The key itself where its path belongs, by mistake.
    monkeypatch.setenv("MOGRIX_Y2_KEY", text)
    with pytest.raises(BundleError) as raised:
        build(staged, None, tmp_path)
    error = raised.value
    assert secret not in str(error)
    assert error.__cause__ is None
    assert error.__context__ is None or error.__suppress_context__
    assert secret not in "".join(capfd.readouterr())


# The output file


def test_out_has_mode_0755_and_replaces_the_old_file(staged, key, tmp_path):
    out = put(tmp_path, "out/game.run", b"old", 0o600)
    previous = os.umask(0o077)
    try:
        make_run(staged, FIELDS, key, out)
    finally:
        os.umask(previous)
    assert out.stat().st_mode & 0o7777 == 0o755
    assert out.read_bytes().startswith(STUB)
    assert os.listdir(out.parent) == ["game.run"]


def test_failure_leaves_no_partial_file(staged, key, tmp_path, monkeypatch):
    out = put(tmp_path, "out/game.run", b"old")

    def fail(*args):
        raise OSError("disk full")

    monkeypatch.setattr(os, "replace", fail)
    with pytest.raises(BundleError, match="disk full"):
        make_run(staged, FIELDS, key, out)
    assert out.read_bytes() == b"old"
    assert os.listdir(out.parent) == ["game.run"]


def test_out_in_a_missing_folder_is_an_error(staged, key, tmp_path):
    with pytest.raises(BundleError, match="cannot write"):
        make_run(staged, FIELDS, key, tmp_path / "nothing" / "game.run")


# The stub


def sh(run_path, path_dir, cwd):
    return run("/bin/sh", str(run_path), env={"PATH": str(path_dir)}, cwd=cwd)


def fake_app(folder, script='#!/bin/sh\nprintf "%s\\n" "$#" "$@"\n'):
    put(folder, "mogrix-app", script.encode(), 0o755)
    return folder


def test_stub_without_mogrix_app_says_so_and_exits_1(staged, key, tmp_path):
    out = build(staged, key, tmp_path).path
    empty = tmp_path / "empty"
    empty.mkdir()
    done = sh(out, empty, tmp_path)
    assert (done.returncode, done.stdout, done.stderr) == (1, b"", MESSAGE.encode())


def test_stub_hands_its_path_to_mogrix_app(staged, key, tmp_path):
    (tmp_path / "with space").mkdir()
    out = build(staged, key, tmp_path, "with space/my game.run").path
    fake = fake_app(tmp_path / "fake")
    for given in (str(out), "with space/my game.run", "./with space/my game.run"):
        done = sh(given, fake, tmp_path)
        assert done.returncode == 0, done.stderr
        assert done.stdout.decode() == f"2\ninstall\n{given}\n"
    direct = run(str(out), env={"PATH": str(fake)})
    assert direct.stdout.decode() == f"2\ninstall\n{out}\n"


@pytest.mark.parametrize("app", ["none", "works", "fails", "cannot start"])
def test_stub_never_reads_the_payload_as_script(staged, key, tmp_path, app):
    out = build(staged, key, tmp_path).path
    harmful = b"\ntouch ran-the-payload\n"
    out.write_bytes(out.read_bytes()[:8192] + harmful * 2000)
    folder = tmp_path / "path"
    folder.mkdir()
    # So that the payload would do harm if it were read.
    (folder / "touch").symlink_to("/usr/bin/touch")
    if app == "works":
        fake_app(folder, "#!/bin/sh\nexit 0\n")
    elif app == "fails":
        fake_app(folder, "#!/bin/sh\nexit 3\n")
    elif app == "cannot start":
        fake_app(folder, "#!/no/such/interpreter\n")
    done = sh(out, folder, tmp_path)
    assert not (tmp_path / "ran-the-payload").exists()
    if app == "cannot start":
        assert done.returncode in (126, 127)
    else:
        assert done.returncode == {"none": 1, "works": 0, "fails": 3}[app]
