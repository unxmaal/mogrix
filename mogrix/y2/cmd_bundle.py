"""mogrix y2 bundle."""

import click


@click.command()
@click.argument("app")
@click.option(
    "--target", default="host", show_default=True,
    help="Which build to bundle: host or arm.",
)
def command(app, target):
    """Write the signed `.run` file of the built recipe APP.

    The private key is the file that MOGRIX_Y2_KEY names.
    """
    from mogrix.y2 import build, bundle, elfcheck, recipe, toolchain

    try:
        made = bundle.bundle_app(app, target, say=click.echo)
        size = made.path.stat().st_size / (1 << 20)
    except (
        build.BuildError, bundle.BundleError, elfcheck.ElfError,
        recipe.RecipeError, toolchain.ToolchainError, OSError,
    ) as error:
        raise click.ClickException(str(error)) from None
    click.echo(f"path:   {made.path}")
    click.echo(f"sha256: {made.sha256}")
    click.echo(f"size:   {size:.1f} MiB")
