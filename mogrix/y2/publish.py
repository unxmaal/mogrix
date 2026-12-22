"""Write the folder of files for the website. Nothing is uploaded."""

from __future__ import annotations


class PublishError(Exception):
    """A folder that cannot be written. The message is one line."""


def publish(key, out, bundles=(), say=print):
    raise NotImplementedError("publish")
