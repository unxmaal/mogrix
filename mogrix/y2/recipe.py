"""Recipes."""

from pathlib import Path

WORK = Path("/mnt/build/y2")
TARGETS = Path(__file__).resolve().parents[2] / "targets" / "y2"


class RecipeError(Exception):
    pass


def load(name):
    raise NotImplementedError


def order(name):
    raise NotImplementedError


def prefix_dir(target):
    raise NotImplementedError


def logs_dir():
    raise NotImplementedError
