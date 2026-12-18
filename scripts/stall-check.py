#!/usr/bin/env python3
"""Stall check: a debug rex-linux whose host worker is wedged on purpose (REX_TEST_WEDGE_HOST)
must write a stall report with thread stacks and replace the worker, so its pane keeps updating.

Private everything: own Rex server and state dir, own headless labwc, own XDG dirs, scrubbed env.
Usage: stall-check.py <debug rex-linux> <new scratch dir>
"""
import json, os, subprocess, sys, time
from pathlib import Path

def main():
    app, work = Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve()
    work.mkdir(parents=True, exist_ok=False)
    procs = []
    endpoint = f"unix://{work}/rex.sock"
    base = {k: v for k, v in os.environ.items() if k not in (
        "DISPLAY", "WAYLAND_DISPLAY", "WAYLAND_SOCKET", "HYPRLAND_INSTANCE_SIGNATURE", "REX_SERVER", "REX_CONFIG")}
    for name in ("XDG_CONFIG_HOME", "XDG_RUNTIME_DIR", "XDG_DATA_HOME", "XDG_STATE_HOME"):
        (work / name).mkdir(mode=0o700)
        base[name] = str(work / name)
    base.update(XDG_SESSION_TYPE="wayland", XDG_CURRENT_DESKTOP="labwc", GIO_USE_VFS="local")

    def call(args, env=None, timeout=20):
        return subprocess.check_output(list(map(str, args)), env=env or base, text=True, timeout=timeout).strip()

    def spawn(args, name, env=None):
        log = (work / f"{name}.log").open("w")
        p = subprocess.Popen(list(map(str, args)), env=env or base, stdout=log, stderr=log, stdin=subprocess.DEVNULL)
        procs.append(p)
        return p

    def wait(pred, what, secs=15):
        end = time.monotonic() + secs
        while not pred():
            assert time.monotonic() < end, f"{what} did not happen in {secs}s"
            time.sleep(.2)

    def rex(*args):
        return call(["rex", "--autostart=false", "-S", endpoint, *args])

    try:
        home = work / "home"; home.mkdir()
        spawn(["rex", "server", "run", "--listen", endpoint, "--restore=false", "--state-dir", work / "server"],
              "server", dict(base, HOME=str(home), SHELL="/bin/bash"))
        wait(lambda: (work / "rex.sock").exists(), "the private server")
        sid = json.loads(rex("api", "call", "session.create", json.dumps({"label": "stall", "initial_windows": [
            {"window_label": "A", "layout": {"block": {"flavor": "com.superlogical.terminal.shell"}}}]})))["session_id"]
        block = next(w for l in rex("session", "inspect", sid).splitlines() if l.startswith("window:")
                     for w in l.split() if w.startswith("block:"))
        print("session", sid, "block", block)

        comp = work / "labwc"; comp.mkdir()
        (comp / "rc.xml").write_text('<labwc_config><core><decoration>client</decoration></core></labwc_config>')
        marker = work / "wayland-display"
        spawn(["labwc", "-C", comp, "-s", f"sh -c 'echo $WAYLAND_DISPLAY > {marker}'"], "labwc",
              dict(base, WLR_BACKENDS="headless", WLR_RENDERER="vulkan", WLR_HEADLESS_OUTPUTS="1"))
        wait(lambda: marker.exists() and marker.read_text().strip(), "the private compositor")
        env = dict(base, WAYLAND_DISPLAY=marker.read_text().strip())

        config = work / "workspace.json"
        config.write_text(json.dumps({"hosts": [{"label": "Stall host", "endpoint": endpoint}], "last_host": endpoint,
                                      "sessions": {endpoint: sid}}))
        stub = work / "bin"; stub.mkdir()
        (stub / "tailscale").write_text("#!/bin/sh\nexit 1\n"); (stub / "tailscale").chmod(0o755)
        app_env = dict(env, PATH=f"{stub}{os.pathsep}{env['PATH']}", REX_LINUX_NO_UPDATE_CHECK="1", REX_RUNE_NO_UPDATE_CHECK="1",
                       REX_TRACE_PIPE="1", REX_TEST_WEDGE_HOST="1")
        started = time.monotonic()
        spawn([app, "--endpoint", endpoint, "--session", sid, "--config", config, "--window-size", "1000x700"],
              "app", app_env)
        applog = work / "app.log"
        wait(lambda: "wedge" in applog.read_text(), "the wedge", 30)
        print("worker wedged at", round(time.monotonic() - started, 1), "s")

        reports = next((p for p in [work / "XDG_STATE_HOME" / "rex-rune" / "stalls", work / "XDG_STATE_HOME" / "rex-linux" / "stalls"] if p.exists()), work / "XDG_STATE_HOME" / "rex-rune" / "stalls")
        wait(lambda: reports.is_dir() and any(reports.iterdir()), "a stall report", 90)
        report = sorted(reports.iterdir())[0]
        wait(lambda: "Thread" in report.read_text() and "rex-host" in report.read_text(), "the stacks in the report", 120)
        text = report.read_text()
        print("report:", report.name, len(text.splitlines()), "lines")
        assert "host worker" in text and "has not run for" in text, text[:400]
        assert "thread::sleep" in text or "nanosleep" in text or "clock_nanosleep" in text, "the wedged stack"
        print("report names the stuck thread and shows it in sleep: ok")

        # The replacement worker must deliver this pane's output again.
        import hashlib
        def shot(tag):
            path = work / f"{tag}.png"; call(["grim", "-o", "HEADLESS-1", path], env)
            return hashlib.sha256(path.read_bytes()).hexdigest()
        token = f"after-stall-{int(time.time())}"
        time.sleep(5)  # the replacement worker reconnects its panes
        before = shot("before")
        rex("send", "-b", block, f"echo {token}\n")
        wait(lambda: shot("after") != before, "the pane's output on screen after the replacement", 30)
        print("the pane draws again after the replacement: ok")
        print("PASS")
    finally:
        for p in reversed(procs):
            p.terminate()
        for p in procs:
            try: p.wait(5)
            except subprocess.TimeoutExpired: p.kill()

main()
