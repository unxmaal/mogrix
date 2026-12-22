"""The `mogrix y2` command group.

Every `mogrix/y2/cmd_<name>.py` that defines `command` is the subcommand
<name>. Modules are loaded only when used, so this file stays as it is.
"""

import importlib
import pkgutil

import click

import mogrix.y2


def _modules() -> dict:
    """Subcommand name -> (module name, its folder)."""
    return {
        found.name[4:].replace("_", "-"): (found.name, found.module_finder.path)
        for found in pkgutil.iter_modules(mogrix.y2.__path__)
        if found.name.startswith("cmd_")
    }


def _broken(name: str, message: str) -> click.Command:
    def fail(args):
        raise click.ClickException(message)

    return click.Command(
        name,
        callback=fail,
        params=[click.Argument(["args"], nargs=-1, type=click.UNPROCESSED)],
        context_settings={"ignore_unknown_options": True},
        help=message,
        short_help="(cannot be loaded)",
    )


class Commands(click.Group):
    def list_commands(self, ctx):
        return sorted(_modules())

    def get_command(self, ctx, name):
        found = _modules().get(name)
        if found is None:
            return None
        module, folder = found
        try:
            return importlib.import_module(f"mogrix.y2.{module}").command
        except Exception as error:
            return _broken(
                name,
                f"cannot load {folder}/{module}.py: {type(error).__name__}: {error}",
            )


@click.group(cls=Commands)
def y2():
    """Build apps for the Innioasis Y2 player."""
