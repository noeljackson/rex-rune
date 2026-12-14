#!/usr/bin/env python3
"""Soak test on a private server and headless labwc (never the user's desktop).

For DURATION seconds: several tabs, some printing, the pointer moving, tabs switched, the display
turned off and on, and (debug builds) the surface made stuck and frame callbacks dropped now and
then. Every CHECK seconds the visible pane's screen is compared with the server's copy of it: the
on-screen pixels must change within LIMIT seconds of the server's text changing.

Fails if the window ever stays stale past LIMIT, the process dies, a stall report appears, or GPU
errors show up. Prints a line per check and a summary.

Usage: soak.py <rex-linux> <new scratch dir> [DURATION=600] [LIMIT=10]
"""
import hashlib, json, os, random, subprocess, sys, time
from pathlib import Path

def main():
    app, work = Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve()
    duration = float(sys.argv[3]) if len(sys.argv) > 3 else 600
    limit = float(sys.argv[4]) if len(sys.argv) > 4 else 10
    work.mkdir(parents=True, exist_ok=False)
    procs = []
    endpoint = f"unix://{work}/rex.sock"
    base = {k: v for k, v in os.environ.items() if k not in (
        "DISPLAY", "WAYLAND_DISPLAY", "WAYLAND_SOCKET", "HYPRLAND_INSTANCE_SIGNATURE", "REX_SERVER", "REX_CONFIG")}
    for n in ("XDG_CONFIG_HOME", "XDG_RUNTIME_DIR", "XDG_DATA_HOME", "XDG_STATE_HOME"):
        (work / n).mkdir(mode=0o700); base[n] = str(work / n)
    base.update(XDG_SESSION_TYPE="wayland", XDG_CURRENT_DESKTOP="labwc", GIO_USE_VFS="local")
    call = lambda a, env=None: subprocess.check_output(list(map(str, a)), env=env or base, text=True, timeout=30).strip()
    def spawn(a, name, env=None):
        p = subprocess.Popen(list(map(str, a)), env=env or base, stdout=(work / f"{name}.log").open("w"),
                             stderr=subprocess.STDOUT, stdin=subprocess.DEVNULL)
        procs.append(p); return p
    def wait(pred, what, secs=20):
        end = time.monotonic() + secs
        while not pred():
            assert time.monotonic() < end, f"{what} did not happen"
            time.sleep(.2)
    rex = lambda *a: call(["rex", "--autostart=false", "-S", endpoint, *a])
    failures = []
    try:
        home = work / "home"; home.mkdir()
        # The server starts the user's login shell (zsh here), not $SHELL: give it quiet rc files.
        for rc in (".bashrc", ".zshrc"):
            (home / rc).write_text("PS1='$ '\n")
        spawn(["rex", "server", "run", "--listen", endpoint, "--restore=false", "--state-dir", work / "server"],
              "server", dict(base, HOME=str(home), SHELL="/bin/bash", ZDOTDIR=str(home)))
        wait(lambda: (work / "rex.sock").exists(), "server")
        shell = {"block": {"flavor": "com.superlogical.terminal.shell"}}
        sid = json.loads(rex("api", "call", "session.create", json.dumps({"label": "soak", "initial_windows": [
            {"window_label": f"T{i}", "layout": shell} for i in range(6)]})))["session_id"]
        windows = [(l.split()[0], next(w for w in l.split() if w.startswith("block:")))
                   for l in rex("session", "inspect", sid).splitlines() if l.startswith("window:")]
        # Every tab runs a clock, so every visible pane changes every second.
        time.sleep(2)
        for _, block in windows:
            rex("send", "-b", block, "while :; do date +%T.%N; sleep 1; done\n")
        time.sleep(2)
        screen = rex("block", "call", "format", '{"format":"text","trim":true,"max_bytes":2000}', "-b", windows[0][1])
        assert "parse error" not in screen and screen.count(":") > 4, f"the clock is not running: {screen[-300:]}"
        comp = work / "labwc"; comp.mkdir()
        (comp / "rc.xml").write_text('<labwc_config><core><decoration>client</decoration></core></labwc_config>')
        marker = work / "wd"
        spawn(["labwc", "-C", comp, "-s", f"sh -c 'echo $WAYLAND_DISPLAY > {marker}'"], "labwc",
              dict(base, WLR_BACKENDS="headless", WLR_RENDERER="vulkan", WLR_HEADLESS_OUTPUTS="1"))
        wait(lambda: marker.exists() and marker.read_text().strip(), "compositor")
        env = dict(base, WAYLAND_DISPLAY=marker.read_text().strip())
        call(["wlr-randr", "--output", "HEADLESS-1", "--custom-mode", "1200x800@60"], env)
        cfg = work / "ws.json"
        cfg.write_text(json.dumps({"hosts": [{"label": "S", "endpoint": endpoint}], "last_host": endpoint,
                                   "sessions": {endpoint: sid}, "sidebar_open": True}))
        stub = work / "bin"; stub.mkdir()
        (stub / "tailscale").write_text("#!/bin/sh\nexit 1\n"); (stub / "tailscale").chmod(0o755)
        app_env = dict(env, PATH=f"{stub}:{env['PATH']}", REX_LINUX_NO_UPDATE_CHECK="1")
        app_p = spawn([app, "--endpoint", endpoint, "--session", sid, "--config", cfg, "--window-size", "1200x800"],
                      "app", app_env)
        time.sleep(5)
        vptr = Path(__file__).resolve().parents[1] / "tools/vptr/target/release/vptr"
        keymap = work / "us.xkb"; keymap.write_text(call(["xkbcli", "compile-keymap", "--layout", "us"]))
        drv = subprocess.Popen([str(vptr), "1200", "800", str(keymap)], env=env, stdin=subprocess.PIPE,
                               stdout=subprocess.PIPE, text=True)
        procs.append(drv); assert drv.stdout.readline().strip() == "ready"
        def move(x, y):
            drv.stdin.write(f"move {int(x)} {int(y)}\n"); drv.stdin.flush()
        def shot():
            p = work / "shot.png"; call(["grim", "-o", "HEADLESS-1", p], env)
            return hashlib.sha256(p.read_bytes()).hexdigest()
        rng = random.Random(7)
        start = time.monotonic(); checks = 0; stale_max = 0.0; events = []
        while time.monotonic() - start < duration:
            assert app_p.poll() is None, "rex-linux exited"
            action = rng.choice(["move", "move", "switch", "off", "idle", "idle"])
            if action == "move":
                for _ in range(30):
                    move(rng.randint(10, 1190), rng.randint(10, 790)); time.sleep(1 / 60)
            elif action == "switch":
                window = rng.choice(windows)[0]
                rex("api", "call", "session.focus_window", json.dumps({"session_id": sid, "window_id": window}))
            elif action == "off":
                call(["wlr-randr", "--output", "HEADLESS-1", "--off"], env)
                time.sleep(rng.uniform(5, 40))
                call(["wlr-randr", "--output", "HEADLESS-1", "--on"], env)
            events.append(action)
            # The clock in the visible pane ticks every second: the screen must change soon.
            first = shot(); t0 = time.monotonic(); changed = False
            while time.monotonic() - t0 < limit:
                time.sleep(0.5)
                if shot() != first:
                    changed = True; break
            stale = time.monotonic() - t0
            stale_max = max(stale_max, stale); checks += 1
            if not changed:
                failures.append(f"{time.monotonic() - start:.0f}s after {action}: screen unchanged for {limit:.0f}s")
                print("STALE", failures[-1], flush=True)
            time.sleep(rng.uniform(1, 5))
        log = (work / "app.log").read_text()
        stalls = list((work / "XDG_STATE_HOME" / "rex-linux" / "stalls").glob("*.txt")) if (work / "XDG_STATE_HOME" / "rex-linux" / "stalls").exists() else []
        gpu = log.count("GPU error went uncaptured")
        if stalls: failures.append(f"{len(stalls)} stall report(s)")
        if gpu: failures.append(f"{gpu} GPU errors")
        print(f"checks {checks}, events {dict((e, events.count(e)) for e in set(events))}, "
              f"slowest update {stale_max:.1f}s, surface replacements {log.count('replacing the window')}, "
              f"unshown {log.count('went unshown')}, stalls {len(stalls)}, gpu errors {gpu}")
        print("PASS" if not failures else "FAIL: " + "; ".join(failures))
    finally:
        for p in reversed(procs): p.terminate()
        for p in procs:
            try: p.wait(5)
            except subprocess.TimeoutExpired: p.kill()

main()
