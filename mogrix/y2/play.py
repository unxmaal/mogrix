"""Play an app in a web browser, on the pretend player (`hostsim`).

    GET  /        the page
    GET  /stream  multipart/x-mixed-replace: a PNG for each new picture, then
                  one JSON part that says how the app ended
    POST /input   {"events": [{"type": "key", "key": "select", "down": true},
                              {"type": "wheel", "clicks": -1}]}
    POST /seen    {"client": ..., "seq": ...}: that picture has been drawn
    POST /close   close the app

A browser that opens `/stream?client=NAME` is sent only `_WINDOW` pictures
beyond the last one it has reported drawn, and then the newest. Without that a
slow link, such as an SSH tunnel, would fill up with old pictures.
"""

from __future__ import annotations

import json
import os
import threading
import time
import zlib
from collections import deque
from http import HTTPStatus
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qs, urlsplit

from mogrix.y2 import recipe
from mogrix.y2.hostsim import BACK, SELECT, AppEnded, HostSim

_KEYS = {"select": SELECT, "back": BACK}
# Back held this long closes the app, as Reborn's LONG_PRESS does.
_BACK_HOLD = 0.65
# The wheel sends at most one click this often.
_CLICK = 0.031
# The most clicks that wait to be sent.
_CLICKS_KEPT = 3
# How many pictures may be on their way to one browser.
_WINDOW = 3
# How often the picture is looked at, and the most often one is sent.
_POLL, _FRAME_TIME = 0.004, 1 / 60
# How long the browsers get to take the last message.
_GOODBYE = 0.5
_BODY_CAP = 4096


class PlayError(Exception):
    """Something that cannot be played. The message is one line."""


def resolve(target):
    """(argv, extra environment, home) for a recipe name or a program path."""
    if "/" in target:
        program = Path(os.path.abspath(target))
        if not (program.is_file() and os.access(program, os.X_OK)):
            raise PlayError(f"there is no program {program}")
        return [str(program)], {}, _home(program.name)

    build = f"build it with `uv run mogrix y2 build {target} --target host`"
    try:
        app = recipe.load(target).app
    except recipe.RecipeError as error:
        raise PlayError(f"{error}; `play` needs a recipe: {build}") from None
    if app is None:
        raise PlayError(
            f"recipe '{target}' has no `app`, so there is nothing to play, "
            f"also after you {build}"
        )
    prefix = recipe.prefix_dir("host")
    program = prefix / app.exec
    if not program.is_file():
        raise PlayError(f"'{target}' is not built (no {program}): {build}")
    return [str(program)], {"MOGRIX_APP_DIR": str(prefix)}, _home(target)


def _home(name):
    prefix = os.environ.get("Y2_PREFIX")
    return (Path(os.path.abspath(prefix)) if prefix else recipe.WORK) / "play" / name


def _png(frame):
    """A 480x360 RGBA frame as an RGB PNG, compressed for speed."""
    rgb = bytearray(frame)
    del rgb[3::4]  # the host has set every alpha byte to 255
    view = memoryview(rgb)
    rows = b"".join(
        piece
        for start in range(0, len(rgb), 480 * 3)
        for piece in (b"\0", view[start : start + 480 * 3])
    )

    def chunk(kind, body):
        checked = kind + body
        size = len(body).to_bytes(4, "big")
        return size + checked + zlib.crc32(checked).to_bytes(4, "big")

    header = (480).to_bytes(4, "big") + (360).to_bytes(4, "big") + bytes([8, 2, 0, 0, 0])
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", header)
        + chunk(b"IDAT", zlib.compress(rows, 1))
        + chunk(b"IEND", b"")
    )


class Player:
    """One running app and the web server that shows it."""

    def __init__(self, argv, home, env=None, host="127.0.0.1", port=8480):
        """Listen, then start the app. Raises OSError if either cannot be done."""
        # Guards everything below, and is notified of every change.
        self._changed = threading.Condition()
        self._picture = (0, None)  # number and PNG of the newest picture
        self._drawn = {}  # client name -> the newest number it has drawn
        self._end = None  # what the browsers are told once the app has ended
        self._streams = 0
        self._events = deque()  # (kind, a, b), still to be sent to the app
        self._held = set()
        self._back_timer = None
        self._stopping = False
        self.returncode = None

        self._server = _Server((host, port), _Handler)
        self._server.player = self
        try:
            self.address, self.port = self._server.server_address[:2]
            self.hosts = {"localhost", "127.0.0.1", host.lower()}
            self.url = f"http://{host}:{self.port}/"
            self._sim = HostSim(argv, home, env=env)
        except BaseException:
            self._server.server_close()
            raise
        self._threads = [
            threading.Thread(target=target, daemon=True)
            for target in (self._server.serve_forever, self._watch, self._feed)
        ]
        for thread in self._threads:
            thread.start()

    @property
    def message(self):
        """What there is to say about the app's end, or None while it runs."""
        with self._changed:
            return None if self._end is None else self._end["message"]

    def wait(self, timeout=None):
        """Wait for the app to end. False if it still runs after `timeout`."""
        with self._changed:
            return self._changed.wait_for(lambda: self._end is not None, timeout)

    def stop_app(self):
        """Close the app in the proper way: CLOSE, 2 seconds, then kill."""
        self._sim.close()

    def close(self):
        """Stop the app and the server."""
        try:
            self.stop_app()
        finally:
            self.wait(1)
            with self._changed:
                self._stopping = True
                self._cancel_back()
                self._changed.notify_all()
                self._changed.wait_for(lambda: not self._streams, _GOODBYE)
            self._server.shutdown()
            self._server.server_close()

    # The app's side.

    def _watch(self):
        """Turn each new picture into a PNG, and notice the app's end."""
        sim, last, failure = self._sim, None, None
        while True:
            # Read first: once it is set, the picture below is the last one.
            ended = sim.returncode is not None
            try:
                frame = sim.latest_frame()
            except Exception as error:  # AppEnded or ProtocolError, told once
                failure, ended = str(error), True
                frame = sim.latest_frame() if sim.returncode is not None else None
            if frame is not None and frame is not last:
                last = frame
                started = time.monotonic()
                png = _png(frame)
                with self._changed:
                    self._picture = (self._picture[0] + 1, png)
                    self._changed.notify_all()
                time.sleep(max(0.0, started + _FRAME_TIME - time.monotonic()))
            if ended:
                break
            time.sleep(_POLL)
        self._ended(failure)

    def _ended(self, failure):
        code = self._sim.returncode
        if failure is None:
            failure = f"the app ended with exit code {code}{_log_tail(self._sim.log_path)}"
        with self._changed:
            self.returncode = code
            self._end = {"code": code, "message": failure}
            self._changed.notify_all()

    def _feed(self):
        """Send the waiting input to the app, in order, the wheel not too fast."""
        clicked = 0.0
        while True:
            with self._changed:
                while True:
                    if self._stopping:
                        return
                    wait = None
                    if self._events:
                        if self._events[0][0] != "wheel":
                            break
                        wait = clicked + _CLICK - time.monotonic()
                        if wait <= 0:
                            break
                    self._changed.wait(wait)
                kind, a, b = self._events.popleft()
            try:
                if kind == "wheel":
                    self._sim.wheel(a)
                    # Afterwards: the first one waits for the app to start.
                    clicked = time.monotonic()
                else:
                    self._sim.key(a, b)
            except AppEnded:
                return  # `_watch` sees it too
            except Exception as error:  # a protocol error is raised only once
                self._ended(str(error))
                return

    # The browsers' side.

    def take(self, events):
        """Queue what the browser did. Raises ValueError on nonsense."""
        checked = []
        if not isinstance(events, list):
            raise ValueError("`events` is not a list")
        for event in events:
            kind = event.get("type") if isinstance(event, dict) else None
            if kind == "key" and event.get("key") in _KEYS:
                if isinstance(event.get("down"), bool):
                    checked.append((kind, _KEYS[event["key"]], event["down"]))
                    continue
            if kind == "wheel" and type(event.get("clicks")) is int:
                checked.append((kind, event["clicks"], None))
                continue
            raise ValueError(f"not an event: {event!r}")
        with self._changed:
            for kind, a, b in checked:
                if kind == "wheel":
                    self._turn(a)
                else:
                    self._press(a, b)
            self._changed.notify_all()

    def _turn(self, clicks):
        """Add clicks to those that wait. The lock is held."""
        if not clicks:
            return
        step = 1 if clicks > 0 else -1
        # What waits in the other direction is out of date.
        kept = [e for e in self._events if not (e[0] == "wheel" and e[1] != step)]
        waiting = sum(e[0] == "wheel" for e in kept)
        more = max(0, min(abs(clicks), _CLICKS_KEPT - waiting))
        self._events = deque(kept + [("wheel", step, None)] * more)

    def _press(self, code, down):
        """A button going down or up. The lock is held."""
        if (code in self._held) == down:
            return  # key repeat, or an up without a down
        self._held ^= {code}
        if code == SELECT:
            self._events.append(("key", code, down))
        elif down:
            # Back is sent on release, and not at all if it closes the app.
            self._back_timer = threading.Timer(_BACK_HOLD, self._back_was_held)
            self._back_timer.daemon = True
            self._back_timer.start()
        elif self._back_timer is not None:
            self._cancel_back()
            self._events.extend([("key", code, True), ("key", code, False)])

    def _cancel_back(self):
        if self._back_timer is not None:
            self._back_timer.cancel()
            self._back_timer = None

    def _back_was_held(self):
        with self._changed:
            if self._back_timer is not threading.current_thread():
                return  # released just in time
            self._back_timer = None
        self.stop_app()

    def seen(self, client, seq):
        """A browser has drawn picture `seq`."""
        with self._changed:
            if client in self._drawn:
                self._drawn[client] = max(self._drawn[client], seq)
                self._changed.notify_all()

    def parts(self, client):
        """What to stream to one browser: (content type, body, number)."""
        sent = deque()  # the numbers it has not yet reported drawn
        last = 0
        with self._changed:
            self._streams += 1
            if client:
                self._drawn[client] = 0
        try:
            while True:
                with self._changed:
                    while True:
                        number, png = self._picture
                        while sent and client and sent[0] <= self._drawn[client]:
                            sent.popleft()
                        if number > last and (
                            not client or len(sent) < _WINDOW or self._end
                        ):
                            break
                        if self._end or self._stopping:
                            png = None
                            break
                        self._changed.wait()
                    end = self._end
                if png is None or number <= last:
                    if end:
                        yield "application/json", json.dumps(end).encode(), last
                    return
                last = number
                sent.append(number)
                yield "image/png", png, number
        finally:
            with self._changed:
                self._streams -= 1
                self._drawn.pop(client, None)
                self._changed.notify_all()


def _log_tail(path):
    try:
        lines = path.read_bytes().decode(errors="replace").splitlines()[-20:]
    except OSError as error:
        return f"\n{path} cannot be read: {error}"
    if not lines:
        return f"\n{path} is empty"
    return "\n".join([f"\nlast lines of {path}:", *lines])


class _Server(ThreadingHTTPServer):
    daemon_threads = True

    def handle_error(self, request, client_address):
        """A browser that went away is not worth a traceback."""
        import sys

        if not isinstance(sys.exc_info()[1], (ConnectionError, TimeoutError)):
            super().handle_error(request, client_address)


class _Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"  # keeps the connection for the next input
    disable_nagle_algorithm = True
    timeout = 60  # for a browser that stops reading

    def log_message(self, format, *args):
        pass

    def _reply(self, status, body=b"", kind="text/plain; charset=utf-8"):
        self.send_response(status)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        if status >= 400:
            self.send_header("Connection", "close")  # the body may be unread
        self.end_headers()
        self.wfile.write(body)

    def _allowed(self):
        """Refuse what another web site makes the owner's browser send."""
        host = self.headers.get("Host", "")
        name, colon, port = host.rpartition(":")
        if not (colon and port.isdigit()):
            name = host
        origin = self.headers.get("Origin")
        if name.lower() not in self.server.player.hosts:
            self._reply(HTTPStatus.FORBIDDEN, b"this Host is not allowed\n")
        elif self.command == "POST" and origin not in (None, f"http://{host}"):
            self._reply(HTTPStatus.FORBIDDEN, b"this Origin is not allowed\n")
        else:
            return True
        return False

    def do_GET(self):
        if not self._allowed():
            return
        url = urlsplit(self.path)
        if url.path == "/":
            self._reply(HTTPStatus.OK, PAGE.encode(), "text/html; charset=utf-8")
        elif url.path == "/stream":
            self._stream(parse_qs(url.query).get("client", [""])[0])
        else:
            self._reply(HTTPStatus.NOT_FOUND, b"not found\n")

    def _stream(self, client):
        self.send_response(HTTPStatus.OK)
        self.send_header("Content-Type", "multipart/x-mixed-replace; boundary=frame")
        self.send_header("Cache-Control", "no-store")
        self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.write(b"--frame\r\n")
        for kind, body, number in self.server.player.parts(client):
            head = f"Content-Type: {kind}\r\nContent-Length: {len(body)}\r\nX-Seq: {number}\r\n\r\n"
            # The boundary goes along, so that the part is complete at once.
            self.wfile.write(head.encode() + body + b"\r\n--frame\r\n")

    def do_POST(self):
        if not self._allowed():
            return
        player = self.server.player
        try:
            size = int(self.headers.get("Content-Length", ""))
            if not 0 <= size <= _BODY_CAP:
                raise ValueError(f"a body of {size} bytes")
            data = json.loads(self.rfile.read(size))
            if not isinstance(data, dict):
                raise ValueError("not a JSON object")
            if self.path == "/input":
                player.take(data.get("events"))
            elif self.path == "/seen":
                if type(data.get("seq")) is not int:
                    raise ValueError("`seq` is not a number")
                player.seen(str(data.get("client")), data["seq"])
            elif self.path != "/close":
                self._reply(HTTPStatus.NOT_FOUND, b"not found\n")
                return
        except ValueError as error:
            self._reply(HTTPStatus.BAD_REQUEST, f"{error}\n".encode())
            return
        self._reply(HTTPStatus.OK, b"ok\n")
        if self.path == "/close":
            player.stop_app()


PAGE = """<!doctype html>
<html lang="en">
<meta charset="utf-8">
<title>Y2 play</title>
<style>
  body { font: 14px sans-serif; margin: 16px; background: #222; color: #ddd; }
  #screen { display: block; width: 480px; height: 360px; background: #000;
            image-rendering: crisp-edges; image-rendering: pixelated; }
  button { font: inherit; margin-right: 8px; }
  #wheel { width: 160px; height: 160px; border-radius: 50%; background: #555;
           display: flex; align-items: center; justify-content: center;
           cursor: grab; touch-action: none; user-select: none; margin-top: 12px; }
  #status { white-space: pre-wrap; color: #fc6; }
  li { margin: 2px 0; }
</style>
<p>
  <button id="one">Real pixels (480 x 360)</button>
  <button id="two">Double size</button>
  <button id="close">Close</button>
</p>
<canvas id="screen" width="480" height="360"></canvas>
<pre id="status">connecting</pre>
<div id="wheel">drag around</div>
<ul>
  <li>Click wheel: the mouse wheel or touchpad (down is clockwise), the Left and
      Right arrow keys (hold to go on), or drag around the grey circle.</li>
  <li>Select: Enter.</li>
  <li>Back: Escape. Hold it to close the app, as on the player.</li>
  <li>Close: closes the app. So do five minutes without input.</li>
  <li>No sound: this page plays none.</li>
  <li>Size: the player's screen is 480 x 360 pixels. The project plan does not
      give its diagonal, so no millimetre-true size is offered. How big the
      picture is on your monitor is not how big it is on the player.</li>
</ul>
<script>
"use strict";
const byId = id => document.getElementById(id);
const screenCanvas = byId("screen"), context = screenCanvas.getContext("2d");
const client = Math.random().toString(36).slice(2);
let ended = false;

const post = (path, data) =>
  fetch(path, {method: "POST", body: JSON.stringify(data), keepalive: true});

for (const [id, scale] of [["one", 1], ["two", 2]]) {
  byId(id).onclick = event => {
    screenCanvas.style.width = 480 * scale + "px";
    screenCanvas.style.height = 360 * scale + "px";
    event.target.blur();
  };
}
byId("close").onclick = event => {
  post("/close", {}).catch(lost);
  event.target.blur();
};

function lost() {
  if (!ended) byId("status").textContent =
    "Lost the connection: the play command has stopped, or the tunnel has. " +
    "Reload this page once it runs again.";
}

// Say which picture has been drawn, one request at a time.
let drawn = 0, telling = false;
async function tell() {
  if (telling) return;
  telling = true;
  try {
    let told = 0;
    while (told < drawn) {
      told = drawn;
      await post("/seen", {client, seq: told});
    }
  } catch (error) {
    lost();
  }
  telling = false;
}

function headerEnd(data) {
  for (let i = 0; i + 3 < data.length; i++)
    if (data[i] === 13 && data[i + 1] === 10 && data[i + 2] === 13 && data[i + 3] === 10)
      return i;
  return -1;
}

async function watch() {
  const response = await fetch("/stream?client=" + client);
  const reader = response.body.getReader();
  const text = new TextDecoder();
  let data = new Uint8Array(0);
  byId("status").textContent = "running";
  for (;;) {
    const {value, done} = await reader.read();
    if (done) break;
    const joined = new Uint8Array(data.length + value.length);
    joined.set(data);
    joined.set(value, data.length);
    data = joined;
    for (;;) {
      const end = headerEnd(data);
      if (end < 0) break;
      const head = text.decode(data.subarray(0, end));
      const size = Number(/Content-Length: (\\d+)/.exec(head)[1]);
      if (data.length < end + 4 + size) break;
      const body = data.slice(end + 4, end + 4 + size);
      data = data.slice(end + 4 + size);
      if (head.includes("application/json")) {
        const last = JSON.parse(text.decode(body));
        ended = true;
        byId("status").textContent =
          "The app has ended (exit code " + last.code + ").\\n" + last.message;
      } else {
        const picture = await createImageBitmap(new Blob([body], {type: "image/png"}));
        context.drawImage(picture, 0, 0);
        picture.close();
        drawn = Number(/X-Seq: (\\d+)/.exec(head)[1]);
        tell();
      }
    }
  }
  lost();
}
watch().catch(lost);

// Input goes one request at a time, so that it arrives in order.
const waiting = [];
let sending = false;
async function send(event) {
  const last = waiting[waiting.length - 1];
  if (event.type === "wheel" && last && last.type === "wheel") {
    const sum = Math.sign(last.clicks) === Math.sign(event.clicks) ? last.clicks + event.clicks : event.clicks;
    last.clicks = Math.max(-3, Math.min(3, sum));
  } else {
    waiting.push(event);
  }
  if (sending) return;
  sending = true;
  try {
    while (waiting.length) await post("/input", {events: waiting.splice(0)});
  } catch (error) {
    waiting.length = 0;
    lost();
  }
  sending = false;
}
const turn = clicks => send({type: "wheel", clicks});

const keys = {Enter: "select", Escape: "back"};
const arrows = {ArrowLeft: -1, ArrowRight: 1};
const down = new Set();
function release(name) {
  if (down.delete(name)) send({type: "key", key: name, down: false});
}
addEventListener("keydown", event => {
  if (!(event.key in keys || event.key in arrows)) return;
  event.preventDefault();
  if (event.key in arrows) return turn(arrows[event.key]);  // held: goes on
  if (event.repeat) return;
  down.add(keys[event.key]);
  send({type: "key", key: keys[event.key], down: true});
});
addEventListener("keyup", event => {
  if (event.key in keys) release(keys[event.key]);
});
const releaseAll = () => { for (const name of [...down]) release(name); };
addEventListener("blur", releaseAll);
addEventListener("pagehide", releaseAll);
document.addEventListener("visibilitychange", () => { if (document.hidden) releaseAll(); });

// A mouse notch is one click. A touchpad's small steps are added up.
const STEP = 40;
let scrolled = 0, scrolledAt = 0;
addEventListener("wheel", event => {
  if (event.ctrlKey) return;  // zoom
  event.preventDefault();
  const by = event.deltaY;
  if (!by) return;
  if (event.deltaMode !== 0 || Math.abs(by) >= STEP) {
    scrolled = 0;
    return turn(Math.sign(by));
  }
  if (event.timeStamp - scrolledAt > 200 || Math.sign(by) !== Math.sign(scrolled)) scrolled = 0;
  scrolledAt = event.timeStamp;
  scrolled += by;
  if (Math.abs(scrolled) >= STEP) {
    turn(Math.sign(scrolled));
    scrolled -= Math.sign(scrolled) * STEP;
  }
}, {passive: false});

// Dragging round the circle: a click for each 15 degrees.
const circle = byId("wheel");
let angle = null, turned = 0;
const angleOf = event => {
  const box = circle.getBoundingClientRect();
  return Math.atan2(event.clientY - box.top - box.height / 2,
                    event.clientX - box.left - box.width / 2) * 180 / Math.PI;
};
circle.onpointerdown = event => {
  circle.setPointerCapture(event.pointerId);
  angle = angleOf(event);
  turned = 0;
};
circle.onpointermove = event => {
  if (angle === null) return;
  const now = angleOf(event);
  turned += ((now - angle + 540) % 360) - 180;
  angle = now;
  const clicks = Math.trunc(turned / 15);
  if (clicks) {
    turn(clicks);
    turned -= clicks * 15;
  }
};
circle.onpointerup = circle.onpointercancel = () => { angle = null; };
</script>
</html>
"""
