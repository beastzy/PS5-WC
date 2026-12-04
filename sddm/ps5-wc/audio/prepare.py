#!/usr/bin/env python3
"""Start playback at unity gain on the login account's own Pulse server."""

import json
import os
from pathlib import Path
import subprocess
import sys
import time


def pactl(server, *args):
    try:
        result = subprocess.run(
            ["pactl", "--server", server, *args],
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            text=True,
            timeout=0.30,
        )
        return result.stdout.strip() if result.returncode == 0 else None
    except (OSError, subprocess.TimeoutExpired):
        return None


def set_unity(server, target, index):
    return (
        pactl(server, f"set-{target}-volume", index, "100%") is not None
        and pactl(server, f"set-{target}-mute", index, "0") is not None
    )


def prepare_output(server):
    sink = pactl(server, "get-default-sink")
    return bool(sink and sink != "auto_null" and set_unity(server, "sink", sink))


def prepare_stream(server, pid):
    raw = pactl(server, "--format=json", "list", "sink-inputs")
    try:
        inputs = json.loads(raw) if raw else []
    except json.JSONDecodeError:
        return False
    for stream in inputs:
        props = stream.get("properties", {})
        if str(props.get("application.process.id")) == pid and props.get("media.name") == "PS5-WC Login":
            return set_unity(server, "sink-input", str(stream["index"]))
    return False


def main():
    if os.environ.get("XDG_SESSION_CLASS") != "greeter":
        return 1
    runtime = Path(os.environ.get("XDG_RUNTIME_DIR", ""))
    if not runtime.is_absolute() or not runtime.is_dir() or runtime.stat().st_uid != os.getuid():
        return 1
    socket = runtime / "pulse/native"
    server = f"unix:{socket}"
    stage = sys.argv[1:]
    started = time.monotonic()
    deadline = started + (0.55 if stage else 2.10)
    while time.monotonic() < deadline:
        if socket.is_socket():
            ready = prepare_stream(server, stage[0]) if stage else prepare_output(server)
            if ready:
                return 0
        elif time.monotonic() - started >= 0.25:
            return 1
        time.sleep(0.065)
    return 1


if __name__ == "__main__":
    sys.exit(main())
