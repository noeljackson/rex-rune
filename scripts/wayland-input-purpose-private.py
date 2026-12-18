#!/usr/bin/env python3
"""Check the Wayland input purpose a terminal advertises (#219) on a private desktop.

Starts its own Rex server, session D-Bus, headless sway, fcitx5 (an input method, without
which sway never gives a client text input focus) and tools/vptr's virtual keyboard, then
opens the client with WAYLAND_DEBUG=client and reads the `zwp_text_input_v3` requests it
sends. One text input stays enabled while the client commits each content type: the prompt
purpose 13 (terminal) with no hints, the find field 0 (normal), and the prompt 13 again after
Escape. This checks the protocol the client speaks, not Plasma Keyboard itself.

Requires rex, sway, fcitx5, dbus-daemon, xkbcli, a built client and a built vptr.
Environment:
  REX_BIN    the client to test (default target/debug/rex-rune).
  REX_VPTR   the virtual input helper (default tools/vptr/target/release/vptr).
Nothing reaches the person's desktop, server, bus or settings: every process gets its own
HOME, XDG directories, runtime directory and bus, and the folder is removed at the end.
"""
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
BINARY = os.environ.get("REX_BIN", str(ROOT / "target/debug/rex-rune"))
VPTR = os.environ.get("REX_VPTR", str(ROOT / "tools/vptr/target/release/vptr"))
REQUEST = re.compile(r"-> zwp_text_input_v3#(\d+)\.(enable|disable|set_content_type|commit)\(([^)]*)\)")
TERMINAL, NORMAL = "0, 13", "0, 0"
LEFTCTRL, LEFTSHIFT, KEY_F, ESCAPE = 29, 42, 33, 1


def wait(predicate, message, seconds=10):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        if predicate():
            return
        time.sleep(0.05)
    raise AssertionError(message() if callable(message) else message)


def committed(requests, start, expected):
    """The index after a commit and its enabled object, if `expected` was set since `start`."""
    state = {}
    for index, (obj, request, args) in enumerate(requests):
        enabled, purpose, purpose_at = state.get(obj, (False, None, -1))
        if request == "enable":
            state[obj] = (True, None, -1)
        elif request == "disable":
            state[obj] = (False, None, -1)
        elif request == "set_content_type" and enabled:
            state[obj] = (True, args, index)
        elif request == "commit" and enabled and purpose_at >= start and purpose == expected:
            return index + 1, obj
    return None


def run(work):
    env = {k: v for k, v in os.environ.items()
           if k in ("PATH", "LANG", "LC_ALL", "TMPDIR", "USER", "LOGNAME", "SHELL", "TERM")}
    for name, folder in [("HOME", "home"), ("XDG_CONFIG_HOME", "config"),
                         ("XDG_STATE_HOME", "state"), ("XDG_CACHE_HOME", "cache"),
                         ("XDG_DATA_HOME", "data"), ("XDG_RUNTIME_DIR", "runtime")]:
        path = work / folder
        path.mkdir(mode=0o700)
        env[name] = str(path)
    runtime = work / "runtime"
    processes = []

    def spawn(args, name, extra=None, **kwargs):
        log = (work / f"{name}.log").open("w")
        process = subprocess.Popen(args, env=dict(env, **(extra or {})), stdout=log,
                                   stderr=subprocess.STDOUT, **kwargs)
        processes.append(process)
        return process

    try:
        bus = runtime / "bus"
        (work / "bus.conf").write_text(
            '<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"'
            ' "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">'
            f"<busconfig><type>session</type><listen>unix:path={bus}</listen>"
            '<policy context="default"><allow send_destination="*" eavesdrop="true"/>'
            '<allow eavesdrop="true"/><allow own="*"/></policy>'
            "</busconfig>")
        spawn(["dbus-daemon", f"--config-file={work / 'bus.conf'}", "--nofork", "--nopidfile"], "bus")
        wait(bus.exists, "private bus did not start")
        env["DBUS_SESSION_BUS_ADDRESS"] = f"unix:path={bus}"

        (work / "sway.conf").write_text("output HEADLESS-1 resolution 1280x800\n")
        spawn(["sway", "-c", str(work / "sway.conf")], "sway", {
            "WLR_BACKENDS": "headless", "WLR_LIBINPUT_NO_DEVICES": "1", "WLR_RENDERER": "pixman"})
        wait(lambda: any(p.name.startswith("wayland-") and not p.name.endswith(".lock")
                         for p in runtime.iterdir()), "headless sway did not start")
        env["WAYLAND_DISPLAY"] = next(p.name for p in runtime.iterdir()
                                      if p.name.startswith("wayland-") and not p.name.endswith(".lock"))

        keymap = work / "us.xkb"
        keymap.write_text(subprocess.check_output(
            ["xkbcli", "compile-keymap", "--layout", "us"], env=env, text=True))
        driver = subprocess.Popen([VPTR, "1280", "800", str(keymap)], env=env, text=True,
                                  stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        processes.append(driver)
        assert driver.stdout.readline().strip() == "ready", "vptr did not start"

        def keys(*lines):
            driver.stdin.write("".join(f"{line}\n" for line in lines))
            driver.stdin.flush()

        socket = work / "rex.sock"
        endpoint = f"unix://{socket}"
        spawn(["rex", "server", "run", "--listen", endpoint, "--restore=false",
               "--config", "/dev/null", "--state-dir", str(work / "server")], "server")
        wait(socket.exists, "private Rex server did not start")
        session = json.loads(subprocess.check_output(
            ["rex", "--autostart=false", "--server", endpoint, "api", "call", "session.create",
             json.dumps({"label": "purpose", "initial_windows": [{"window_label": "shell", "layout": {
                 "block": {"flavor": "com.superlogical.terminal.shell"}}}]})],
            env=env, text=True, timeout=15))["session_id"]

        spawn(["fcitx5", "--disable=all", "--enable=wayland,waylandim,keyboard,dbus"], "fcitx5")
        time.sleep(2)

        config = work / "workspace.json"
        config.write_text(json.dumps({"hosts": [{"label": "private", "endpoint": endpoint}]}))
        stub = work / "bin"
        stub.mkdir()
        (stub / "tailscale").write_text("#!/bin/sh\nexit 1\n")
        (stub / "tailscale").chmod(0o755)
        trace = work / "client.log"
        spawn([BINARY, "--session", session, "--config", str(config)], "client", {
            "PATH": f"{stub}{os.pathsep}{env['PATH']}", "WAYLAND_DEBUG": "client",
            "REX_RUNE_NO_UPDATE_CHECK": "1"})

        cursor, input_object = 0, None

        def requests():
            return REQUEST.findall(trace.read_text(errors="replace"))

        def expect(purpose, what, seconds=10):
            nonlocal cursor, input_object
            found = []

            def reached():
                found[:] = [committed(requests(), cursor, purpose)]
                return found[0] is not None

            wait(reached, lambda: f"{what}: no enabled text input committed content type {purpose}; "
                 f"requests since the last state: {requests()[cursor:][-8:]}", seconds)
            end, obj = found[0]
            if input_object is not None:
                assert obj == input_object, f"{what}: switched text input objects"
                assert not any(
                    target == obj and request in ("enable", "disable")
                    for target, request, _ in requests()[cursor:end]
                ), f"{what}: toggled idle text input"
            cursor, input_object = end, obj
            print(f"{what}: enabled text input committed content type {purpose}")

        expect(TERMINAL, "prompt", 20)
        keys(f"kdown {LEFTCTRL}", f"kdown {LEFTSHIFT}", "mods 5", f"kdown {KEY_F}", f"kup {KEY_F}",
             f"kup {LEFTSHIFT}", f"kup {LEFTCTRL}", "mods 0")
        expect(NORMAL, "find field")
        keys(f"kdown {ESCAPE}", f"kup {ESCAPE}")
        expect(TERMINAL, "prompt again")
    finally:
        for process in reversed(processes):
            process.terminate()
        for process in reversed(processes):
            try:
                process.wait(timeout=8)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="rex-input-purpose-") as directory:
        run(Path(directory))
    print("PASS")
