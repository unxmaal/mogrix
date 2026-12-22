"""mogrix y2 build."""

import click


@click.command()
@click.argument("name")
@click.option("--target", default="host")
def command(name, target):
    raise NotImplementedError
