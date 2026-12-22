"""Play an app in a web browser."""

from __future__ import annotations


class PlayError(Exception):
    """Something that cannot be played. The message is one line."""


def resolve(target):
    """(argv, extra environment, home) for a recipe name or a program path."""
    raise NotImplementedError


class Player:
    """One running app and the web server that shows it."""

    def __init__(self, argv, home, env=None, host="127.0.0.1", port=8480):
        raise NotImplementedError
