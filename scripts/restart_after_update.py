"""Restart to finish, checked on a private display: shared by restart-after-update-x11.py and
restart-after-update-wayland-private.py.

Each case starts examples/restart_after_update.rs with a seeded completed update and clicks
Restart to finish in Rune's native loop. Rune's fast exit must hand the installed binary to
the app's restart and nothing may crash on the way out:

- hook: the restart reports the binary and the process ends with status 0;
- exec: the app's own restart replaces the process with a stand-in program in the private
  folder, which records the arguments it was given (this launch's, without --new);
- failure: a program that does not exist is reported on stderr and the process ends with
  status 1, never 0.

Nothing installs or runs a real client.
"""

import os
import shlex
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CLIENT = "/usr/bin/rex-rune"


def binary():
    return Path(os.environ.get("REX_BIN", ROOT / "target/debug/examples/restart_after_update")).resolve()


def launch(private):
    """The example's arguments: private settings, an endpoint nothing listens on, and the click."""
    script = private / "restart.json"
    # Rune times the click from the first drawn frame, after Settings opens.
    script.write_text('[{"t": 1, "key": "updates-restart"}]')
    return [
        "--config", str(private / "workspace.json"),
        "--endpoint", f"unix://{private / 'unused-rex.sock'}",
        "--new", "Shell",
        "--window-size", "1024x700", "--", "--window-script", str(script),
    ]


def base_env(private):
    return {
        "PATH": os.environ["PATH"],
        "HOME": str(private),
        "XDG_RUNTIME_DIR": str(private),
        "TMPDIR": str(private),
        "LANG": "C.UTF-8",
        "DBUS_SESSION_BUS_ADDRESS": f"unix:path={private / 'unused-bus'}",
        "REX_RUNE_NO_UPDATE_CHECK": "1",
        "LIBGL_ALWAYS_SOFTWARE": "1",
        "RUNE_CPU_FIRST": "0",
    }


def fail(case, result, why):
    raise SystemExit(
        f"{case}: {why} (exit {result.returncode}):\n{result.stdout}{result.stderr}"
    )


def check_all(run, private, display):
    """`run(args, env)` starts the example with `args` and extra `env` on the private display
    and returns its finished subprocess.CompletedProcess."""
    args = launch(private)
    received = f"fast exit restart received {CLIENT}"

    result = run(args, {})
    if result.returncode != 0 or received not in result.stdout.splitlines():
        fail("hook", result, "the fast exit did not hand over the restart binary")
    print(f"PASS ({display}): the fast exit handed {CLIENT} to the restart and exited 0")

    record = private / "restarted-args"
    stand_in = private / "stand-in-client"
    stand_in.write_text(
        f"#!/bin/sh\nprintf '%s\\n' \"$@\" > {shlex.quote(str(record))}\necho 'stand-in client started'\n"
    )
    stand_in.chmod(0o700)
    result = run(args, {"REX_RESTART_INTO": str(stand_in)})
    lines = result.stdout.splitlines()
    if result.returncode != 0 or received not in lines or "stand-in client started" not in lines:
        fail("exec", result, "the restart did not replace the process")
    expected = [a for i, a in enumerate(args) if a != "--new" and (i == 0 or args[i - 1] != "--new")]
    given = record.read_text().splitlines()
    if given != expected:
        fail("exec", result, f"the restarted client got {given}, not {expected}")
    print(f"PASS ({display}): the restart replaced the process with this launch's arguments, without --new")

    missing = private / "missing-client"
    result = run(args, {"REX_RESTART_INTO": str(missing)})
    if (
        result.returncode != 1
        or received not in result.stdout.splitlines()
        or f"Error: could not start {missing}" not in result.stderr
        or "Rex could not restart" not in result.stderr
    ):
        fail("failure", result, "a restart that cannot start was not reported with status 1")
    print(f"PASS ({display}): a restart that cannot start says so and exits 1")
