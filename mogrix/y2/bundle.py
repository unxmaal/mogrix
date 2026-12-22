"""Write a `.run` file: an `sh` stub, a signature, a manifest and a tar.gz."""

from __future__ import annotations


class BundleError(Exception):
    """A bundle that cannot be written. The message is one line."""


def make_run(staged_dir, manifest, key, out):
    raise NotImplementedError
