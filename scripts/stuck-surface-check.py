#!/usr/bin/env python3
"""Window recovery checks on a private server and headless labwc. With STUCK=<secs> and a debug
rex-linux: the window surface stops giving drawables (RUNE_TEST_STUCK_SURFACE) and the screen must
update again. Without STUCK: a monitor-sleep check on a private headless labwc: turn the output off for OFF seconds, back on,
then type into the pane via the server and check the screen changes. Usage: sleep-check.py <app> <new dir> [OFF]"""
import hashlib, json, os, subprocess, sys, time
from pathlib import Path

def main():
    app, work = Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve()
    off = float(sys.argv[3]) if len(sys.argv) > 3 else 30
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
        p = subprocess.Popen(list(map(str, a)), env=env or base, stdout=(work/f"{name}.log").open("w"),
                             stderr=subprocess.STDOUT, stdin=subprocess.DEVNULL); procs.append(p); return p
    def wait(pred, what, secs=20):
        end = time.monotonic() + secs
        while not pred():
            assert time.monotonic() < end, f"{what} did not happen"
            time.sleep(.2)
    rex = lambda *a: call(["rex", "--autostart=false", "-S", endpoint, *a])
    def probe(pid, tag):
        sym = next(l.split()[-1] for l in subprocess.check_output(["nm", f"/proc/{pid}/exe"], text=True).splitlines()
                   if "4rune6window9lifecycle" in l and "4Host" in l and "E5drain" in l)
        out = subprocess.run(["sudo", "-n", "gdb", "-nx", "-batch", "-p", str(pid), "-ex", "set pagination off",
            "-ex", "set print thread-events off", "-ex", f"break {sym}", "-ex", "continue", "-ex", "frame 1",
            "-ex", "p (*self).shared.ptr.pointer.data.frame_notes.counts[0].v.value",
            "-ex", "p (*self).shared.ptr.pointer.data.frame_notes.counts[2].v.value",
            "-ex", "p (*self).win.0.redraw.value.value", "-ex", "p (*self).life", "-ex", "p (*self).rt.dirty",
            "-ex", "p (*self).win.0.backoff.at", "-ex", "detach"], capture_output=True, text=True, timeout=60).stdout
        import re
        vals = [re.sub(r".*\((\d+)\).*", r"\1", l.split(" = ", 1)[1]) for l in out.splitlines() if re.match(r"^\$\d+ = ", l)]
        short = [v.split("::")[-1][:40] for v in vals]
        print(f"  [{tag}] drawn={short[0] if short else '?'} no-drawable={short[1] if len(short)>1 else '?'} "
              f"redraw={short[2] if len(short)>2 else '?'} life={short[3] if len(short)>3 else '?'} "
              f"dirty={short[4] if len(short)>4 else '?'} backoff={short[5] if len(short)>5 else '?'}")
    try:
        home = work/"home"; home.mkdir()
        for rc in (".bashrc", ".zshrc"): (home / rc).write_text("PS1='$ '\n")
        spawn(["rex", "server", "run", "--listen", endpoint, "--restore=false", "--state-dir", work/"server"],
              "server", dict(base, HOME=str(home), SHELL="/bin/bash", ZDOTDIR=str(home)))
        wait(lambda: (work/"rex.sock").exists(), "server")
        sid = json.loads(rex("api", "call", "session.create", json.dumps({"label": "sleep", "initial_windows": [
            {"window_label": "A", "layout": {"block": {"flavor": "com.superlogical.terminal.shell"}}}]})))["session_id"]
        block = next(w for l in rex("session", "inspect", sid).splitlines() if l.startswith("window:")
                     for w in l.split() if w.startswith("block:"))
        comp = work/"labwc"; comp.mkdir()
        (comp/"rc.xml").write_text('<labwc_config><core><decoration>client</decoration></core></labwc_config>')
        marker = work/"wd"
        spawn(["labwc", "-C", comp, "-s", f"sh -c 'echo $WAYLAND_DISPLAY > {marker}'"], "labwc",
              dict(base, WLR_BACKENDS="headless", WLR_RENDERER="vulkan", WLR_HEADLESS_OUTPUTS="1"))
        wait(lambda: marker.exists() and marker.read_text().strip(), "compositor")
        env = dict(base, WAYLAND_DISPLAY=marker.read_text().strip())
        call(["wlr-randr", "--output", "HEADLESS-1", "--custom-mode", "1000x700@60"], env)
        cfg = work/"ws.json"
        cfg.write_text(json.dumps({"hosts": [{"label": "L", "endpoint": endpoint}], "last_host": endpoint, "sessions": {endpoint: sid}}))
        stub = work/"bin"; stub.mkdir(); (stub/"tailscale").write_text("#!/bin/sh\nexit 1\n"); (stub/"tailscale").chmod(0o755)
        app_p = spawn([app, "--endpoint", endpoint, "--session", sid, "--config", cfg, "--window-size", "1000x700"], "app",
                      dict(env, PATH=f"{stub}:{env['PATH']}", REX_LINUX_NO_UPDATE_CHECK="1", REX_TRACE_PIPE="1",
                      **({"RUNE_TEST_STUCK_SURFACE": os.environ["STUCK"]} if os.environ.get("STUCK") else {}),
                      **({"RUNE_TEST_ASLEEP": os.environ["ASLEEP"]} if os.environ.get("ASLEEP") else {}),
                      **({"WINIT_TEST_DROP_FRAME_CALLBACKS": os.environ["UNSHOWN"]} if os.environ.get("UNSHOWN") else {}),
                      **({"RUNE_PRESENT_MODE": os.environ["RUNE_PRESENT_MODE"]} if os.environ.get("RUNE_PRESENT_MODE") else {}),
                      **({"REX_TEST_QUIET_SECS": "5"} if os.environ.get("QUIET") else {})))
        launched = time.monotonic()
        time.sleep(4)
        def shot(tag):
            p = work/f"{tag}.png"; call(["grim", "-o", "HEADLESS-1", p], env); return hashlib.sha256(p.read_bytes()).hexdigest()[:12]
        def typed(token):
            before = shot(f"pre-{token}")
            rex("send", "-b", block, f"echo {token}\n")
            end = time.monotonic() + 8
            while time.monotonic() < end:
                time.sleep(.5)
                if shot(f"post-{token}") != before: return True
            return False
        assert typed("awake1"), "the pane did not update even before sleep"
        print("before sleep: screen updates: ok")
        if os.environ.get("QUIET"):
            # An idle pane on screen with a short quiet limit (REX_TEST_QUIET_SECS): the real
            # server answers the pings, so the pane is never resumed, and still updates.
            time.sleep(float(os.environ["QUIET"]))
            log = (work/"app.log").read_text()
            resyncs = log.count(" resync ")
            ok = typed("after-quiet")
            print(f"idle {os.environ['QUIET']}s with a 5 s quiet limit: resyncs={resyncs}; screen updates after: {'ok' if ok else 'FROZEN'}")
            print("PASS" if ok and resyncs == 0 else "FAIL")
            return
        if os.environ.get("UNSHOWN"):
            # The compositor stops answering frame callbacks for UNSHOWN seconds from start+FROM
            # (WINIT_TEST_DROP_FRAME_CALLBACKS, debug builds): frames present and nothing shows.
            # The window must replace its surface once, and draw once callbacks come back.
            frm, length = map(float, os.environ["UNSHOWN"].split(","))
            time.sleep(max(0, frm + 1 - (time.monotonic() - launched)))
            during = typed("during")
            print("while callbacks are dropped, screen updates:", "ok" if during else "FROZEN")
            # Callbacks still dropped, the replacement spent: the process must be near idle.
            time.sleep(4)
            def ticks(): return sum(int(x) for x in Path(f"/proc/{app_p.pid}/stat").read_text().rsplit(")", 1)[1].split()[11:13])
            t0 = ticks(); time.sleep(5); spin = (ticks() - t0) / 5
            print(f"CPU while callbacks stay dropped: {spin:.0f}% of a core")
            spinning = spin > 30
            time.sleep(max(0, frm + length + 2 - (time.monotonic() - launched)))
            log = (work/"app.log").read_text()
            unshown = log.count("went unshown")
            # The loop must not spin while callbacks stay unanswered past a replacement: measure
            # the process's CPU over a few seconds with callbacks still dropped (UNSHOWN long).
            ok = typed("after")
            print(f"callbacks dropped {length:.0f}s: unshown-replacements={unshown} gpu-errors={log.count('GPU error went uncaptured')}")
            print("after callbacks come back, screen updates:", "ok" if ok else "FROZEN")
            good = ok and 1 <= unshown <= 1 + int(length // 60) and not spinning
            print("PASS" if good else "FAIL")
            return
        if os.environ.get("ASLEEP"):
            # A display asleep for ASLEEP seconds: every surface gives no drawable. The window
            # must not replace its surface in a loop, must raise no GPU errors, and must draw
            # again once the display is back.
            asleep = float(os.environ["ASLEEP"])
            time.sleep(max(0, float(os.environ["STUCK"]) + asleep + 2 - (time.monotonic() - launched)))
            log = (work/"app.log").read_text()
            replaced = log.count("replacing the window"); errors = log.count("GPU error went uncaptured")
            if "making both again" in log: print("note: a surface-only replacement fell back to a new device")
            print(f"asleep {asleep:.0f}s: replacements={replaced} gpu-errors={errors}")
            ok = typed("woke")
            print("after the display is back, screen updates:", "ok" if ok else "FROZEN")
            good = ok and replaced <= 1 + int(asleep // 60) and errors == 0
            print("PASS" if good else "FAIL")
            return
        if os.environ.get("STUCK"):
            time.sleep(max(0, float(os.environ["STUCK"]) + 1 - (time.monotonic() - launched)))
            print("surface now stuck (test switch)")
            ok = typed("stuck1")
            print("while stuck, screen updates:", "ok" if ok else "FROZEN")
            time.sleep(4)
            ok = typed("stuck2")
            print("after the replacement window, screen updates:", "ok" if ok else "FROZEN")
            sym = next(l.split()[-1] for l in subprocess.check_output(["nm", f"/proc/{app_p.pid}/exe"], text=True).splitlines()
                       if "4rune6window9lifecycle" in l and "4Host" in l and "E5drain" in l)
            out = subprocess.run(["sudo", "-n", "gdb", "-nx", "-batch", "-p", str(app_p.pid), "-ex", "set pagination off",
                "-ex", f"break {sym}", "-ex", "continue", "-ex", "frame 1",
                "-ex", "p (*self).shared.ptr.pointer.data.frame_notes.counts", "-ex", "detach"],
                capture_output=True, text=True, timeout=60)
            (work/"counts.txt").write_text(out.stdout + out.stderr)
            out = out.stdout
            import re
            line = next((l for l in out.splitlines() if l.startswith("$1")), "")
            print("frame counts [drawn, covered, no-drawable, stale-cleared, callback-reset, surface-replaced]:",
                  re.findall(r"\((\d+)\)", line))
            print("PASS" if ok else "FAIL")
            return
        if os.environ.get("PROBE"): probe(app_p.pid, "before off")
        call(["wlr-randr", "--output", "HEADLESS-1", "--off"], env)
        print(f"output off for {off}s"); time.sleep(off / 2)
        rex("send", "-b", block, "echo while-asleep\n"); time.sleep(off / 2)
        if os.environ.get("PROBE"): probe(app_p.pid, "end of off")
        call(["wlr-randr", "--output", "HEADLESS-1", "--on"], env)
        time.sleep(2)
        if os.environ.get("PROBE"): probe(app_p.pid, "2s after on")
        ok = typed("awake2")
        if os.environ.get("PROBE"): probe(app_p.pid, "after typing")
        wchan = Path(f"/proc/{app_p.pid}/wchan").read_text()
        stalls = list((work / "XDG_STATE_HOME" / "rex-linux" / "stalls").glob("*.txt")) if (work / "XDG_STATE_HOME" / "rex-linux" / "stalls").exists() else []
        print(f"stall reports: {len(stalls)}")
        if stalls: ok = False
        if not ok and os.environ.get("GDB_STATE"):
            sym = next(l.split()[2] for l in subprocess.check_output(["nm", f"/proc/{app_p.pid}/exe"], text=True).splitlines()
                       if l.split()[-1:] and "4rune6window9lifecycle" in l.split()[-1] and "4Host" in l.split()[-1] and "E5drain" in l.split()[-1])
            out = subprocess.run(["sudo", "-n", "gdb", "-nx", "-batch", "-p", str(app_p.pid), "-ex", "set pagination off",
                "-ex", "set print thread-events off", "-ex", "set print pretty off", "-ex", f"break {sym}", "-ex", "continue",
                "-ex", "frame 1", "-ex", "p (*self).life", "-ex", "p (*self).idle", "-ex", "p (*self).win.0.redraw",
                "-ex", "p (*self).win.0.backoff", "-ex", "p (*self).win.0.surface_ok", "-ex", "p (*self).win.0.timer_frame",
                "-ex", "p (*self).rt.dirty", "-ex", "p (*self).rt.window_resting", "-ex", "p (*self).shared.ptr.pointer.data.frame_notes",
                "-ex", "thread apply 1 bt 25", "-ex", "detach"], capture_output=True, text=True, timeout=120)
            (work/"state.txt").write_text(out.stdout + out.stderr)
            print("state written to", work/"state.txt")
        print("after wake: screen updates:", "ok" if ok else "FROZEN", "| ui wchan:", wchan)
        print("PASS" if ok else "FAIL")
    finally:
        for p in reversed(procs): p.terminate()
        for p in procs:
            try: p.wait(5)
            except subprocess.TimeoutExpired: p.kill()
main()
