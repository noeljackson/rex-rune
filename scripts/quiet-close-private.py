#!/usr/bin/env python3
"""Check Ask before closing's "If a program is running" against a disposable Rex server (#223).

Build `cargo build --locked --no-default-features --example quiet_close_probe` and pass that
executable and a Rex executable that serves API 33 or later. The server runs with a private
HOME, XDG folders, state folder, empty config and socket under TMPDIR, `--restore=false`, and
is stopped by its own PID; nothing of the person's Rex, sessions or desktop is used. The probe
checks that a fresh shell reads as idle, a program in front of it as busy, and that a close
held for 600 seconds is accepted and comes back with Undo close.
"""
import argparse
import os
from pathlib import Path
import subprocess
import tempfile
import time


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("probe", type=Path)
    parser.add_argument("rex", type=Path)
    args = parser.parse_args()
    probe = args.probe.resolve(strict=True)
    rex = args.rex.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="rex-quiet-close-") as directory:
        root = Path(directory).resolve()
        socket = root / "rex.sock"
        endpoint = f"unix://{socket}"
        env = {
            key: value for key, value in os.environ.items()
            if not key.startswith(("REX_", "XDG_"))
            and key not in ("DISPLAY", "WAYLAND_DISPLAY", "DBUS_SESSION_BUS_ADDRESS", "SSH_AUTH_SOCK")
        }
        for key in ("HOME", "XDG_CONFIG_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME", "XDG_RUNTIME_DIR", "TMPDIR"):
            folder = root / key.lower()
            folder.mkdir(mode=0o700)
            env[key] = str(folder)
        config = root / "empty.lua"
        config.touch()
        log = root / "server.log"
        with log.open("w") as out:
            server = subprocess.Popen([
                rex, "server", "run", "--listen", endpoint, "--restore=false",
                "--config", str(config), "--state-dir", str(root / "rex-state"),
            ], cwd=root, env=env, stdout=out, stderr=subprocess.STDOUT)
        try:
            deadline = time.monotonic() + 10
            while not socket.is_socket():
                if server.poll() is not None or time.monotonic() >= deadline:
                    raise RuntimeError("private server did not start")
                time.sleep(0.05)
            subprocess.run([probe, endpoint], cwd=root, env=env, check=True, timeout=90)
        except Exception:
            print(log.read_text())
            raise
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
