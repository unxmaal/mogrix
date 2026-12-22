"""mogrix y2 toolchain."""

import click


@click.command()
def command():
    """Download and unpack the ARM compiler that `--target arm` uses."""
    from mogrix.y2 import toolchain

    toolchain.install(say=click.echo)
