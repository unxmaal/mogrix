"""mogrix y2 build."""

import click


@click.command()
@click.argument("name")
@click.option(
    "--target", default="host", show_default=True, help="What to build for."
)
def command(name, target):
    """Build targets/y2/NAME/recipe.yaml and what it needs."""
    from mogrix.y2 import build, recipe, toolchain

    try:
        build.build(name, target, say=click.echo)
    except (
        build.BuildError, recipe.RecipeError, toolchain.ToolchainError, OSError,
    ) as error:
        raise click.ClickException(str(error)) from None
