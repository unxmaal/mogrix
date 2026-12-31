"""A pretend player: runs an app as the Rust host does, for tests.

The app is started as section 2.3 of the runbook says, and judged as
`targets/y2/apphost/src/session.rs` judges it. `HostSim.__init__` shows the
interface:

    with HostSim([program, "arg"], home) as sim:
        frame = sim.wait_stable()
        sim.wheel(1)
        assert sim.close() == 0

With `sound=True` the app has sound, as lane N of the runbook says: a pipe as
descriptor 5, which is read at the speed of playback. `played` and `wait_sound`
give what was read. With `document=path` the app is handed that file to read.

With `reads=True` the app may read the SD card, over a socket of its own that
`MOGRIX_FILES_FD` names. The folder `card` is that card. `lend_card`, `pull_card`
and `insert_card` do what happens on the player. The answers come from
`mogrix-cardhost`, which is the player's own code:

    cargo build --manifest-path targets/y2/apphost/Cargo.toml

With `near=True` the app may ask what is near. Nothing answers by itself: the
player's end of that socket is `near`, and the test reads and answers there.

One thread does all the work: it starts the app, answers its messages, copies
its output to the log and reaps it. It lives exactly as long as the app, which
matters because the app's parent-death signal is tied to it.

The app is not started with `preexec_fn`, which can deadlock in a program with
threads. A new Python interpreter, `_LAUNCHER`, sets the process up and then
replaces itself with the app.
"""

from __future__ import annotations

import fcntl
import json
import mmap
import os
import select
import signal
import socket
import struct
import subprocess
import sys
import threading
import time
import zlib
from pathlib import Path

SELECT = 1
BACK = 2
PLAY_PAUSE = 3
NEXT = 4
PREVIOUS = 5

_WIDTH, _HEIGHT = 480, 360
_BUFFER = _WIDTH * _HEIGHT * 4
_LOG_CAP = 256 * 1024
# The most of the log that is quoted in an error.
_TAIL_LINES = 20
# How long a test waits for the app to ask what is near.
_NEAR_LIMIT = 10.0
# The most that is still read once the app has ended.
_LAST_READ_CAP = 1024 * 1024
# How long an app has to exit, after CLOSE or after closing its socket.
_EXIT_LIMIT = 2.0
# How long an app has to let go of a card that is going.
_RELEASE_LIMIT = 2.0
# How long a method waits for the thread to finish with an ended app.
_END_LIMIT = 10.0

# The sound pipe holds S16LE stereo at 44100 Hz, which is this much a second.
_SOUND_RATE = 44100 * 4
_SOUND_PIPE = 16 * 1024
_SOUND_CHUNK = 4096
# What a player reads ahead: the most time that is made up after a silence.
_SOUND_SLACK = 0.1
# How often the pipe is read, and the most reads each time.
_SOUND_TICK = 0.01
_SOUND_READS = 16

# Message types of the host protocol.
_HELLO, _FRAME = 1, 2
_WELCOME, _RELEASE, _KEY, _WHEEL, _CLOSE, _VISIBLE = range(101, 107)
_QUIET = 107
_MESSAGE = struct.Struct("<HHi")

# Run by `python -I -S -c`. Arguments: the socket, the frame memory, a pipe for
# the error if the program cannot be started, the parent, the sound pipe or -1,
# the document or -1, the socket for the card or -1, the socket for what is near
# or -1, the environment as JSON, and the program with its arguments.
_LAUNCHER = """
import ctypes, fcntl, json, os, resource, signal, sys

sock, memory, status, parent, *extra = (int(value) for value in sys.argv[1:9])
status = fcntl.fcntl(status, fcntl.F_DUPFD_CLOEXEC, 10)
try:
    env = json.loads(sys.argv[9])
    command = sys.argv[10:]
    sock = fcntl.fcntl(sock, fcntl.F_DUPFD_CLOEXEC, 10)
    memory = fcntl.fcntl(memory, fcntl.F_DUPFD_CLOEXEC, 10)
    extra = [fcntl.fcntl(n, fcntl.F_DUPFD_CLOEXEC, 10) for n in extra if n >= 0]
    os.dup2(sock, 3)
    os.dup2(memory, 4)
    kept = 5
    for number in extra:  # the sound pipe, the document, the two sockets
        os.dup2(number, kept)
        kept += 1
    for name in os.listdir("/proc/self/fd"):
        number = int(name)
        if number >= kept and number != status:
            try:
                os.close(number)
            except OSError:
                pass  # the one that listed the folder
    # Python ignores SIGPIPE and SIGXFSZ, which would last past exec.
    for number in signal.valid_signals():
        try:
            signal.signal(number, signal.SIG_DFL)
        except (OSError, ValueError):
            pass  # SIGKILL and SIGSTOP cannot be changed
    signal.pthread_sigmask(signal.SIG_SETMASK, [])
    resource.setrlimit(resource.RLIMIT_NOFILE, (256, 256))
    resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
    libc = ctypes.CDLL(None, use_errno=True)

    def prctl(option, value):
        arguments = [ctypes.c_ulong(value)] + [ctypes.c_ulong(0)] * 3
        if libc.prctl(option, *arguments) != 0:
            raise OSError(ctypes.get_errno(), "prctl failed")

    prctl(38, 1)  # PR_SET_NO_NEW_PRIVS
    prctl(1, signal.SIGKILL)  # PR_SET_PDEATHSIG
    if os.getppid() != parent:
        os._exit(127)  # the parent is gone already
    os.execve(command[0], command, env)
except BaseException as error:
    os.write(status, str(error).encode(errors="replace"))
    os._exit(127)
"""


class ProtocolError(Exception):
    """The app broke the host protocol, and was killed."""


class AppEnded(Exception):
    """The app is over. `returncode` is as in `subprocess`."""

    def __init__(self, returncode: int, message: str):
        super().__init__(message)
        self.returncode = returncode


class HostSim:
    """One running app and the player it thinks it is on.

    All methods may be called from any thread. A protocol error raises
    `ProtocolError` and an app that ended raises `AppEnded`, from whichever
    method is called next. Once that has happened, `latest_frame`, `buffer`
    and `save_png` answer again, so that the last picture can be looked at.
    """

    HELLO_LIMIT = 5.0
    IDLE_LIMIT = 300.0
    #: The same for an app with sound.
    SOUND_IDLE_LIMIT = 30 * 60.0
    #: How long after a sound an app can still be heard.
    HEARD = 30.0

    #: The program that is the player's side of the SD card.
    CARD_HOST = (
        Path(__file__).resolve().parents[2]
        / "targets/y2/apphost/target/debug/mogrix-cardhost"
    )

    def __init__(
        self, argv, home, env=None, auto_release=True, sound=None, document=None,
        reads=None, card=None, near=False,
    ):
        """Start `argv`, whose first item is the program's path.

        `home` is the app's `HOME`, and `home/app.log` receives its output.
        `env` adds to or replaces the environment of the contract. Returns when
        the program is running; raises OSError if it cannot be started.

        `sound` is the manifest's key. With True the app has the sound pipe.
        With False it has none, and `quiet` and the media keys are not sent to
        it, as the player does. None, when nothing is said, gives no pipe and
        sends them all the same.

        `document` is the path of a file that the app is to open. The app has
        it as a descriptor to read from, after the sound pipe if there is one,
        and is told its number and the file's name.

        `reads` says that the manifest has `"reads": "sd"`. `card` is then the
        folder that is the card at the start, or None if there is none.

        `near` says that the manifest has a `near`. The app then has one more
        socket, its last descriptor.
        """
        if card is not None:
            if not reads:
                raise ValueError("a card needs reads=True")
            card = self._card_folder(card)
        self._first_card = () if card is None else (_card_name(card), card)
        if reads and not os.access(self.CARD_HOST, os.X_OK):
            raise FileNotFoundError(
                f"{self.CARD_HOST} is missing: build it with cargo build"
            )
        self.reads = bool(reads)
        #: The player's end of the socket for what is near, while the app runs.
        self.near = None
        self._gives_near = near
        self.sound = sound
        argv = [os.fspath(item) for item in argv]
        argv[0] = os.path.abspath(argv[0])
        self.home = Path(os.path.abspath(home))
        self.home.mkdir(parents=True, exist_ok=True)
        self.log_path = self.home / "app.log"
        self.auto_release = auto_release
        #: The number of FRAME messages received.
        self.frames = 0
        #: The app's process id, which is also its process group.
        self.pid = None
        #: The exit code, once the app has ended.
        self.returncode = None

        env = dict(env or {})
        app_dir = env.get("MOGRIX_APP_DIR", str(Path(argv[0]).parent.parent))
        self._env = {
            "MOGRIX_HOST_FD": "3",
            "MOGRIX_FB_FD": "4",
            "MOGRIX_APP_DIR": app_dir,
            "HOME": str(self.home),
            "PATH": "/usr/bin:/bin",
            "LD_LIBRARY_PATH": f"{app_dir}/lib",
            "SDL_VIDEODRIVER": "mogrix",
            "SDL_RENDER_DRIVER": "software",
            "SDL_AUDIODRIVER": "dummy",
        } | ({"MOGRIX_SOUND_FD": "5"} if sound else {})
        self._document = document
        number = 6 if sound else 5
        if document is not None:
            self._env["MOGRIX_DOCUMENT_FD"] = str(number)
            self._env["MOGRIX_DOCUMENT_NAME"] = Path(document).name
            number += 1
        if reads:
            self._env["MOGRIX_FILES_FD"] = str(number)
            number += 1
        if near:
            self._env["MOGRIX_NEAR_FD"] = str(number)
        self._env |= env

        # Guards everything below, and is notified of every change.
        self._changed = threading.Condition()
        self._latest = None
        self._changed_at = 0.0
        self._waiters = []  # one-item lists, each for the next frame
        self._held = [False, False]
        self._greeted = self._welcomed = False
        self._visible = True
        self._hung_up = None  # since when nothing can be sent or will come
        self._eof = False
        self._disconnected = False
        self._closing = None  # when CLOSE was asked for
        self._idle_closed = False
        self._error = None  # how the app broke the protocol
        self._crash = None  # a fault of HostSim's own
        self._reported = False
        self._done = False
        self._final_buffers = None
        self._sound = None  # the read end of the sound pipe, while it is read
        self._played = []  # (time, whole frames), as read
        self._half = b""  # the start of a frame whose rest has not come
        self._quieted = False  # what the app writes is thrown away
        self._heard = None  # when a sample that was not zero was last read
        self._due = 0.0  # when the next byte of sound is to be played
        self._started_at = self._last_input = time.monotonic()
        self._socket = None
        self._wake = None
        self._card_host = None  # the process, while it runs
        self._card_said = b""  # what of its output is not yet a whole line
        self._card_asked = self._card_done = 0  # commands
        self._card_going = None  # since when it waits for the app to let go
        self._card_kept = False  # the app was closed for not doing so

        self._startup_error = None
        started = threading.Event()
        self._thread = threading.Thread(
            target=self._run, args=(argv, started), name="hostsim", daemon=True
        )
        self._thread.start()
        started.wait()
        if self._startup_error is not None:
            self._thread.join()
            raise self._startup_error

    def __enter__(self):
        return self

    def __exit__(self, kind, value, traceback):
        try:
            self._close()
        finally:
            # A test must not pass over an app that broke the protocol.
            if kind is None:
                with self._changed:
                    if self._error is not None and not self._reported:
                        self._check()

    # What tests call.

    def wait_frame(self, timeout=5):
        """The next frame that arrives after this call, as RGBA bytes."""
        deadline = time.monotonic() + timeout
        with self._changed:
            self._check()
            waiter = [None]
            self._waiters.append(waiter)
            try:
                while waiter[0] is None:
                    self._check()
                    left = deadline - time.monotonic()
                    if left <= 0:
                        raise TimeoutError(self._describe(f"no frame in {timeout} s"))
                    self._changed.wait(left)
                return waiter[0]
            finally:
                self._waiters = [other for other in self._waiters if other is not waiter]

    def wait_stable(self, quiet=0.5, timeout=10):
        """The picture, once it has not changed for `quiet` seconds.

        The time counts from this call at the earliest, so that an app has that
        long to react to what was done just before. Frames may stop or go on.
        """
        start = time.monotonic()
        with self._changed:
            while True:
                self._check()
                now = time.monotonic()
                left = start + timeout - now
                if self._latest is not None:
                    settle = max(start, self._changed_at) + quiet - now
                    if settle <= 0:
                        return self._latest
                    wait = min(settle, left)
                else:
                    wait = left
                if left <= 0:
                    raise TimeoutError(
                        self._describe(f"the picture did not settle in {timeout} s")
                    )
                self._changed.wait(wait)

    def latest_frame(self):
        """The newest frame, or None."""
        with self._changed:
            self._check(passive=True)
            return self._latest

    def buffer(self, n):
        """The bytes now in buffer 0 or 1, as the app left them."""
        if n not in (0, 1):
            raise ValueError(f"there is no buffer {n}")
        with self._changed:
            self._check(passive=True)
            if self._final_buffers is not None:
                return self._final_buffers[n]
            return self._memory[n * _BUFFER : (n + 1) * _BUFFER]

    def save_png(self, path, frame=None):
        """Write `frame`, or else the newest one, as a PNG file."""
        if frame is None:
            frame = self.latest_frame()
        if frame is None:
            raise RuntimeError("there is no frame to save yet")
        if len(frame) != _BUFFER:
            raise ValueError(f"a frame is {_BUFFER} bytes, not {len(frame)}")
        _write_png(Path(path), frame)

    def played(self):
        """All that has been played so far, as a list of (time, bytes) pairs.

        The bytes are whole frames of S16LE stereo, and the time is that of
        `time.monotonic` when they were read. Joined, they are the sound without
        its pauses. It can still be asked once the app has ended.
        """
        self._needs_sound()
        with self._changed:
            self._check(passive=True)
            return list(self._played)

    def wait_sound(self, timeout=5, since=None):
        """The first pair of `played` that can be heard, among those read at
        `since` or later. `since` is a `time.monotonic` time, by default now.
        """
        self._needs_sound()
        start = time.monotonic()
        since = start if since is None else since
        looked = 0
        with self._changed:
            while True:
                for at, data in self._played[looked:]:
                    if at >= since and any(data):
                        return at, data
                looked = len(self._played)
                self._check()
                left = start + timeout - time.monotonic()
                if left <= 0:
                    raise TimeoutError(self._describe(f"no sound in {timeout} s"))
                # Nobody is told of sound: look again at the next tick.
                self._changed.wait(min(left, _SOUND_TICK))

    def key(self, code, down):
        """A button going down or up: SELECT, BACK, PLAY_PAUSE, NEXT or
        PREVIOUS. After `quiet`, a button going down lets the app be heard."""
        if code not in (SELECT, BACK, PLAY_PAUSE, NEXT, PREVIOUS):
            raise ValueError(f"there is no key {code}")
        self._input(_KEY, code, int(bool(down)))

    def tap(self, code):
        """A button down, 100 ms, and up again."""
        self.key(code, True)
        time.sleep(0.1)
        with self._changed:
            # An app may quit on the button going down. The next call says so.
            if not self._done:
                self._input(_KEY, code, 0, check=False)

    def wheel(self, n):
        """Turn the wheel `n` clicks, clockwise positive."""
        self._input(_WHEEL, 0, n)

    def lend_card(self):
        """The card is about to be lent to a computer or repaired. An app that
        has opened files on it is closed if it does not let go in 2 seconds,
        and the next call raises AppEnded."""
        with self._changed:
            self._tell_card("going")

    def pull_card(self):
        """The card is pulled out."""
        with self._changed:
            self._tell_card("gone")

    def insert_card(self, folder):
        """There is a card after there was none: this folder. The same folder is
        the same card to the app."""
        self._needs_card()
        folder = self._card_folder(folder)
        with self._changed:
            self._tell_card(f"here {_card_name(folder)} {folder}")

    def quiet(self):
        """Tell the app to stop its sound. This is not input."""
        with self._changed:
            self._ready()
            if self._closing is None and self.sound is not False:
                # What waits in the pipe is thrown away too.
                self._quieted = True
                self._pump_sound()
                self._send(_QUIET)
                self._check_sent()

    def visible(self, on):
        """Say whether the app can be seen, which it can at first."""
        with self._changed:
            self._ready()
            if self._visible != bool(on):
                self._visible = bool(on)
                self._send(_VISIBLE, 0, int(self._visible))
                self._check_sent()

    def release(self, buffer):
        """Give a held buffer back to the app, when `auto_release` is off."""
        with self._changed:
            self._check()
            if buffer not in (0, 1) or not self._held[buffer]:
                raise ValueError(f"buffer {buffer} is not held")
            self._held[buffer] = False
            self._send(_RELEASE, buffer)
            self._check_sent()

    def disconnect(self):
        """Close the host's socket, as a host that is gone. The app runs on."""
        with self._changed:
            self._check()
            if not self._disconnected:
                # Or an app still on its way to HELLO would find nobody there.
                self._ready()
                self._disconnected = True
                self._close_socket()
                self._poke()

    def close(self):
        """Send CLOSE, kill the group after 2 seconds, and give the exit code."""
        code = self._close()
        with self._changed:
            if self._error is not None and not self._reported:
                self._check()
            self._reported = True
        return code

    # The caller's side of the workings.

    def _needs_sound(self):
        if not self.sound:
            raise RuntimeError("HostSim was not started with sound=True")

    def _needs_card(self):
        if not self.reads:
            raise RuntimeError("HostSim was not started with reads=True")

    @staticmethod
    def _card_folder(folder):
        folder = Path(folder).resolve()
        if not folder.is_dir() or "\n" in str(folder):
            raise ValueError(f"not a folder for a card: {folder}")
        return folder

    def _tell_card(self, command):
        """Give a command to the card's program, and wait until it is done."""
        self._needs_card()
        self._check()
        self._card_going = time.monotonic() if command == "going" else None
        self._card_asked += 1
        mine = self._card_asked
        os.write(self._card_host.stdin.fileno(), os.fsencode(command) + b"\n")
        self._poke()
        if not self._changed.wait_for(
            lambda: self._done or self._card_done >= mine, _END_LIMIT
        ):
            raise TimeoutError("mogrix-cardhost does not answer")
        self._check()

    def _hear_card(self):
        """Take what the card's program has said."""
        if self._card_host is None or not _readable(self._card_host.stdout):
            return
        said = os.read(self._card_host.stdout.fileno(), 4096)
        if not said:
            raise RuntimeError("mogrix-cardhost has ended")
        *lines, self._card_said = (self._card_said + said).split(b"\n")
        for line in lines:
            if line == b"done":
                self._card_done += 1
            elif line == b"free":
                self._card_going = None
        self._changed.notify_all()

    def _close(self):
        with self._changed:
            if not self._done:
                self._begin_close()
                self._poke()
                if not self._changed.wait_for(lambda: self._done, _END_LIMIT):
                    raise TimeoutError(f"the app {self.pid} could not be killed")
        self._thread.join(_END_LIMIT)
        return self.returncode

    def _check(self, passive=False):
        """Raise what there is to say about an app that is over."""
        # Do not go on as if it ran when its end is only not yet seen to.
        if not self._done and (self._error or _readable(self._pidfd)):
            self._poke()
            self._changed.wait_for(lambda: self._done, _END_LIMIT)
        if self._crash is not None:
            raise RuntimeError("HostSim failed") from self._crash
        if not self._done or (passive and self._reported):
            return
        self._reported = True
        if self._error is not None:
            raise ProtocolError(self._describe(self._error))
        what = f"the app ended with exit code {self.returncode}"
        if self._idle_closed:
            what += f", closed after {self._idle_limit():g} s without input"
        if self._card_kept:
            what += ", closed: its files were on the SD card"
        raise AppEnded(self.returncode, self._describe(what))

    def _check_sent(self):
        """Raise at once if the send that was just made found the app stuck."""
        if self._error is not None:
            self._check()

    def _ready(self):
        """Wait for WELCOME, before which the player passes nothing on."""
        self._check()
        if self._disconnected:
            raise RuntimeError("HostSim is disconnected from the app")
        while not self._welcomed:
            self._changed.wait(0.1)
            self._check()

    def _input(self, kind, a, b, check=True):
        with self._changed:
            if check:
                self._ready()
            if kind == _KEY and self.sound is False and a >= PLAY_PAUSE:
                return
            if kind == _KEY and b and self._quieted:
                # What was written before the key is still thrown away.
                self._pump_sound()
                self._quieted = False
                self._due = max(self._due, time.monotonic() - _SOUND_SLACK)
            self._last_input = time.monotonic()
            if self._closing is None and not self._disconnected:
                self._send(kind, a, b)
                self._check_sent()

    def _describe(self, what):
        """`what`, and the end of the app's log."""
        try:
            text = self.log_path.read_bytes().decode(errors="replace")
        except OSError as error:
            return f"{what}\n{self.log_path} cannot be read: {error}"
        lines = text.splitlines()[-_TAIL_LINES:]
        if not lines:
            return f"{what}\n{self.log_path} is empty"
        return "\n".join([f"{what}\nlast lines of {self.log_path}:", *lines])

    # Shared by both sides. The lock is held.

    def _poke(self):
        """Make the thread look again."""
        if self._wake is not None:
            try:
                os.write(self._wake, b"\0")
            except BlockingIOError:
                pass  # it has not yet read the last one

    def _send(self, kind, a=0, b=0):
        if self._socket is None or self._hung_up is not None or self._error:
            return
        try:
            self._socket.send(
                _MESSAGE.pack(kind, a, b), socket.MSG_DONTWAIT | socket.MSG_NOSIGNAL
            )
        except BlockingIOError:
            self._fail("the app stopped reading: a message would block")
        except (BrokenPipeError, ConnectionResetError):
            self._hung_up = time.monotonic()
            self._poke()

    def _fail(self, what):
        if self._error is None:
            self._error = what
            self._kill()
            self._poke()

    def _kill(self):
        """SIGKILL to the group. Only before the app is reaped."""
        for kill in (os.killpg, os.kill):
            try:
                kill(self.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass

    def _begin_close(self):
        if self._closing is None:
            self._closing = time.monotonic()
            if self._welcomed:
                self._send(_CLOSE)

    def _close_socket(self):
        if self._socket is not None:
            self._socket.close()
            self._socket = None

    # The thread.

    def _run(self, argv, started):
        try:
            self._start(argv)
        except BaseException as error:  # raised again by __init__
            self._startup_error = error
            return
        finally:
            started.set()
        try:
            self._serve()
        except BaseException as error:  # raised again by _check
            self._crash = error
        finally:
            with self._changed:
                try:
                    self._finish()
                except BaseException as error:
                    self._crash = error

    def _start(self, argv):
        """Start the app, from the thread its parent-death signal is tied to."""
        opened = []

        def pipe(flags=0):
            ends = os.pipe2(os.O_CLOEXEC | flags)
            opened.extend(ends)
            return ends

        process = host = card_host = near = None
        sound = app_sound = document = card = app_card = app_near = -1
        try:
            memfd = os.memfd_create("mogrix-fb", os.MFD_CLOEXEC | os.MFD_ALLOW_SEALING)
            opened.append(memfd)
            os.ftruncate(memfd, 2 * _BUFFER)
            seals = fcntl.F_SEAL_SHRINK | fcntl.F_SEAL_GROW | fcntl.F_SEAL_SEAL
            fcntl.fcntl(memfd, fcntl.F_ADD_SEALS, seals)
            host, theirs = socket.socketpair(socket.AF_UNIX, socket.SOCK_SEQPACKET)
            with theirs:
                host.setblocking(True)  # whatever the default timeout is
                output, app_output = pipe()
                status, app_status = pipe()
                wake, poke = pipe(os.O_NONBLOCK)
                log = _new_log(self.log_path)
                opened.append(log)
                if self.sound:
                    sound, app_sound = pipe()
                    got = fcntl.fcntl(app_sound, fcntl.F_SETPIPE_SZ, _SOUND_PIPE)
                    if got != _SOUND_PIPE:
                        raise OSError(f"the sound pipe has {got} bytes, not {_SOUND_PIPE}")
                    os.set_blocking(sound, False)
                if self._document is not None:
                    document = os.open(self._document, os.O_RDONLY | os.O_CLOEXEC)
                    opened.append(document)
                if self.reads:
                    card, app_card = (
                        end.detach()
                        for end in socket.socketpair(socket.AF_UNIX, socket.SOCK_SEQPACKET)
                    )
                    opened.extend((card, app_card))
                    card_host = subprocess.Popen(
                        [self.CARD_HOST, *self._first_card],
                        stdin=subprocess.PIPE,
                        stdout=subprocess.PIPE,
                        env={"MOGRIX_FILES_FD": str(card)},
                        pass_fds=(card,),
                    )
                if self._gives_near:
                    near, end = socket.socketpair(socket.AF_UNIX, socket.SOCK_SEQPACKET)
                    near.settimeout(_NEAR_LIMIT)
                    app_near = end.detach()
                    opened.append(app_near)
                passed = (theirs.fileno(), memfd, app_status)
                extra = (app_sound, document, app_card, app_near)
                process = subprocess.Popen(
                    [sys.executable, "-I", "-S", "-c", _LAUNCHER]
                    + [str(number) for number in (*passed, os.getpid(), *extra)]
                    + [json.dumps(self._env), *argv],
                    stdin=subprocess.DEVNULL,
                    stdout=app_output,
                    stderr=app_output,
                    pass_fds=(*passed, *(n for n in extra if n >= 0)),
                    process_group=0,
                )
            # Kept open here, the sound pipe would never end, nor the card's socket.
            for number in (app_output, app_status, *extra, card):
                if number < 0:
                    continue
                os.close(number)
                opened.remove(number)
            # End of file means the program is running.
            if not _readable(status, 30):
                raise OSError(f"cannot start {argv[0]}: it took over 30 s")
            failure = os.read(status, 4096)
            if failure:
                raise OSError(f"cannot start {argv[0]}: {failure.decode()}")
            os.close(status)
            opened.remove(status)
            os.set_blocking(output, False)
            self._pidfd = os.pidfd_open(process.pid)
            opened.append(self._pidfd)
            self._memory = mmap.mmap(memfd, 2 * _BUFFER)
        except BaseException:
            if process is not None:
                process.kill()
                process.wait()
            if card_host is not None:
                _end_card_host(card_host)
            for end in (host, near):
                if end is not None:
                    end.close()
            for number in opened:
                os.close(number)
            raise
        self._process, self.pid = process, process.pid
        self._card_host = card_host
        self._socket, self._memfd = host, memfd
        self.near = near
        self._output, self._log, self._log_room = output, log, _LOG_CAP
        self._wake_read, self._wake = wake, poke
        self._sound = sound if self.sound else None
        self._started_at = self._last_input = self._due = time.monotonic()

    def _serve(self):
        """Answer the app until it ends or has to be killed."""
        output_open = True
        while True:
            poller = select.poll()
            with self._changed:
                poller.register(self._wake_read, select.POLLIN)
                poller.register(self._pidfd, select.POLLIN)
                if output_open:
                    poller.register(self._output, select.POLLIN)
                if self._socket is not None and not self._eof:
                    poller.register(self._socket, select.POLLIN)
                if self._card_host is not None:
                    poller.register(self._card_host.stdout, select.POLLIN)
                deadline = self._deadline()
            wait = max(0.0, deadline - time.monotonic())
            if self._sound is not None:
                wait = min(wait, _SOUND_TICK)
            poller.poll(wait * 1000 + 1)
            with self._changed:
                if _readable(self._wake_read):
                    os.read(self._wake_read, 4096)
                if output_open:
                    output_open = self._copy_output() is not None
                self._pump_sound()
                self._hear_card()
                # Asked before reading: if it has ended, all it sent is waiting.
                ended = _readable(self._pidfd)
                if self._socket is not None and not self._eof and not self._error:
                    self._read()
                if self._error or ended or self._overdue(time.monotonic()):
                    return

    def _deadline(self):
        """When the next time limit passes."""
        if self._closing is not None:
            return self._closing + _EXIT_LIMIT
        limits = [self._last_input + self._idle_limit()]
        if self._card_going is not None:
            limits.append(self._card_going + _RELEASE_LIMIT)
        if not self._disconnected:
            if self._hung_up is not None:
                limits.append(self._hung_up + _EXIT_LIMIT)
            elif not self._greeted:
                limits.append(self._started_at + self.HELLO_LIMIT)
        return min(limits)

    def _overdue(self, now):
        """Act on a passed time limit. True if the app is to be killed."""
        if self._closing is None and now - self._last_input >= self._idle_limit():
            self._idle_closed = True
            self._begin_close()
        kept = self._card_going is not None and now - self._card_going >= _RELEASE_LIMIT
        if self._closing is None and kept:
            self._card_kept = True
            self._begin_close()
        # Once closing, only the time since then counts.
        if self._closing is not None:
            return now - self._closing >= _EXIT_LIMIT
        if self._disconnected:
            return False
        if self._hung_up is not None:
            if now - self._hung_up < _EXIT_LIMIT:
                return False
            self._error = "the app closed its socket and did not exit within 2 s"
            return True
        if not self._greeted and now - self._started_at >= self.HELLO_LIMIT:
            self._error = f"no HELLO within {self.HELLO_LIMIT:g} s"
            return True
        return False

    def _idle_limit(self):
        return self.SOUND_IDLE_LIMIT if self.sound else self.IDLE_LIMIT

    def _pump_sound(self):
        """Read as much sound as is due by the clock, or all of it while quiet.

        Never waits. While the app can be heard it is not idle.
        """
        if self._sound is None:
            return
        now = time.monotonic()
        for _ in range(_SOUND_READS):
            most = _SOUND_CHUNK
            if not self._quieted:
                most = min(most, int((now - self._due) * _SOUND_RATE))
                if most < 1:
                    break
            try:
                data = os.read(self._sound, most)
            except BlockingIOError:
                # Nothing to play: this time is not to be made up.
                self._due = max(self._due, now - _SOUND_SLACK)
                break
            if not data:  # every writer has gone
                os.close(self._sound)
                self._sound = None
                break
            if not self._quieted:
                self._due += len(data) / _SOUND_RATE
            data = self._half + data
            whole = len(data) - len(data) % 4
            data, self._half = data[:whole], data[whole:]
            if data and not self._quieted:
                self._played.append((now, data))
                if any(data):
                    self._heard = now
        if not self._quieted and self._heard is not None:
            if now - self._heard < self.HEARD:
                self._last_input = max(self._last_input, now)

    def _read(self):
        """Take every waiting message, then send what they call for."""
        while not self._error:
            try:
                data = self._socket.recv(16, socket.MSG_DONTWAIT)
            except BlockingIOError:
                break
            except ConnectionResetError:
                continue  # reported once, ahead of what was sent before
            if not data and _hung_up(self._socket):
                self._eof = True
                if self._hung_up is None:
                    self._hung_up = time.monotonic()
                break
            self._accept(data)
        if self._error:
            self._kill()
            return
        # Only now, so that a FRAME sent along with HELLO is refused.
        if self._greeted and not self._welcomed:
            self._welcomed = True
            self._send(_WELCOME, 1)
            if not self._visible:
                self._send(_VISIBLE, 0, 0)
            if self._closing is not None:
                self._send(_CLOSE)
            self._changed.notify_all()
        if self.auto_release:
            for buffer, held in enumerate(self._held):
                if held:
                    self._held[buffer] = False
                    self._send(_RELEASE, buffer)

    def _accept(self, data):
        """Judge one message from the app."""
        if len(data) != _MESSAGE.size:
            size = "16 or more" if len(data) == 16 else len(data)
            self._error = f"a message of the wrong size: {size} bytes, not 8"
            return
        kind, a, _ = _MESSAGE.unpack(data)
        if kind == _HELLO:
            if self._greeted:
                self._error = "a second HELLO"
            elif a != 1:
                self._error = f"HELLO with protocol version {a}, not 1"
            else:
                self._greeted = True
        elif kind != _FRAME:
            self._error = f"a message of unknown type {kind}"
        elif not self._welcomed:
            self._error = "a FRAME before WELCOME"
        elif a > 1:
            self._error = f"a FRAME for buffer {a}, which does not exist"
        elif self._held[a]:
            self._error = f"a FRAME for buffer {a}, which was not released"
        else:
            self._held[a] = True
            self._take_frame(a)

    def _take_frame(self, buffer):
        """Copy a frame out, which must be before its RELEASE."""
        frame = bytearray(self._memory[buffer * _BUFFER : (buffer + 1) * _BUFFER])
        frame[3::4] = b"\xff" * (_WIDTH * _HEIGHT)
        frame = bytes(frame)
        if frame != self._latest:
            self._latest = frame
            self._changed_at = time.monotonic()
        self.frames += 1
        for waiter in self._waiters:
            if waiter[0] is None:
                waiter[0] = self._latest
        self._changed.notify_all()

    def _copy_output(self):
        """Copy some waiting output to the log, up to its cap.

        Returns the number of bytes read, or None at the end of the output.
        """
        try:
            data = os.read(self._output, 65536)
        except BlockingIOError:
            return 0
        if not data:
            return None
        kept = data[: self._log_room]
        try:
            while kept:
                written = os.write(self._log, kept)
                self._log_room -= written
                kept = kept[written:]
        except OSError:
            self._log_room = 0  # a full disk: give the log up, keep reading
        return len(data)

    def _finish(self):
        """Kill the group, collect the status and close everything."""
        try:
            # While the app is not reaped, no other group can have its number.
            self._kill()
            self.returncode = self._process.wait(_END_LIMIT)
            # Another process may still hold the output, and go on writing.
            left = _LAST_READ_CAP
            while left > 0 and (count := self._copy_output()):
                left -= count
            self._final_buffers = (
                self._memory[:_BUFFER],
                self._memory[_BUFFER:],
            )
        finally:
            self._memory.close()
            self._close_socket()
            wake, self._wake = self._wake, None
            # What is left in the pipe is not played, as on the player.
            if self._sound is not None:
                os.close(self._sound)
                self._sound = None
            if self._card_host is not None:
                _end_card_host(self._card_host)
            if self.near is not None:
                self.near.close()
            for number in (
                wake,
                self._wake_read,
                self._pidfd,
                self._memfd,
                self._output,
                self._log,
            ):
                os.close(number)
            self._done = True
            self._changed.notify_all()


def _readable(number, timeout=0):
    """Whether a descriptor can be read, waiting `timeout` seconds for that."""
    poller = select.poll()
    poller.register(number, select.POLLIN)
    return bool(poller.poll(timeout * 1000))


def _card_name(folder):
    """What the card's program knows this folder by."""
    return str(zlib.crc32(os.fsencode(folder)))


def _end_card_host(process):
    """It ends with its input."""
    process.stdin.close()
    try:
        process.wait(_END_LIMIT)
    except subprocess.TimeoutExpired:
        process.kill()
        process.wait()
    process.stdout.close()


def _hung_up(sock):
    """Whether the other end has stopped sending: an empty message looks alike."""
    poller = select.poll()
    poller.register(sock, select.POLLRDHUP)
    events = poller.poll(0)
    return any(event & (select.POLLRDHUP | select.POLLHUP) for _, event in events)


def _new_log(path):
    """A new file in place of whatever had the name, never written through."""
    path.unlink(missing_ok=True)
    flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_CLOEXEC
    return os.open(path, flags, 0o644)


def _write_png(path, frame):
    """Write 480x360 RGBA bytes as a PNG file."""

    def chunk(kind, body):
        checked = kind + body
        return struct.pack(">I", len(body)) + checked + struct.pack(">I", zlib.crc32(checked))

    stride = _WIDTH * 4
    rows = b"".join(
        b"\0" + frame[start : start + stride] for start in range(0, _BUFFER, stride)
    )
    header = struct.pack(">IIBBBBB", _WIDTH, _HEIGHT, 8, 6, 0, 0, 0)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", header)
        + chunk(b"IDAT", zlib.compress(rows))
        + chunk(b"IEND", b"")
    )
