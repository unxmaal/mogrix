"""Point Y2Linux's pinned Alpine build tools at packages that still exist."""

LOCKS = ("tools/build/inputs.lock.json", "tools/build/connectivity-host.lock.json")


def refresh(locks, fetch=None):
    raise NotImplementedError


def refresh_tree(tree, fetch=None):
    raise NotImplementedError
