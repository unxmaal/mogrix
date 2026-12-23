"""LBreakoutHD's menus can be used with the wheel, Select and Back alone.

Build the game first: uv run mogrix y2 build lbreakouthd --target host
"""

from __future__ import annotations

from tests.y2.lbhelpers import (
    back,
    choose,
    count_items,
    launch,
    quit_game,
    read_config,
    save_picture,
    select,
    start_level,
    turn,
    wait_menu,
)

# Positions, as lbhelpers counts them.
RESUME, SETTINGS = 1, 2  # in the main menu, after New Game
DIFFICULTY = 1  # in New Game, after Start Original Levels
DIFFICULTIES = 5


def test_wheel_moves_the_selection(tmp_path):
    with launch(tmp_path / "home") as sim:
        first = wait_menu(sim)
        assert turn(sim, 1) != first
        assert turn(sim, -1) == first


def test_select_starts_a_game(tmp_path):
    with launch(tmp_path / "home") as sim:
        wait_menu(sim)
        save_picture(sim, "L5", "level", start_level(sim))


def test_menu_item_counts(tmp_path):
    with launch(tmp_path / "home") as sim:
        wait_menu(sim)
        save_picture(sim, "L5", "main")
        counts = {"main": count_items(sim)}
        choose(sim, 0)  # New Game
        wait_menu(sim)
        save_picture(sim, "L5", "new-game")
        counts["new game"] = count_items(sim)
        back(sim)  # to the main menu, New Game still selected
        choose(sim, SETTINGS)
        wait_menu(sim)
        save_picture(sim, "L5", "settings")
        counts["settings"] = count_items(sim)
        # The Back item, the last one, leads to the main menu again.
        choose(sim, -1)
        assert count_items(sim) == counts["main"]
    assert counts == {"main": 4, "new game": 3, "settings": 4}


def test_resume_game_without_a_saved_game_does_nothing(tmp_path):
    with launch(tmp_path / "home") as sim:
        wait_menu(sim)
        before = turn(sim, RESUME)
        save_picture(sim, "L5", "resume", before)
        select(sim)
        assert wait_menu(sim) == before
        turn(sim, -RESUME)
        quit_game(sim)


def test_select_changes_difficulty(tmp_path):
    with launch(tmp_path / "home") as sim:
        wait_menu(sim)
        choose(sim, 0)  # New Game
        assert count_items(sim) == 3
        seen = [turn(sim, DIFFICULTY)]
        for step in range(DIFFICULTIES):
            select(sim)
            seen.append(wait_menu(sim))
            save_picture(sim, "L5", f"difficulty-{step + 1}")
    # Every step shows another value, and after the last it begins again.
    assert len(set(seen[:-1])) == DIFFICULTIES
    assert seen[-1] == seen[0]


def test_changed_setting_survives_restart(tmp_path):
    home = tmp_path / "home"
    with launch(home) as sim:
        wait_menu(sim)
        choose(sim, SETTINGS)
        assert count_items(sim) == 4
        unchanged = wait_menu(sim)
        # Paddle Style, Ball Layer and Bonus Levels, each to its other value.
        for item in range(3):
            if item:
                turn(sim, 1)
            before = wait_menu(sim)
            select(sim)
            assert wait_menu(sim) != before, f"Select did not change item {item}"
        changed = turn(sim, -2)  # Paddle Style again
        assert changed != unchanged
        back(sim)
        turn(sim, -SETTINGS)
        quit_game(sim)
    written = read_config(home)
    names = ("convex", "ball_level", "add_bonus_levels")
    assert [written[name] for name in names] == ["0", "1", "0"]
    with launch(home) as sim:
        wait_menu(sim)
        choose(sim, SETTINGS)
        shown = wait_menu(sim)
        save_picture(sim, "L5", "settings-after-restart", shown)
        assert shown == changed
