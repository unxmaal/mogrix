"""The `mogrix y2` command group."""

import click


class Commands(click.Group):
    def list_commands(self, ctx):
        raise NotImplementedError

    def get_command(self, ctx, name):
        raise NotImplementedError


@click.group(cls=Commands)
def y2():
    """Build apps for the Innioasis Y2 player."""
