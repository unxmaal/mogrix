"""mogrix y2 play."""

import click


@click.command(
    context_settings={"ignore_unknown_options": True, "allow_interspersed_args": False}
)
@click.option("--host", default="127.0.0.1", show_default=True, help="Where to listen.")
@click.option(
    "--port", default=8480, show_default=True, type=click.IntRange(0, 65535),
    help="The port; 0 picks a free one.",
)
@click.argument("name_or_path")
@click.argument("args", nargs=-1, type=click.UNPROCESSED)
def command(host, port, name_or_path, args):
    """Play a recipe's app, or the program at a path, in a web browser."""
    raise NotImplementedError("the server is not written")
