#!/usr/bin/env python3
"""Performance bench on a private Rex server and headless labwc (never the user's desktop).

Scenarios, each measured over WINDOW seconds after a settle:
  idle      one tab, a quiet shell
  output    one tab printing ~200 lines/s
  tabs      20 tabs, one active, all quiet
Reports per scenario: CPU % of a core (whole process and UI thread), RSS MB, threads, frames
drawn per second, and frame CPU p50/p95 (REX_FRAME_STATS).

Usage: perf-bench.py <rex-linux> <new scratch dir> [WINDOW]   -> prints a table, writes bench.json
"""
import hashlib, json, os, re, subprocess, sys, time
from pathlib import Path

def main():
    app, work = Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve()
    window = float(sys.argv[3]) if len(sys.argv) > 3 else 20
    work.mkdir(parents=True, exist_ok=False)
    results = {}
    scenarios = (("idle", 1, None),
                 ("output", 1, "while :; do seq 1 20; sleep 0.1; done"),
                 ("tabs", 20, None),
                 ("tabs+out", 20, "while :; do seq 1 20; sleep 0.1; done"),
                 ("sessions", 6, None),
                 ("typing", 1, "__typing__"),
                 ("mouse", 6, "__mouse__"),
                 # Like a working day: 6 sessions, 30 tabs, a big window, the pointer moving and one
                 # pane printing.
                 ("real", 5, "__real__"),
                 # An agent's spinner: one short line redrawn in place ten times a second, in a big
                 # window, the way a coding agent's status line animates.
                 # 20 tabs, every one printing, each visited once, one on screen: what hidden
                 # panes with output cost.
                 ("allout", 20, "__allout__"),
                 ("spinner", 1, "while :; do for c in '|' / - '\\\\'; do printf '\\r%s working' \"$c\"; sleep 0.1; done; done"))
    only = os.environ.get("ONLY")
    for name, tabs, cmd in scenarios:
        if only and name != only:
            continue
        os.environ["BENCH_SCENARIO"] = name
        results[name] = run(app, work / name, tabs, cmd, window)
        r = results[name]
        print(f"{name:<7} cpu {r['cpu']:5.1f}%  ui {r['ui']:5.1f}%  host {r['host']:5.1f}%  rss {r['rss']:4.0f} MB  threads {r['threads']:3d}  "
              f"frames/s {r['fps']:5.1f}  frame p50 {r['p50']}  p95 {r['p95']}", flush=True)
    (work / "bench.json").write_text(json.dumps(results, indent=1))

def run(app, work, tabs, cmd, window):
    work.mkdir()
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
    try:
        home = work / "home"; home.mkdir()
        # A plain, quiet shell: no user rc files, no first-run wizard.
        (home / ".bashrc").write_text("PS1='$ '\n")
        (home / ".zshrc").write_text("PS1='$ '\n")
        spawn(["rex", "server", "run", "--listen", endpoint, "--restore=false", "--state-dir", work / "server"],
              "server", dict(base, HOME=str(home), SHELL="/bin/bash", ZDOTDIR=str(home)))
        wait(lambda: (work / "rex.sock").exists(), "server")
        shell = {"block": {"flavor": "com.superlogical.terminal.shell"}}
        sid = json.loads(rex("api", "call", "session.create", json.dumps({"label": "bench", "initial_windows": [
            {"window_label": f"T{i}", "layout": shell} for i in range(tabs)]})))["session_id"]
        # "sessions": five more sessions of three tabs each, as a working day leaves them.
        if os.environ.get("BENCH_SCENARIO") in ("sessions", "real"):
            for k in range(5):
                rex("api", "call", "session.create", json.dumps({"label": f"s{k}", "initial_windows": [
                    {"window_label": f"S{k}T{i}", "layout": shell} for i in range(3 if os.environ.get("BENCH_SCENARIO") == "sessions" else 5)]}))
        windows = [(l.split()[0], next(w for w in l.split() if w.startswith("block:")))
                   for l in rex("session", "inspect", sid).splitlines() if l.startswith("window:")]
        first = windows[0][1]
        comp = work / "labwc"; comp.mkdir()
        (comp / "rc.xml").write_text('<labwc_config><core><decoration>client</decoration></core></labwc_config>')
        marker = work / "wd"
        spawn(["labwc", "-C", comp, "-s", f"sh -c 'echo $WAYLAND_DISPLAY > {marker}'"], "labwc",
              dict(base, WLR_BACKENDS="headless", WLR_RENDERER="vulkan", WLR_HEADLESS_OUTPUTS="1"))
        wait(lambda: marker.exists() and marker.read_text().strip(), "compositor")
        env = dict(base, WAYLAND_DISPLAY=marker.read_text().strip())
        big = os.environ.get("BENCH_SCENARIO") in ("real", "spinner")
        call(["wlr-randr", "--output", "HEADLESS-1", "--custom-mode", "1720x1400@60" if big else "1400x900@60"], env)
        cfg = work / "ws.json"
        cfg.write_text(json.dumps({"hosts": [{"label": "B", "endpoint": endpoint}], "last_host": endpoint,
                                   "sessions": {endpoint: sid}, "sidebar_open": True}))
        stub = work / "bin"; stub.mkdir()
        (stub / "tailscale").write_text("#!/bin/sh\nexit 1\n"); (stub / "tailscale").chmod(0o755)
        app_p = spawn([app, "--endpoint", endpoint, "--session", sid, "--config", cfg, "--window-size", "1700x1380" if big else "1400x900"], "app",
                      dict(env, PATH=f"{stub}:{env['PATH']}", REX_LINUX_NO_UPDATE_CHECK="1", REX_RUNE_NO_UPDATE_CHECK="1", REX_FRAME_STATS="1"))
        time.sleep(6)
        typer = None
        if cmd == "__typing__":
            # ~10 characters a second through the server, as a person typing; the shell echoes them.
            typer = subprocess.Popen(["sh", "-c", f"while :; do rex --autostart=false -S {endpoint} send -b {first} x; sleep 0.1; done"],
                                     env=base, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            procs.append(typer)
            cmd = None
        allout = cmd == "__allout__"
        if allout:
            for _, block in windows:
                rex("send", "-b", block, "while :; do seq 1 20; sleep 0.1; done\n")
            os.environ["BENCH_VISIT"] = "1"
            cmd = None
        real = cmd == "__real__"
        if real:
            cmd = "__mouse__"
        if cmd == "__mouse__":
            # The pointer wandering over the sidebar, toolbar and terminal, as a hand does.
            vptr = Path(__file__).resolve().parents[1] / "tools/vptr/target/release/vptr"
            keymap = work / "us.xkb"; keymap.write_text(call(["xkbcli", "compile-keymap", "--layout", "us"]))
            drv = subprocess.Popen([str(vptr), "1720" if big else "1400", "1400" if big else "900", str(keymap)], env=env, stdin=subprocess.PIPE,
                                   stdout=subprocess.PIPE, text=True)
            procs.append(drv); assert drv.stdout.readline().strip() == "ready"
            def wander():
                import math, threading
                def go():
                    t = 0
                    while drv.poll() is None:
                        x = 700 + 650 * math.sin(t / 37); y = 450 + 420 * math.sin(t / 23)
                        try: drv.stdin.write(f"move {int(x)} {int(y)}\n"); drv.stdin.flush()
                        except (BrokenPipeError, ValueError): return
                        t += 1; time.sleep(1 / 60)
                threading.Thread(target=go, daemon=True).start()
            wander()
            cmd = "while :; do seq 1 20; sleep 0.1; done" if real else None
        if cmd:
            rex("send", "-b", first, cmd + "\n")
        time.sleep(4)
        pid = app_p.pid
        def ticks(path): return sum(int(x) for x in Path(path).read_text().rsplit(")", 1)[1].split()[11:13])
        visited_threads = None
        if os.environ.get("BENCH_VISIT"):
            # Visit every tab, so each pane's worker starts, as a working day does; then count. (The
            # server's session.focus_window doesn't move a desktop client, which pins its own tab.)
            vptr = Path(__file__).resolve().parents[1] / "tools/vptr/target/release/vptr"
            keymap = work / "us.xkb"; keymap.write_text(call(["xkbcli", "compile-keymap", "--layout", "us"]))
            drv = subprocess.Popen([str(vptr), "1400", "900", str(keymap)], env=env, stdin=subprocess.PIPE,
                                   stdout=subprocess.PIPE, text=True)
            procs.append(drv); assert drv.stdout.readline().strip() == "ready"
            # Next tab (Ctrl+PageDown) once per tab, from the first: every layout has the binding,
            # where sidebar rows move between versions. Click the terminal first for focus.
            drv.stdin.write("move 700 500\ndown 272\nup 272\n"); drv.stdin.flush(); time.sleep(0.5)
            for _ in range(len(windows) + 1):
                drv.stdin.write("kdown 29\nmods 4\nkdown 109\nkup 109\nkup 29\nmods 0\n"); drv.stdin.flush()
                time.sleep(0.6)
            time.sleep(2)
            visited_threads = len(os.listdir(f"/proc/{pid}/task"))
            call(["grim", "-o", "HEADLESS-1", work / "visited.png"], env)
            # Each visited pane still draws its output: type into the first, read the screen.
            time.sleep(1)
            a = hashlib.sha256((work / "visited.png").read_bytes()).hexdigest()
            # Every pane's output must still reach the screen once its tab shows: send to all. Stop
            # a printing loop first; `seq` scrolled by a full screen looks the same as before.
            for _, block in windows:
                rex("send", "-b", block, "\x03")
            time.sleep(0.3)
            for _, block in windows:
                rex("send", "-b", block, "clear; echo visited-ok\n")
            time.sleep(1.5)
            call(["grim", "-o", "HEADLESS-1", work / "after.png"], env)
            assert hashlib.sha256((work / "after.png").read_bytes()).hexdigest() != a, "a visited pane didn't draw its output"
            if allout:
                for _, block in windows:
                    rex("send", "-b", block, "while :; do seq 1 20; sleep 0.1; done\n")
                time.sleep(3)
        def drawn():
            # The window's own count of frames that reached the screen (FrameNotes), read once.
            # Rex's Rune counts presented frames in `FrameNotes` (`frame_notes.counts[0]`, read in
            # gdb at the host's drain). Older layouts kept them on the window's `shared`, newer on
            # `shared.core`; a build without them reports `REX_FRAME_STATS` (frames built).
            nm = subprocess.check_output(["nm", f"/proc/{pid}/exe"], text=True, stderr=subprocess.DEVNULL).splitlines()
            sym = next((l.split()[-1] for l in nm if "4rune6window9lifecycle" in l and "4Host" in l and "E5drain" in l), None)
            if sym is None:
                return None  # a build without the frame counters: frames/s falls back to frame-stats
            out = subprocess.run(["sudo", "-n", "gdb", "-nx", "-batch", "-p", str(pid), "-ex", "set pagination off",
                "-ex", f"break {sym}", "-ex", "continue", "-ex", "frame 1",
                "-ex", "p (*self).shared.ptr.pointer.data.frame_notes.counts[0].v.value", "-ex", "detach"],
                capture_output=True, text=True, timeout=60).stdout
            m = re.search(r"^\$1 = .*\((\d+)\)", out, re.M)
            return int(m.group(1)) if m else None
        f0 = drawn()
        if os.environ.get("BENCH_PERF"):
            # A CPU profile of the whole process over the window (perf, call graphs).
            subprocess.run(["sudo", "-n", "perf", "record", "-F", "999", "-g", "--call-graph", "dwarf,16384",
                            "-p", str(pid), "-o", str(work / "perf.data"), "--", "sleep", os.environ["BENCH_PERF"]],
                           capture_output=True, timeout=120)
        if os.environ.get("BENCH_SAMPLE"):
            # Where the UI thread's time goes: stack samples, written to samples.txt.
            with (work / "samples.txt").open("w") as f:
                for _ in range(int(os.environ["BENCH_SAMPLE"])):
                    r = subprocess.run(["sudo", "-n", "gdb", "-nx", "-batch", "-p", str(pid), "-ex", "set pagination off",
                                        "-ex", "thread 1", "-ex", "bt 60", "-ex", "detach"], capture_output=True, text=True, timeout=30)
                    f.write("=== sample\n" + "\n".join(l for l in r.stdout.splitlines() if l.startswith("#")) + "\n")
        def host_ticks():
            return sum(ticks(f"/proc/{pid}/task/{t}/stat") for t in os.listdir(f"/proc/{pid}/task")
                       if Path(f"/proc/{pid}/task/{t}/comm").read_text().strip() == "rex-host")
        h0 = host_ticks()
        p0, u0, t0 = ticks(f"/proc/{pid}/stat"), ticks(f"/proc/{pid}/task/{pid}/stat"), time.monotonic()
        log = work / "app.log"; mark = log.stat().st_size
        time.sleep(window)
        p1, u1, t1 = ticks(f"/proc/{pid}/stat"), ticks(f"/proc/{pid}/task/{pid}/stat"), time.monotonic()
        h1 = host_ticks()
        f1 = drawn()
        (work / "probe.txt").write_text(f"frames {f0} -> {f1}\n")
        if cmd:
            screen = rex("block", "call", "format", '{"format":"text","trim":true,"max_bytes":4000}', "-b", first)
            (work / "screen.txt").write_text(screen)
            call(["grim", "-o", "HEADLESS-1", work / "shot.png"], env)
            assert "parse error" not in screen and screen.count("\\n1") + screen.count("\n1") > 0 or any(ch.isdigit() for ch in screen[-120:]), \
                f"the output command did not reach the pane: {screen[-300:]}"
        dt = t1 - t0
        rss = int(re.search(r"VmRSS:\s+(\d+)", Path(f"/proc/{pid}/status").read_text()).group(1)) / 1024
        threads = visited_threads or len(os.listdir(f"/proc/{pid}/task"))
        stats = log.read_bytes()[mark:].decode(errors="replace")
        lines = re.findall(r"frame-stats n=(\d+) p50=([\d.]+)ms p95=([\d.]+)ms", stats)
        frames = (f1 - f0) if f0 is not None and f1 is not None else sum(int(n) for n, _, _ in lines)
        p50 = f"{max(float(x) for _, x, _ in lines):.2f}ms" if lines else "-"
        p95 = f"{max(float(x) for _, _, x in lines):.2f}ms" if lines else "-"
        return {"cpu": (p1 - p0) / dt, "ui": (u1 - u0) / dt, "host": (h1 - h0) / dt, "rss": rss, "threads": threads,
                "fps": frames / dt, "p50": p50, "p95": p95}
    finally:
        for p in reversed(procs): p.terminate()
        for p in procs:
            try: p.wait(5)
            except subprocess.TimeoutExpired: p.kill()

main()
