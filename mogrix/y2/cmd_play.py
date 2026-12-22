"""mogrix y2 play."""

import signal
import threading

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
    """Play a recipe's app, or the program at a path, in a web browser.

    A NAME_OR_PATH with a `/` is a program. Whatever follows it goes to the
    program, so put the options of `play` before it.
    """
    from mogrix.y2 import play

    stop = threading.Event()
    # Before the app starts, so that none of these can leave it running.
    for number in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
        if number != signal.SIGHUP or signal.getsignal(number) != signal.SIG_IGN:
            signal.signal(number, lambda *_: stop.set())
    try:
        argv, env, home = play.resolve(name_or_path)
        player = play.Player([*argv, *args], home, env=env, host=host, port=port)
    except (play.PlayError, OSError) as error:
        raise click.ClickException(str(error)) from None

    try:
        if host not in ("127.0.0.1", "localhost"):
            click.echo(
                f"WARNING: listening on {host}: anyone who can reach it can "
                "control the app."
            )
        click.echo(f"Playing at {player.url}")
        click.echo(
            "From another computer, run this there and open the same address:\n"
            f"  ssh -L {player.port}:127.0.0.1:{player.port} <this computer>"
        )
        click.echo(f"The app's folder and log: {home}\nCtrl-C closes the app.")
        while not stop.is_set() and not player.wait(0.1):
            pass
    finally:
        player.close()
    if not stop.is_set():
        click.echo(player.message)
        if player.returncode:
            raise SystemExit(1)
