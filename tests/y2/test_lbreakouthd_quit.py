"""LBreakoutHD can be paused, left and closed without a keyboard.

Build the game first: uv run mogrix y2 build lbreakouthd --target host

The player has a wheel, Select and Back, and can close the game or hide it at
any moment. A game that is to end is closed here and must exit by itself
within two seconds, with exit code 0.
"""

from __future__ import annotations

import re
import time
from contextlib import contextmanager

import pytest

from mogrix.y2.hostsim import BACK, SELECT
from tests.y2.lbhelpers import (
    at_a_prompt,
    brightness,
    chart_scores,
    choose,
    close_game,
    game_prefix,
    launch,
    lose_ball,
    move_paddle,
    press_back,
    read_config,
    read_save,
    resume_game,
    save_path,
    save_picture,
    select,
    start_level,
    turn,
    turn_without_a_pause,
    wait_darkened,
    wait_first_picture,
    wait_for_picture,
    wait_menu,
    wait_playing,
    write_chart,
    write_save,
)

SETTINGS = 2  # in the main menu
#: A score that no short play comes near.
SCORE = 12345
#: A mini game, which has one level: when its ball is lost the game is over,
#: after a message.
MINI_GAME = "!SITTING_DUCKS!"


@contextmanager
def game(home):
    with launch(home) as sim:
        wait_menu(sim)
        yield sim


def wait_bright(sim, level):
    """A frame in which the level is no longer darkened."""
    return wait_for_picture(
        sim, "level again",
        lambda frame: brightness(frame) > 0.7 * brightness(level),
    )


def wait_running(sim, level):
    """The game goes on: the wheel moves the paddle."""
    wait_bright(sim, level)
    left = move_paddle(sim, -100)
    assert move_paddle(sim, 100) != left


def resumed_on_the_right(sim):
    """Resume the saved game and move the paddle to the right wall."""
    level = resume_game(sim)
    move_paddle(sim, 100)
    return level


def test_back_pauses_and_back_again_resumes(tmp_path):
    with game(tmp_path / "home") as sim:
        level = start_level(sim)
        for _ in range(2):
            press_back(sim)
            prompt = wait_darkened(sim, level)
            save_picture(sim, "L7", "quit-prompt", prompt)
            press_back(sim)
            wait_running(sim, level)


def pictures_of_the_prompt(sim, level, clicks):
    """Pictures of the prompt drawn after `clicks` at once and then Back."""
    press_back(sim)
    prompt = wait_darkened(sim, level)
    pictures, take = [], sim._take_frame

    def keep(buffer):
        take(buffer)
        pictures.append(sim._latest)

    sim._take_frame = keep  # every picture: wait_frame may miss some
    for _ in range(abs(clicks)):
        sim.wheel(1 if clicks > 0 else -1)
    press_back(sim)
    wait_running(sim, level)
    del sim._take_frame
    return next(i for i, picture in enumerate(pictures) if picture != prompt)


def test_the_prompt_answers_at_once_after_many_clicks(tmp_path):
    with game(tmp_path / "home") as sim:
        level = start_level(sim)
        one = pictures_of_the_prompt(sim, level, 1)
        many = pictures_of_the_prompt(sim, level, 21)
    # The prompt waits 20 ms before each picture: one for each of the 40 extra
    # events would make the answer 0.8 s late.
    print(f"pictures: {one} for one click, {many} for 21")
    assert many - one <= 10


def test_the_prompt_still_draws_while_the_wheel_never_rests(tmp_path):
    with game(tmp_path / "home") as sim:
        at_the_quit_prompt(sim)
        pictures = turn_without_a_pause(sim, 2)
    print(f"pictures in 2 s: {pictures}")
    assert pictures >= 10


def test_back_then_select_leaves_the_game(tmp_path):
    home = tmp_path / "home"
    with game(home) as sim:
        level = start_level(sim)
        press_back(sim)
        wait_darkened(sim, level)
        assert not save_path(home).exists()
        sim.tap(SELECT)
        menu = wait_menu(sim)
        save_picture(sim, "L7", "menu-after-leaving", menu)
        assert read_save(home)["levelset"] == "LBreakoutHD"
        assert sim.returncode is None


def test_no_text_mentions_y_n():
    view = game_prefix() / "src" / "lbreakouthd" / "src" / "view.cpp"
    texts = re.findall(r'_\(\s*"((?:[^"\\]|\\.)*)"', view.read_text())
    assert "Start Original Levels" in texts  # they are found
    assert [text for text in texts if "y/n" in text] == []


def test_every_waiting_screen_can_be_left(tmp_path):
    # A message, and the high scores after it.
    home = tmp_path / "message"
    write_save(home, levelset=MINI_GAME)
    with game(home) as sim:
        level = resumed_on_the_right(sim)
        message = lose_ball(sim, level, at_a_prompt)
        save_picture(sim, "L7", "message", message)
        sim.tap(SELECT)
        scores = wait_darkened(sim, level)
        assert scores != message
        save_picture(sim, "L7", "high-scores-after-message", scores)
        press_back(sim)
        wait_menu(sim)
        assert not save_path(home).exists()
    # Buy Continue?, and the high scores left with Select.
    home = tmp_path / "continue"
    write_save(home, score=SCORE)
    write_chart(home)
    with game(home) as sim:
        level = resumed_on_the_right(sim)
        prompt = lose_ball(sim, level, at_a_prompt)
        save_picture(sim, "L7", "buy-continue", prompt)
        press_back(sim)
        scores = wait_darkened(sim, level)
        assert scores != prompt
        save_picture(sim, "L7", "high-scores", scores)
        sim.tap(SELECT)
        wait_menu(sim)
        assert not save_path(home).exists()


def test_close_saves_and_exits_within_2_seconds(tmp_path):
    # Settings, from a menu.
    home = tmp_path / "menu"
    with game(home) as sim:
        choose(sim, SETTINGS)
        select(sim)  # Paddle Style, to its other value
        wait_menu(sim)
        close_game(sim, "menu")
    assert read_config(home)["convex"] == "0"
    # The game and the settings, from play.
    home = tmp_path / "play"
    with game(home) as sim:
        start_level(sim)
        close_game(sim, "play")
    assert read_save(home)["levelset"] == "LBreakoutHD"
    assert read_config(home)["convex"] == "1"


def test_high_score_survives_restart(tmp_path):
    home = tmp_path / "home"
    write_save(home, score=SCORE)
    write_chart(home)
    with game(home) as sim:
        level = resumed_on_the_right(sim)
        lose_ball(sim, level, at_a_prompt)  # Buy Continue?
        press_back(sim)
        wait_darkened(sim, level)  # the high scores
        press_back(sim)
        wait_menu(sim)
        close_game(sim, "menu after game over")
    [score] = chart_scores(home)
    assert score >= SCORE
    with game(home) as sim:
        close_game(sim, "menu")
    assert chart_scores(home) == [score]


def test_close_during_a_prompt_is_not_a_yes(tmp_path):
    home = tmp_path / "home"
    write_save(home, score=SCORE)
    write_chart(home)
    with game(home) as sim:
        level = resumed_on_the_right(sim)
        lose_ball(sim, level, at_a_prompt)  # Buy Continue?
        close_game(sim, "Buy Continue?")
    # The game is over: its score was not spent and is in the chart.
    assert not save_path(home).exists()
    [score] = chart_scores(home)
    assert score >= SCORE


# Moments at which to close. Each takes a game at its main menu and leaves it
# in that state; `home` is as `prepare` left it.


def in_a_menu(sim):
    pass


def behind_a_turn_of_the_wheel(sim):
    sim.wheel(100)  # two hundred events, one of which a frame takes


def while_the_wheel_never_rests(sim):
    turn_without_a_pause(sim, 1)


def at_the_prompt_while_the_wheel_never_rests(sim):
    at_the_quit_prompt(sim)
    turn_without_a_pause(sim, 1)


def in_the_fade_to_a_level(sim):
    choose(sim, 0)  # New Game
    menu = wait_menu(sim)
    sim.tap(SELECT)
    wait_for_picture(
        sim, "fade",
        lambda frame: brightness(frame) < 0.7 * brightness(menu),
    )


def while_select_is_still_held(sim):
    """After a fade the game waits for every button to be up."""
    choose(sim, 0)  # New Game
    wait_menu(sim)
    sim.key(SELECT, True)
    wait_for_picture(sim, "black screen", lambda frame: brightness(frame) == 0)


def in_play(sim):
    start_level(sim)


def at_the_quit_prompt(sim):
    level = start_level(sim)
    press_back(sim)
    wait_darkened(sim, level)


def with_back_held_at_the_prompt(sim):
    at_the_quit_prompt(sim)
    sim.key(BACK, True)
    time.sleep(0.3)


def at_the_prompt_of_a_hidden_game(sim):
    start_level(sim)
    sim.visible(False)
    time.sleep(0.5)


def at_a_message(sim):
    level = resumed_on_the_right(sim)
    lose_ball(sim, level, at_a_prompt)


def at_the_high_scores(sim):
    level = resumed_on_the_right(sim)
    lose_ball(sim, level, at_a_prompt)
    press_back(sim)
    wait_darkened(sim, level)


def in_the_fade_after_a_lost_life(sim):
    level = resumed_on_the_right(sim)
    lose_ball(sim, level, lambda dark, still: dark < 0.6)


def nothing(home):
    pass


def a_mini_game(home):
    write_save(home, levelset=MINI_GAME)


def a_last_life(home):
    write_save(home, score=SCORE)


MOMENTS = {
    in_a_menu: nothing,
    behind_a_turn_of_the_wheel: nothing,
    while_the_wheel_never_rests: nothing,
    at_the_prompt_while_the_wheel_never_rests: nothing,
    in_the_fade_to_a_level: nothing,
    while_select_is_still_held: nothing,
    in_play: nothing,
    at_the_quit_prompt: nothing,
    with_back_held_at_the_prompt: nothing,
    at_the_prompt_of_a_hidden_game: nothing,
    at_a_message: a_mini_game,
    at_the_high_scores: a_last_life,
}


@pytest.mark.parametrize("moment", MOMENTS, ids=lambda moment: moment.__name__)
def test_close_works_at_every_moment(tmp_path, moment):
    home = tmp_path / "home"
    MOMENTS[moment](home)
    with game(home) as sim:
        moment(sim)
        close_game(sim, moment.__name__)
    assert read_config(home)["theme"] == "Classic"  # the settings were written


def test_close_while_the_game_starts(tmp_path):
    with launch(tmp_path / "home") as sim:
        wait_first_picture(sim)
        close_game(sim, "start")


def check_resume(home, saved):
    """Resume Game continues with the level, lives and score that were saved."""
    with game(home) as sim:
        level = resume_game(sim)
        save_picture(sim, "L7", "resumed", level)
        close_game(sim, "resumed play")
    assert read_save(home) == saved


def test_close_during_play_keeps_the_game(tmp_path):
    home = tmp_path / "home"
    write_save(home, level=2, score=SCORE, lives=3)
    before = read_save(home)
    with game(home) as sim:
        resume_game(sim)
        save_path(home).unlink()  # so that closing has to write it
        close_game(sim, "play")
    assert read_save(home) == before
    check_resume(home, before)


def test_close_during_the_fade_to_a_level_keeps_the_game(tmp_path):
    home = tmp_path / "home"
    with game(home) as sim:
        in_the_fade_to_a_level(sim)
        close_game(sim, "fade")
    saved = read_save(home)
    assert (saved["level"], saved["score"]) == ("0", "0")
    check_resume(home, saved)


def test_close_between_lives_keeps_the_game(tmp_path):
    home = tmp_path / "home"
    write_save(home, score=SCORE, lives=2)
    with game(home) as sim:
        in_the_fade_after_a_lost_life(sim)
        close_game(sim, "fade after a lost life")
    saved = read_save(home)
    assert (saved["level"], saved["lives"]) == ("0", "1")
    assert int(saved["score"]) >= SCORE
    check_resume(home, saved)


def test_hidden_pauses_the_game(tmp_path):
    with game(tmp_path / "home") as sim:
        # Hidden and shown in a menu: a game started later is not paused.
        sim.visible(False)
        time.sleep(0.3)
        sim.visible(True)
        level = start_level(sim)
        wait_running(sim, level)
        sim.visible(False)
        time.sleep(1.0)
        sim.visible(True)
        prompt = wait_darkened(sim, level)
        save_picture(sim, "L7", "after-hidden", prompt)
        press_back(sim)
        wait_running(sim, level)
        # Hidden again while the prompt is open: one Back is still enough.
        press_back(sim)
        wait_darkened(sim, level)
        sim.visible(False)
        time.sleep(0.3)
        sim.visible(True)
        press_back(sim)
        wait_running(sim, level)


def test_hidden_during_a_fade_pauses_the_level_that_follows(tmp_path):
    with game(tmp_path / "home") as sim:
        choose(sim, 0)  # New Game
        menu = wait_menu(sim)
        sim.tap(SELECT)
        wait_for_picture(
            sim, "fade",
            lambda frame: brightness(frame) < 0.7 * brightness(menu),
        )
        sim.visible(False)
        time.sleep(1.5)
        sim.visible(True)
        prompt = sim.wait_stable(quiet=1.5, timeout=15)
        press_back(sim)
        level = wait_playing(sim, menu)
        assert brightness(prompt) < 0.5 * brightness(level)
