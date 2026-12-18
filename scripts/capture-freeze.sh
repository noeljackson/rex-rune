#!/usr/bin/env bash
# Capture why a frozen rex-linux is not drawing, without touching it. Read-only.
#
#   scripts/capture-freeze.sh            # the first rex-linux process
#   scripts/capture-freeze.sh <pid>
#   scripts/capture-freeze.sh --trace    # also print the REX_TRACE_PIPE log, if one was kept
#
# Writes capture-<pid>-<timestamp>.txt beside this script's --out dir (default: the current
# directory) and prints a summary. Needs gdb (sudo -n if not root) and, for the pipeline
# summary, a client started with REX_TRACE_PIPE=1 (see "Freezes" in the README).
#
# What it reads, in order:
#   1. which binary is running (the installed one or a replaced file: a stale build is the
#      first thing to rule out), the UI thread's CPU and wait channel over 2 s, Wayland traffic,
#      and whether the window is on a visible workspace;
#   2. Rune's decision state, read once inside Host::drain: whether the window says it is
#      covered, whether a frame is owed, what the last paint did, and the frame counters
#      (drawn / skipped / missed / stale suspensions cleared / callbacks reset);
#   3. if the loop is fully asleep and the breakpoint never hits, the event loop's stack: its
#      wait timeout says how long it meant to sleep.
#
# The Host::drain symbol changes with every build (it carries the crate disambiguator), so it
# is read from the running process's own binary. awk never exits early and `pgrep` is never
# piped to `head`: under pipefail either would kill this script with SIGPIPE before it printed.
set -euo pipefail

trace=0
if [[ "${1:-}" == "--trace" ]]; then trace=1; shift; fi
pid="${1:-}"
if [[ -z "$pid" ]]; then
  pids="$(pgrep -x rex-linux | sort -n | sed -n '1p')" || true
  [[ -n "$pids" ]] || { echo "no rex-linux process" >&2; exit 1; }
  pid="$pids"
fi
kill -0 "$pid" 2>/dev/null || { echo "pid $pid is not running" >&2; exit 1; }

out_dir="${CAPTURE_OUT:-.}"
mkdir -p "$out_dir"
out="$out_dir/capture-$pid-$(date +%Y%m%d-%H%M%S).txt"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

# Rust v0 mangled name of Host<Workspace>::drain in the process's own binary.
drain_symbol() {
  nm "/proc/$pid/exe" 2>/dev/null | awk '
    $3 ~ /^_RNv/ && $3 ~ /4rune6window9lifecycle/ && $3 ~ /4Host/ && $3 ~ /E5drain/ { if (!found) { print $3; found = 1 } }'
  return 0
}
SYMBOL="$(drain_symbol)"
[[ -n "$SYMBOL" ]] || { echo "Host::drain not found in /proc/$pid/exe (stripped?)" >&2; exit 1; }

cat > "$tmp/drain.gdb" <<GDB
set pagination off
set print pretty off
set print elements 4
set print thread-events off
set print frame-arguments none
set backtrace limit 8
break $SYMBOL
continue
frame 1
set \$s = (*self).shared.ptr.pointer.data
set \$r = \$s.requests.data.value
echo \\n=== where ===\\n
thread
bt 3
echo \\n=== life / idle ===\\n
echo "\\n@@life\\n"
p (*self).life
echo "\\n@@idle\\n"
p (*self).idle
echo "\\n@@started\\n"
p (*self).started
echo \\n=== win (timer_frame, backoff, presented, redraw) ===\\n
echo "\\n@@win\\n"
p (*self).win
echo \\n=== runtime: what keeps it from resting ===\\n
echo "\\n@@window_resting\\n"
p (*self).rt.window_resting
echo "\\n@@dirty\\n"
p (*self).rt.dirty
echo "\\n@@relayout\\n"
p (*self).rt.relayout
echo "\\n@@queue_len\\n"
p (*self).rt.queue.0.len
echo "\\n@@window_frame\\n"
p (*self).rt.window_frame
echo "\\n@@pending_wakes\\n"
p (*self).rt.pending.wakes.len
echo "\\n@@instances_len\\n"
p (*self).rt.instances.len
echo \\n=== timers (app clock vs deadlines) ===\\n
echo "\\n@@clock\\n"
p (*self).rt.clock
echo "\\n@@wake_deadlines_len\\n"
p (*self).rt.wake_deadlines.len
echo "\\n@@wake_deadlines\\n"
p (*self).rt.wake_deadlines
echo "\\n@@loop_wake\\n"
p (*self).rt.loop_wake
echo "\\n@@timer_wake\\n"
p (*self).rt.timer_wake
echo \\n=== requests ===\\n
echo "\\n@@requests_woken\\n"
p \$r.woken
echo "\\n@@updates_len\\n"
p \$r.updates.len
echo "\\n@@requests_window\\n"
p \$r.window
echo "\\n@@requests_focus\\n"
p \$r.focus
echo "\\n@@requests_quit\\n"
p \$r.quit
echo "\\n@@shared_visible\\n"
p \$s.visible.v.value
echo "\\n@@shared_quitting\\n"
p \$s.quitting.v.value
echo \\n=== Workspace ===\\n
echo "\\n@@window_focused\\n"
p (*self).rt.state.window_focused
echo "\\n@@panel\\n"
p (*self).rt.state.panel
echo "\\n@@notices_len\\n"
p (*self).rt.state.notices.len
echo "\\n@@terminals\\n"
p (*self).rt.state.terminals
echo "\\n@@reveal_tab_again\\n"
p (*self).rt.state.reveal_tab_again
echo "\\n@@last_tab\\n"
p (*self).rt.state.last_tab
echo "\\n@@drag\\n"
p (*self).rt.state.drag
echo "\\n@@viewport\\n"
p (*self).rt.state.viewport
echo "\\n@@area\\n"
p (*self).rt.state.area
echo "\\n@@hosts_len\\n"
p (*self).rt.state.hosts.len
echo \\n=== frame counters (drawn, skipped-covered, missed, stale-cleared, callback-reset) ===\\n
echo "\\n@@frame_counts\\n"
p \$s.frame_notes.counts
detach
GDB

gdb_cmd=(gdb)
if [[ $EUID -ne 0 ]] && sudo -n true 2>/dev/null; then gdb_cmd=(sudo -n gdb); fi
filter='^\[New LWP|auto-load|^of file|^\[Thread debugging|^Using host'

{
  echo "# $(date -Is) pid $pid elapsed=$(ps -o etimes= -p "$pid" | tr -d ' ')s"
  echo "# exe: $(readlink "/proc/$pid/exe")"
  echo "# sha256 $(sha256sum "/proc/$pid/exe" | cut -c1-16)   installed: $(sha256sum ~/.local/bin/rex-linux 2>/dev/null | cut -c1-16 || echo '?')   (differ = a replaced file is still running)"
  echo "# REX_TRACE_PIPE: $(tr '\0' '\n' < "/proc/$pid/environ" 2>/dev/null | grep '^REX_TRACE_PIPE=' || echo 'not set')   stderr: $(readlink "/proc/$pid/fd/2" 2>/dev/null)"
  a=$(awk '{print $14+$15}' "/proc/$pid/task/$pid/stat"); sleep 2
  b=$(awk '{print $14+$15}' "/proc/$pid/task/$pid/stat")
  echo "ui_ticks_2s=$((b-a))   (0 = the UI thread is not running; ~200 = busy)"
  echo "ui_wchan: $(cat "/proc/$pid/task/$pid/wchan")"
  echo "wayland_2s: $(timeout 2 strace -p "$pid" -e trace=sendmsg,recvmsg -c 2>/dev/null | grep total | awk '{print $4" calls"}' || echo '?')"
  # The compositor's view is optional: without one (a headless session, no IPC) the capture
  # still has everything else, so nothing here may fail it.
  if compositor="$(python3 - "$pid" <<'PY' 2>/dev/null
import json, subprocess, sys
pid = int(sys.argv[1])
clients = json.loads(subprocess.check_output(["hyprctl", "-j", "clients"]))
mon = json.loads(subprocess.check_output(["hyprctl", "-j", "monitors"]))
shown = {m["activeWorkspace"]["id"]: m["name"] for m in mon}
for c in clients:
    if c["pid"] != pid:
        continue
    ws = c["workspace"]["id"]
    where = f"VISIBLE on {shown[ws]}" if ws in shown else "NOT VISIBLE (hidden workspace)"
    print(f"window: ws {ws} -> {where} | title: {c['title'][:60]}")
PY
  )"; then
    echo "$compositor"
    active="$(hyprctl -j activewindow 2>/dev/null | python3 -c 'import json,sys; print(json.load(sys.stdin).get("class"))' 2>/dev/null || true)"
    echo "active: ${active:-?}"
  else
    echo "window: (no compositor IPC: which workspace the window is on is unknown)"
  fi
  echo
  echo "# gdb: breakpoint on Host::drain (runs on the next cross-thread wake), 90 s limit"
  set +e
  timeout 90 "${gdb_cmd[@]}" -p "$pid" -batch -x "$tmp/drain.gdb" 2>&1 | grep -v -E "$filter"
  rc=${PIPESTATUS[0]}
  set -e
  if [[ $rc -ne 0 ]]; then
    echo "# (drain never ran in 90 s: the loop is asleep. Reading the event-loop wait instead.)"
    set +e
    timeout 60 "${gdb_cmd[@]}" -p "$pid" -batch \
      -ex 'set pagination off' -ex 'set print thread-events off' -ex 'set backtrace limit 20' \
      -ex 'thread 1' -ex 'bt 9' -ex 'frame 7' -ex 'info locals' -ex detach 2>&1 | grep -v -E "$filter"
    set -e
  fi
} > "$out"

python3 - "$out" <<'PY'
import re, sys
text = open(sys.argv[1]).read()
# Values are read by the @@label the gdb script prints before each, so adding a field to the
# script cannot shift the summary.
def val(label):
    """The value after @@label: gdb may print the marker's newline and the `$N = ` on separate
    lines, and sometimes a stray quote, so scan forward to the first `$N = ` after the marker
    and take everything up to the next marker (or the end)."""
    m = re.search(r"@%s\b[\s\S]*?\$\d+ = " % re.escape(label), text)
    if not m:
        return "?"
    rest = text[m.end():]
    end = re.search(r"\n@@|\n\[Inferior", rest)
    v = rest[: end.start()] if end else rest
    # A section header (=== ... ===) may sit between the value and the next marker.
    v = re.split(r"\n===", v)[0]
    return v.strip().strip('"').strip()
def flag(label):
    v = val(label)
    if v in ("true", "false"): return v
    if "::None" in v: return "None"
    if "::Some" in v: return "Some(..)"
    return re.sub(r"\s+", " ", v)[:64]
def num(label):
    v = val(label)
    return v if re.fullmatch(r"-?\d+(\.\d+)?", v) else re.sub(r"\s+", " ", v)[:50]
def short(label, n=70):
    return re.sub(r"\s+", " ", val(label))[:n]
def win(field):
    m = re.search(rf"\b{field}: ([^,}}]+)", val("win"))
    return m.group(1).strip()[:60] if m else "?"
print()
for line in text.splitlines():
    if line.startswith(("# ", "ui_", "wayland_", "window:", "active:")):
        print(line)
got = len(re.findall(r"^@@", text, re.M))
print(f"\ngdb values read: {got} of 34 expected" + ("" if got >= 34 else "   <-- short; later rows unreliable"))
life = val("life")
m = re.search(r"Life::(\w+)", life); sight = re.search(r"Sight::(\w+)", life)
print(f"  {'life':<30}: {m.group(1) if m else '?'}" + (f" / {sight.group(1)}" if sight else ""))
for lab, kind in (("idle", flag), ("dirty  (true = a frame is owed)", flag), ("relayout", flag), ("queue.len (pending input)", num),
                  ("window_frame", flag), ("pending.wakes.len", num), ("instances.len", num), ("clock", num),
                  ("wake_deadlines.len", num), ("loop_wake", flag), ("timer_wake", flag), ("requests.woken", flag),
                  ("requests.updates.len", num), ("requests.window", flag), ("window_focused", flag), ("panel", flag),
                  ("notices.len", num), ("hosts.len", num)):
    key = {"dirty  (true = a frame is owed)": "dirty", "queue.len (pending input)": "queue_len", "pending.wakes.len": "pending_wakes",
           "instances.len": "instances_len", "wake_deadlines.len": "wake_deadlines_len", "requests.woken": "requests_woken",
           "requests.updates.len": "updates_len", "requests.window": "requests_window", "notices.len": "notices_len", "hosts.len": "hosts_len"}.get(lab, lab)
    print(f"  {lab:<30}: {kind(key)}")
m = re.search(r"items: (\d+)", val("terminals")); print(f"  {'terminals (entries)':<30}: {m.group(1) if m else '?'}")
print("\n  window layer:")
for k, f in (("surface_ok", "surface_ok"), ("backoff.at", "at"), ("timer_frame.owed", "owed"), ("timer_frame.quiet", "quiet")):
    print(f"    {k:<18}: {win(f)}")
m = re.search(r"Redraw::(\w+)", val("win")); print(f"    {'redraw':<18}: {m.group(1) if m else '?'}")
c = re.search(r"\[(\d+), (\d+), (\d+), (\d+), (\d+)\]", val("frame_counts"))
if c and c.group(0) != "[0, 0, 0, 0, 0]":
    names = ["drawn", "skipped (covered)", "no drawable", "stale suspensions cleared", "callbacks reset"]
    print("\n  frame counters:")
    for n, v in zip(names, c.groups()): print(f"    {n:<26}: {v}")
print("\nHow to read it:")
print("  Covered + dirty=true + redraw Idle   : the window says it is covered and holds a frame;")
print("                                        if it is VISIBLE above, the cover is stale.")
print("  Seen + dirty=true + redraw Wants     : a frame is wanted and never requested.")
print("  redraw Asked for a long time         : winit is withholding the redraw behind a frame")
print("                                        callback; 'callbacks reset' says if it was cleared.")
print("  ui_ticks_2s=0 and wchan do_epoll_wait: the loop is asleep with nothing to wake it;")
print("                                        the event-loop wait (if printed) says for how long.")
PY
echo
echo "saved: $out"

if [[ $trace == 1 ]]; then
  log="$(readlink "/proc/$pid/fd/2" 2>/dev/null || true)"
  if [[ -f "$log" && "$log" != "/dev/null" ]]; then
    echo; echo "=== REX_TRACE_PIPE log: $log ==="
    echo "last 20 pipeline events (frame = worker stored a frame; refresh = the UI copied it):"
    grep 'rex-pipe' "$log" | tail -20 | cut -c1-110
  else
    echo; echo "no REX_TRACE_PIPE log (stderr is $log). Start the client with REX_TRACE_PIPE=1 to keep one."
  fi
fi
