"""mogrix y2 reborn."""

from pathlib import Path

import click

_FOLDER = click.Path(path_type=Path, file_okay=False)


@click.command()
@click.option(
    "--source", type=_FOLDER,
    help="The upstream Reborn clone, only read. [default: $W/src/Y2Reborn]",
)
@click.option(
    "--dest", type=_FOLDER,
    help="The repository to write. [default: $W/ours/Y2Reborn]",
)
@click.option(
    "--rules", type=_FOLDER,
    help="Holds pin.yaml and transform.yaml. [default: targets/y2/reborn]",
)
@click.option(
    "--out", type=_FOLDER,
    help="Where the report and the diff go. [default: $W]",
)
def command(source, dest, rules, out):
    """Apply our rules to the pinned Reborn and commit the result."""
    from mogrix.y2 import reborn, recipe

    try:
        reborn.make_tree(
            source or recipe.WORK / "src" / "Y2Reborn",
            dest or recipe.WORK / "ours" / "Y2Reborn",
            rules or recipe.TARGETS / "reborn",
            out or recipe.WORK,
            say=click.echo,
        )
    except (reborn.RebornError, OSError) as error:
        raise click.ClickException(str(error)) from None
