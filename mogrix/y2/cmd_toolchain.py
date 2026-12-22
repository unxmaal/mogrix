"""mogrix y2 toolchain."""

import click


@click.command()
def command():
    """Download and unpack the ARM compiler that `--target arm` uses."""
    from mogrix.y2 import build, toolchain

    try:
        toolchain.install(say=click.echo)
    except (
        build.BuildError, toolchain.ToolchainError, OSError,
    ) as error:
        raise click.ClickException(str(error)) from None
