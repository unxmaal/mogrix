"""mogrix y2 publish."""

import click


@click.command()
@click.option("--key", required=True, help="The release's public key.")
@click.option("--out", required=True, help="The folder to write.")
@click.argument("bundles", nargs=-1)
def command(key, out, bundles):
    """Write the website's files for the signed armv7hf BUNDLES into --out.

    Without BUNDLES, every armv7hf bundle in the bundle output folder is taken.
    The folder is only written here; nothing is uploaded.
    """
    from mogrix.y2 import build, bundle, publish, recipe, toolchain

    try:
        publish.publish(key, out, bundles, say=click.echo)
    except (
        publish.PublishError, build.BuildError, bundle.BundleError,
        recipe.RecipeError, toolchain.ToolchainError, OSError,
    ) as error:
        raise click.ClickException(str(error)) from None
