#!/usr/bin/env python3
"""Run after `cargo build --locked --example restart_after_update`.

Requires Xvfb and Mesa software rendering. It starts its own Xvfb on a free high display
(scripts/private_xvfb.py, never the person's) and uses private settings, seeds an already
completed update, then clicks Restart to finish in Rune's native loop: the fast exit must
hand the installed binary to the restart, replace the process with a stand-in program, and
report a restart that cannot start with status 1 (scripts/restart_after_update.py). The
client runs directly, not through xvfb-run, so its stdout and stderr stay apart everywhere
(Debian's xvfb-run merges them). Nothing installs or runs a real client.
REX_BIN can override the path to the native test entry point.
"""

import subprocess
import sys
import tempfile
from pathlib import Path

SCRIPTS = Path(__file__).resolve().parent
if str(SCRIPTS) not in sys.path:
    sys.path.insert(0, str(SCRIPTS))
from private_xvfb import start_xvfb
from restart_after_update import base_env, binary, check_all


def main():
    with tempfile.TemporaryDirectory(prefix="rex-update-restart-") as scratch:
        private = Path(scratch)
        server, display = start_xvfb(
            "1280x800x24", env=base_env(private), stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL)
        try:
            def run(args, extra):
                # base_env has no WAYLAND_DISPLAY, so the client can only use this display.
                return subprocess.run(
                    ["timeout", "--kill-after=5s", "30s", str(binary()), *args],
                    cwd=private,
                    env=dict(base_env(private), DISPLAY=display, **extra),
                    capture_output=True,
                    text=True,
                )

            check_all(run, private, "x11")
        finally:
            if server.poll() is None:
                server.terminate()
            try:
                server.wait(timeout=5)
            except subprocess.TimeoutExpired:
                server.kill()
                server.wait()


if __name__ == "__main__":
    main()
