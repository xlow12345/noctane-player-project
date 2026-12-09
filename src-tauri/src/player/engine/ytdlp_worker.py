"""Private JSON-lines adapter for the Linux experimental yt-dlp worker."""

import contextlib
import io
import json
import os
import sys

import yt_dlp
from yt_dlp.version import __version__


VERSION = 1
MAX_FRAME = 64 * 1024
cli = sys.argv[1]
requests = sys.stdin.buffer
protocol = os.fdopen(os.dup(sys.stdout.fileno()), "w", encoding="utf-8", buffering=1)
# Uncaptured output (including from child processes) must stay off the protocol.
os.dup2(sys.stderr.fileno(), sys.stdout.fileno())


def send(kind, **fields):
    frame = json.dumps({"type": kind, "version": VERSION, **fields})
    if len(frame) >= MAX_FRAME:
        raise ValueError("worker frame too large")
    print(frame, file=protocol)


def extract(args):
    stdout = io.StringIO()
    stderr = io.StringIO()
    original_argv = sys.argv
    sys.argv = [cli, *args]
    try:
        with contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
            try:
                # The CLI entry point constructs and closes a fresh YoutubeDL on every call.
                # Using the same argv also preserves the CLI's settings and config discovery.
                yt_dlp.main()
            except SystemExit as error:
                if error.code not in (0, None):
                    return "extraction_error", {"diagnostic": stderr.getvalue()[-4096:]}
        return "success", {"stream": json.loads(stdout.getvalue())}
    finally:
        sys.argv = original_argv


send("ready", yt_dlp_version=__version__)
while line := requests.readline(MAX_FRAME + 1):
    if len(line) > MAX_FRAME or not line.endswith(b"\n"):
        break
    request = json.loads(line)
    if request["version"] != VERSION:
        break
    try:
        kind, payload = extract(request["args"])
        send(kind, id=request["id"], **payload)
    except Exception:
        send("fault", id=request["id"])
        break
