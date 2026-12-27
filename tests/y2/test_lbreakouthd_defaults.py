"""LBreakoutHD starts with settings that suit the player.

Build the game first: uv run mogrix y2 build lbreakouthd --target host
"""

from __future__ import annotations

import shutil
import time

from mogrix.y2.hostsim import SELECT
from tests.y2.lbhelpers import (
    config_path,
    game_prefix,
    launch,
    quit_game,
    read_config,
    save_picture,
    turn_without_a_pause,
    wait_menu,
)

WIDTH, HEIGHT = 480, 360

#: What a first run is to write: Classic is the 4:3 theme, mode 0 is fullscreen.
DEFAULTS = {
    "theme": "Classic",
    "theme_id": "0",  # the themes are Classic and Standard, in this order
    "mode": "0",
    "rel_motion": "1",
    "sound": "0",
    "player0": "Player",
    "gp_enabled": "0",
}


def run_and_quit(home, app_dir=None) -> dict[str, str]:
    """Start the game, leave it through Quit and give the settings it wrote."""
    with launch(home, app_dir) as sim:
        wait_menu(sim)
        quit_game(sim)
    return read_config(home)


def test_first_run_config(tmp_path):
    written = run_and_quit(tmp_path / "home")
    assert {name: written[name] for name in DEFAULTS} == DEFAULTS


def test_settings_that_exist_win_over_the_defaults(tmp_path):
    home = tmp_path / "home"
    theirs = {
        "theme": "Standard",
        "rel_motion": "0",
        "sound": "1",
        "player0": "Alice",
        "gp_enabled": "1",
    }
    path = config_path(home)
    path.parent.mkdir(parents=True)
    # theme_id is of another theme: the name is what counts.
    lines = [f"{name}={value}" for name, value in theirs.items()]
    path.write_text("\n".join([*lines, "theme_id=0"]) + "\n")
    written = run_and_quit(home)
    assert {name: written[name] for name in theirs} == theirs
    assert written["theme_id"] == "1"


def test_classic_is_found_by_name_not_by_position(tmp_path):
    prefix = game_prefix()
    app = tmp_path / "app"
    for folder in ("bin", "lib", "share/lbreakouthd"):
        shutil.copytree(prefix / folder, app / folder, symlinks=True)
    # A theme that sorts before Classic, so that Classic is no longer first.
    (app / "share/lbreakouthd/themes/Aardvark").mkdir()
    written = run_and_quit(tmp_path / "home", app)
    assert written["theme_count"] == "3"
    assert (written["theme"], written["theme_id"]) == ("Classic", "1")


def test_picture_fills_480x360(tmp_path):
    with launch(tmp_path / "home") as sim:
        frame = wait_menu(sim)
        save_picture(sim, "L4", "menu", frame)
    pixels = memoryview(frame).cast("I").tolist()
    edges = {
        "top": pixels[:WIDTH],
        "bottom": pixels[-WIDTH:],
        "left": pixels[::WIDTH],
        "right": pixels[WIDTH - 1 :: WIDTH],
    }
    assert len(pixels) == WIDTH * HEIGHT
    assert [name for name, edge in edges.items() if len(set(edge)) == 1] == []


def test_menu_draws_at_most_70_frames_a_second(tmp_path):
    with launch(tmp_path / "home") as sim:
        wait_menu(sim)
        first, start = sim.frames, time.monotonic()
        time.sleep(2)
        rate = (sim.frames - first) / (time.monotonic() - start)
    # Enough to stay smooth, and no more than the screen can show.
    assert 25 <= rate <= 70


def seconds_to_quit(home, turns) -> float:
    """The time from turning the wheel by `turns` and Select until the end.

    Quit, the last item, must be the one that is selected after the turns.
    """
    with launch(home) as sim:
        wait_menu(sim)
        start = time.monotonic()
        for clicks in turns:
            sim.wheel(clicks)
        quit_clicked = time.monotonic()
        # The wheel is queued ahead of Select, so it is all handled first.
        sim.tap(SELECT)
        while sim.returncode is None:
            assert time.monotonic() < quit_clicked + 30, "the game did not end"
            time.sleep(0.005)
        return time.monotonic() - start


def test_many_clicks_at_once_are_handled_within_a_few_frames(tmp_path):
    one = seconds_to_quit(tmp_path / "one", [-1])
    # Ten clicks down and ten up again, then one up to the last item.
    many = seconds_to_quit(tmp_path / "many", [10, -10, -1])
    # A wait of 16 ms after each of the 40 extra events would add 0.64 s.
    assert many - one < 0.25


def pictures_to_quit(home, turns) -> int:
    """As `seconds_to_quit`, but the pictures drawn until the end."""
    with launch(home) as sim:
        wait_menu(sim)
        first = sim.frames
        for clicks in turns:
            sim.wheel(clicks)
        quit_game_now(sim)
        return sim.frames - first


def quit_game_now(sim) -> None:
    """Select Quit, which the wheel has just been turned to."""
    sim.tap(SELECT)
    end = time.monotonic() + 30
    while sim.returncode is None:
        assert time.monotonic() < end, "the game did not end"
        time.sleep(0.005)


def test_many_clicks_at_once_draw_few_pictures(tmp_path):
    one = pictures_to_quit(tmp_path / "one", [-1])
    many = pictures_to_quit(tmp_path / "many", [10, -10, -1])
    # The fade is in both. A picture for each of the 40 extra events, which is
    # what a slow player falls behind with, would be 40 more.
    print(f"pictures: {one} for one click, {many} for 21")
    assert many - one <= 10


def test_menu_still_draws_while_the_wheel_never_rests(tmp_path):
    with launch(tmp_path / "home") as sim:
        wait_menu(sim)
        pictures = turn_without_a_pause(sim, 2)
    print(f"pictures in 2 s: {pictures}")
    assert pictures >= 10
