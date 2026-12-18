#!/usr/bin/env python3
"""Hover check on a private server and headless labwc: pointer moves that change nothing on
screen draw no frame, and a move onto something that shows hover still draws.

Usage: hover-check.py <rex-linux> <new scratch dir>
"""
import hashlib, json, os, subprocess, sys, time
from pathlib import Path

def main():
    app, work = Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve()
    work.mkdir(parents=True, exist_ok=False)
    procs = []
    endpoint = f"unix://{work}/rex.sock"
    base = {k: v for k, v in os.environ.items() if k not in (
        "DISPLAY", "WAYLAND_DISPLAY", "WAYLAND_SOCKET", "HYPRLAND_INSTANCE_SIGNATURE", "REX_SERVER", "REX_CONFIG")}
    for n in ("XDG_CONFIG_HOME", "XDG_RUNTIME_DIR", "XDG_DATA_HOME", "XDG_STATE_HOME"):
        (work / n).mkdir(mode=0o700); base[n] = str(work / n)
    base.update(XDG_SESSION_TYPE="wayland", XDG_CURRENT_DESKTOP="labwc", GIO_USE_VFS="local")
    call = lambda a, env=None: subprocess.check_output(list(map(str, a)), env=env or base, text=True, timeout=30).strip()
    def spawn(a, name, env=None, **kw):
        p = subprocess.Popen(list(map(str, a)), env=env or base, stdout=(work / f"{name}.log").open("w"),
                             stderr=subprocess.STDOUT, stdin=subprocess.DEVNULL, **kw)
        procs.append(p); return p
    def wait(pred, what, secs=20):
        end = time.monotonic() + secs
        while not pred():
            assert time.monotonic() < end, f"{what} did not happen"
            time.sleep(.2)
    rex = lambda *a: call(["rex", "--autostart=false", "-S", endpoint, *a])
    try:
        home = work / "home"; home.mkdir()
        (home / ".bashrc").write_text("PS1='$ '\n")
        spawn(["rex", "server", "run", "--listen", endpoint, "--restore=false", "--state-dir", work / "server"],
              "server", dict(base, HOME=str(home), SHELL="/bin/bash"))
        wait(lambda: (work / "rex.sock").exists(), "server")
        shell = {"block": {"flavor": "com.superlogical.terminal.shell"}}
        sid = json.loads(rex("api", "call", "session.create", json.dumps({"label": "hover", "initial_windows": [
            {"window_label": f"T{i}", "layout": shell} for i in range(4)]})))["session_id"]
        comp = work / "labwc"; comp.mkdir()
        (comp / "rc.xml").write_text('<labwc_config><core><decoration>client</decoration></core></labwc_config>')
        marker = work / "wd"
        spawn(["labwc", "-C", comp, "-s", f"sh -c 'echo $WAYLAND_DISPLAY > {marker}'"], "labwc",
              dict(base, WLR_BACKENDS="headless", WLR_RENDERER="vulkan", WLR_HEADLESS_OUTPUTS="1"))
        wait(lambda: marker.exists() and marker.read_text().strip(), "compositor")
        env = dict(base, WAYLAND_DISPLAY=marker.read_text().strip())
        call(["wlr-randr", "--output", "HEADLESS-1", "--custom-mode", "1200x800@60"], env)
        cfg = work / "ws.json"
        cfg.write_text(json.dumps({"hosts": [{"label": "H", "endpoint": endpoint}], "last_host": endpoint,
                                   "sessions": {endpoint: sid}, "sidebar_open": True, "vertical_tabs": True,
                                   "sidebar_width": 300.0, "ui_scale": 1.0}))
        stub = work / "bin"; stub.mkdir()
        (stub / "tailscale").write_text("#!/bin/sh\nexit 1\n"); (stub / "tailscale").chmod(0o755)
        spawn([app, "--endpoint", endpoint, "--session", sid, "--config", cfg, "--window-size", "1200x800"], "app",
              dict(env, PATH=f"{stub}:{env['PATH']}", REX_LINUX_NO_UPDATE_CHECK="1"))
        time.sleep(5)
        vptr = Path(__file__).resolve().parents[1] / "tools/vptr/target/release/vptr"
        keymap = work / "us.xkb"; keymap.write_text(call(["xkbcli", "compile-keymap", "--layout", "us"]))
        drv = subprocess.Popen([str(vptr), "1200", "800", str(keymap)], env=env, stdin=subprocess.PIPE,
                               stdout=subprocess.PIPE, text=True)
        procs.append(drv); assert drv.stdout.readline().strip() == "ready"
        def move(x, y):
            drv.stdin.write(f"move {int(x)} {int(y)}\n"); drv.stdin.flush()
        def shot(tag):
            p = work / f"{tag}.png"; call(["grim", "-o", "HEADLESS-1", p], env)
            return hashlib.sha256(p.read_bytes()).hexdigest()
        # Over the terminal: a sweep across plain cells changes nothing on screen.
        move(800, 500); time.sleep(1)
        before = shot("term-before")
        for i in range(60):
            move(700 + i * 4, 400 + i * 2); time.sleep(1 / 60)
        time.sleep(1)
        after = shot("term-after")
        same_term = before == after
        # Onto a sidebar tab row: its hover look must appear.
        move(150, 700); time.sleep(1)
        off_row = shot("row-off")
        rows = []
        for y in range(80, 400, 12):
            move(150, y); time.sleep(0.25)
            rows.append(shot(f"row-{y}"))
        hover_shown = any(h != off_row for h in rows)
        print("sweep over the terminal leaves the screen unchanged:", same_term)
        print("moving over sidebar rows shows hover:", hover_shown)
        print("PASS" if same_term and hover_shown else "FAIL")
    finally:
        for p in reversed(procs): p.terminate()
        for p in procs:
            try: p.wait(5)
            except subprocess.TimeoutExpired: p.kill()

main()
