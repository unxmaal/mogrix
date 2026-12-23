"""A level of LBreakoutHD can be played with the wheel and Select.

Build the game first: uv run mogrix y2 build lbreakouthd --target host
"""

from __future__ import annotations

from contextlib import contextmanager

from mogrix.y2.hostsim import SELECT
from tests.y2.lbhelpers import (
    find_paddle,
    launch,
    move_paddle,
    start_level,
    wait_for_picture,
    wait_menu,
)

#: Seconds in which a ball that was fired has left the paddle.
LAUNCH = 2.0


@contextmanager
def level(tmp_path):
    """The first level, just started, and its paddle, which is at the right."""
    with launch(tmp_path / "home") as sim:
        wait_menu(sim)
        start_level(sim)
        yield sim, find_paddle(sim)


def test_wheel_moves_paddle_both_ways(tmp_path):
    with level(tmp_path) as (sim, paddle):
        start = paddle.left(move_paddle(sim, -12))
        turned_back = paddle.left(move_paddle(sim, -3))
        turned = paddle.left(move_paddle(sim, 3))
    # Clockwise is to the right. A click is 16 pixels, or a little less or more
    # as the game rounds to its own coordinates.
    assert -52 <= turned_back - start <= -44
    assert 44 <= turned - turned_back <= 52


def clicks_to_the_wall(sim, paddle, step: int) -> int:
    """The number of single clicks that move the paddle before it stops."""
    place = paddle.left(move_paddle(sim, 0))
    for count in range(60):
        next_place = paddle.left(move_paddle(sim, step))
        if next_place == place:
            return count
        place = next_place
    raise AssertionError("the paddle had not reached the wall after 60 clicks")


def test_paddle_crosses_in_15_to_40_clicks(tmp_path):
    with level(tmp_path) as (sim, paddle):
        # From the right wall, where find_paddle leaves it, and back.
        to_left = clicks_to_the_wall(sim, paddle, -1)
        to_right = clicks_to_the_wall(sim, paddle, 1)
    assert 15 <= to_left <= 40
    assert 15 <= to_right <= 40


@contextmanager
def ball_on_the_paddle(tmp_path):
    """A level whose ball has lain on the paddle without being fired."""
    with level(tmp_path) as (sim, paddle):
        frame = move_paddle(sim, -12)
        ball = paddle.ball(frame)
        assert ball, "no ball on the paddle"
        # It stays there by itself, so that what follows is the button's doing.
        for _ in range(90):
            assert paddle.ball(sim.wait_frame()) == ball
        yield sim, paddle


def wait_fired(sim, paddle) -> None:
    wait_for_picture(
        sim, "ball fired", lambda frame: not paddle.ball(frame), LAUNCH
    )


def test_select_launches_the_ball(tmp_path):
    with ball_on_the_paddle(tmp_path) as (sim, paddle):
        sim.tap(SELECT)
        wait_fired(sim, paddle)


def test_a_quick_select_launches_the_ball(tmp_path):
    with ball_on_the_paddle(tmp_path) as (sim, paddle):
        sim.key(SELECT, True)
        sim.key(SELECT, False)
        wait_fired(sim, paddle)


def test_a_quick_select_while_turning_launches_the_ball(tmp_path):
    with ball_on_the_paddle(tmp_path) as (sim, paddle):
        # Other input before and after it must not hide the press.
        sim.wheel(-1)
        sim.key(SELECT, True)
        sim.key(SELECT, False)
        sim.wheel(1)
        wait_fired(sim, paddle)
