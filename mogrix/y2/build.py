"""Builds."""

STEP_TIMEOUT = 0


def build(name, target="host", say=print):
    raise NotImplementedError


def installed_files(name, target):
    raise NotImplementedError


def run_step(command, *args, **kwargs):
    raise NotImplementedError


def discard(*args, **kwargs):
    raise NotImplementedError
