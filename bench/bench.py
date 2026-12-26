#!/usr/bin/env python3
"""Run the benchmarks and keep every raw sample. Python 3.14+, standard library only.

  python3 bench/install.py TOOLS_DIR
  python3 bench/bench.py cli  --tools TOOLS_DIR
  python3 bench/bench.py tray --tools TOOLS_DIR
  python3 bench/gate.py CLI_RESULTS_DIR TRAY_RESULTS_DIR --os macos

bench/README.md says how to prepare the machine. --keepwake and --tray measure another binary,
and the gate refuses such a run.

Every tool runs in the same mode (keep the system awake, let the display sleep) and runs are
interleaved. Memory, wakeups and context switches are summed over each process tree. Wakeups are
top's IDLEW on macOS and voluntary context switches on Linux. Windows has only context switches.
BENCH_TMPDIR moves the temporary home folder. Keep it short: it holds a Unix socket.
"""
import argparse
import concurrent.futures
import contextlib
import ctypes
import datetime
import json
import os
import platform
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

import gate
import install
from install import EXE, OS, sha256

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
BINARIES = ("keepwake", "keepwake-tray")
SETTLE_S = 5
RELEASE_LIMIT_S, EXIT_LIMIT_S = 3, 0.5
PROBE_LIMIT_S = 60
LOAD_SAMPLE_S, QUIET_WAIT_S = 60, 600
# Where the Linux programs keep their state, and the lock file of the tray app.
STATE_PARENT, TRAY_LOCK = "/var/tmp", "tray.lock"
NOT_RUNNING = 3  # the exit code of `keepwake status` with no session
# Every session is asked to last this long, far past the end of a run.
SESSION_S, SESSION = "3600", "1h"
BAD_INPUTS = ("-5m", "30M", "1h1h", "1.5h", "30", "0m", "99999999999999999999h", "1h\x1b[2J", "\uff15m")
STARTED = []
STOP_SIGNALS = [getattr(signal, n) for n in ("SIGINT", "SIGTERM", "SIGHUP", "SIGBREAK") if hasattr(signal, n)]
# From winnt.h.
JOB_OBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE = 9, 0x2000
PROCESS_TERMINATE, PROCESS_QUERY_LIMITED_INFORMATION = 0x1, 0x1000
SYNCHRONIZE = 0x00100000
# From winerror.h.
ERROR_INVALID_PARAMETER = 87
# From winbase.h.
WAIT_OBJECT_0 = 0

# What `probe held` answers, a bit mask. The same bits as in probe.c. Windows has only bit 1.
SYSTEM_SLEEP, MAC_OTHER = 1, 2
LOGIND_SLEEP, LOGIND_IDLE, DESKTOP = 1, 2, 4
ORPHAN_LOCK = 8  # a logind lock whose process is dead. It is never a tool's own block.
# The blocks that a tool's mode needs before its clock stops. 0 means any one block, which times a
# rival at its first call.
DEFAULT_NEED = {"macos": SYSTEM_SLEEP, "linux": 0, "windows": 0}
NEED = {"macos": {"keepwake": SYSTEM_SLEEP},
        "linux": {"keepwake": LOGIND_SLEEP | DESKTOP, "systemd-inhibit": LOGIND_SLEEP | LOGIND_IDLE},
        "windows": {"keepwake": 0}}
REAL_SETTINGS = {
    "keepingyouawake": "KeepingYouAwake reads your real macOS preferences, not the temporary home folder.",
    "powertoys-awake": "In a tray run, PowerToys Awake reads your real PowerToys settings, and creates them if "
                       "there are none.",
}


class Failed(Exception):
    pass


# What a failed measurement can raise. It becomes an error row, not the end of the run.
MEASURE_ERRORS = (Failed, OSError, KeyError, ValueError, TypeError, subprocess.SubprocessError)


class Out:
    def __init__(self, folder):
        folder.mkdir(parents=True)
        self.folder = folder
        self.file = open(folder / "samples.tsv", "w", encoding="utf-8")

    def row(self, metric, tool, value):
        value = str(value).replace("\t", " ").replace("\r", " ").replace("\n", " ")
        self.file.write(f"{metric}\t{tool}\t{value}\n")
        self.file.flush()

    def meta(self, key, value):
        self.row("meta", key, value)

    def error(self, tool, metric, why):
        for name in [metric] if isinstance(metric, str) else metric:
            self.row("error", tool, f"{name}: {why}")
            print(f"error: {tool} {name}: {why}", file=sys.stderr)


def isolated_env(home):
    """The tools under test get an empty home, so no real settings file is touched. On Linux the session of
    this user stays visible, so `main` refuses to run beside one."""
    env = dict(os.environ)
    if OS == "linux":
        runtime = env.get("XDG_RUNTIME_DIR", f"/run/user/{os.getuid()}")
        env.setdefault("DBUS_SESSION_BUS_ADDRESS", f"unix:path={runtime}/bus")
        env.setdefault("XAUTHORITY", str(Path.home() / ".Xauthority"))
        if "WAYLAND_DISPLAY" in env:
            env["WAYLAND_DISPLAY"] = os.path.join(runtime, env["WAYLAND_DISPLAY"])
    for name, sub in (("HOME", "."), ("XDG_CONFIG_HOME", ".config"), ("XDG_RUNTIME_DIR", "run"),
                      ("APPDATA", "AppData/Roaming"), ("LOCALAPPDATA", "AppData/Local")):
        (home / sub).mkdir(parents=True, exist_ok=True, mode=0o700)
        env[name] = str(home / sub)
    (home / "Library/Application Support").mkdir(parents=True, exist_ok=True)
    return env


def powershell(script):
    out = subprocess.run(["powershell", "-NoProfile", "-Command", f"ConvertTo-Json -Compress -InputObject @({script})"],
                         capture_output=True, text=True, check=True).stdout
    return json.loads(out or "[]")


def processes():
    """(pid, parent pid) of every process."""
    if OS == "windows":
        return [(p["ProcessId"], p["ParentProcessId"])
                for p in powershell("Get-CimInstance Win32_Process | Select-Object ProcessId,ParentProcessId")]
    out = subprocess.run(["ps", "-A", "-o", "pid=,ppid="], capture_output=True, text=True, check=True).stdout
    return [tuple(map(int, line.split())) for line in out.splitlines()]


def tree(root):
    table, found = processes(), [root]
    for pid in found:
        found += [child for child, parent in table if parent == pid and child not in found]
    return found


def blocks(mask, need):
    held = mask & ~ORPHAN_LOCK
    return held != 0 and held & need == need


def new_group():
    return {"creationflags": subprocess.CREATE_NEW_PROCESS_GROUP} if OS == "windows" else {"start_new_session": True}


@contextlib.contextmanager
def deferred_signals():
    """A stop signal between a start and its bookkeeping would leave that process running."""
    caught = []
    old = {s: signal.signal(s, lambda number, _: caught.append(number)) for s in STOP_SIGNALS}
    try:
        yield
    finally:
        for number, handler in old.items():
            signal.signal(number, handler)
        if caught:
            signal.raise_signal(caught[0])


@contextlib.contextmanager
def cleanup_on_exit():
    """Nothing that start() started stays after Ctrl+C, SIGTERM, SIGHUP or an error."""
    def stop_run(number, _):
        for s in STOP_SIGNALS:  # a second Ctrl+C must not cut the clean-up short
            signal.signal(s, signal.SIG_IGN)
        sys.exit(128 + number)
    for s in STOP_SIGNALS:
        signal.signal(s, stop_run)
    try:
        yield
    finally:
        for child in list(STARTED):
            stop(child)


class JobLimits(ctypes.Structure):
    """JOBOBJECT_EXTENDED_LIMIT_INFORMATION. Only `flags` is set."""
    _fields_ = [("process_time", ctypes.c_int64), ("job_time", ctypes.c_int64), ("flags", ctypes.c_uint32),
                ("working_set", ctypes.c_size_t * 2), ("processes", ctypes.c_uint32), ("affinity", ctypes.c_size_t),
                ("classes", ctypes.c_uint32 * 2), ("io", ctypes.c_uint64 * 6), ("memory", ctypes.c_size_t * 4)]


class Job:
    """A Windows job with this process and all that it starts from now on. They end when this process ends."""

    def __init__(self):
        self.api = ctypes.WinDLL("kernel32", use_last_error=True)
        for name in ("CreateJobObjectW", "GetCurrentProcess", "OpenProcess"):
            getattr(self.api, name).restype = ctypes.c_void_p
        # Never closed here, because closing it ends every process in the job, this one too.
        self.handle = ctypes.c_void_p(self.api.CreateJobObjectW(None, None))
        limits = JobLimits(flags=JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE)
        if not (self.handle
                and self.api.SetInformationJobObject(self.handle, JOB_OBJECT_EXTENDED_LIMIT_INFORMATION,
                                                     ctypes.byref(limits), ctypes.sizeof(limits))
                and self.api.AssignProcessToJobObject(self.handle, ctypes.c_void_p(self.api.GetCurrentProcess()))):
            raise OSError(f"cannot make a job for this run: Windows error {ctypes.get_last_error()}")

    def end(self, pid):
        """The open handle keeps the PID from being reused, and the job says if the process is from this run."""
        process = ctypes.c_void_p(self.api.OpenProcess(PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION, 0, pid))
        if not process:
            raise Failed(f"process {pid} is gone or not readable")
        try:
            mine = ctypes.c_int()
            if not self.api.IsProcessInJob(process, self.handle, ctypes.byref(mine)) or not mine:
                raise Failed(f"process {pid} is not from this run")
            if not self.api.TerminateProcess(process, 1):
                raise Failed(f"process {pid} did not end")
        finally:
            self.api.CloseHandle(process)


JOB = []


def contain():
    """On Windows a tool can end and leave a child that nothing names any more. The job still ends it."""
    if OS == "windows":
        JOB.append(Job())


def start(command, env):
    with deferred_signals():
        child = subprocess.Popen(command, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                                 stderr=subprocess.DEVNULL, **new_group())
        STARTED.append(child)
    return child


def kill_tree(pid, sig=None):
    """Only ever called with a process that this run started."""
    if OS == "windows":
        subprocess.run(["taskkill", "/T", "/F", "/PID", str(pid)], capture_output=True)
        return
    try:
        os.killpg(pid, sig or signal.SIGKILL)
    except (ProcessLookupError, PermissionError):
        pass


def stop(child):
    # On Windows a finished parent's PID can be reused, so only a live child is killed there.
    if OS != "windows" or child.poll() is None:
        kill_tree(child.pid, None if OS == "windows" else signal.SIGTERM)
    try:
        child.wait(timeout=5)
    except subprocess.TimeoutExpired:
        kill_tree(child.pid)
        child.wait()
    if OS != "windows":
        kill_tree(child.pid)
    STARTED.remove(child)


def build_probe(folder):
    if OS == "windows":
        return [sys.executable, str(HERE / "winprobe.py")]
    binary = folder / "probe"
    libs = ["-framework", "IOKit", "-framework", "CoreFoundation"] if OS == "macos" else ["-lsystemd"]
    subprocess.run(["cc", "-O2", str(HERE / "probe.c"), "-o", str(binary), *libs], check=True)
    return [str(binary)]


def end_probe(child):
    """SIGTERM makes the probe kill its tool. SIGKILL would leave the tool running."""
    if OS == "windows":
        kill_tree(child.pid)  # takes the tool along
    else:
        child.terminate()
    try:
        child.communicate(timeout=5)
    except subprocess.TimeoutExpired:
        child.kill()
        child.communicate()


def probe(command, env):
    child = None
    try:
        with deferred_signals():
            child = subprocess.Popen(command, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                     stderr=subprocess.PIPE, text=True)
        out, err = child.communicate(timeout=PROBE_LIMIT_S)
    finally:
        if child and child.poll() is None:
            end_probe(child)
    fields = dict(word.split("=", 1) for word in out.split() if "=" in word)
    if child.returncode or not fields or "error" in fields:
        raise Failed(fields.get("error") or err.strip() or f"probe exit {child.returncode}")
    return fields


def wait_until(condition, limit_s):
    end = time.perf_counter() + limit_s
    while time.perf_counter() < end:
        if condition():
            return True
        time.sleep(0)
    return False


def still_running(pids):
    """Which of `pids` still run on Windows. A child process would answer after a short time limit has ended."""
    api = ctypes.WinDLL("kernel32", use_last_error=True)
    api.OpenProcess.restype = ctypes.c_void_p
    found = set()
    for pid in pids:
        process = ctypes.c_void_p(api.OpenProcess(SYNCHRONIZE, 0, pid))
        if not process:
            if ctypes.get_last_error() != ERROR_INVALID_PARAMETER:  # an unreadable process may be an orphan
                found.add(pid)
            continue
        if api.WaitForSingleObject(process, 0) != WAIT_OBJECT_0:
            found.add(pid)
        api.CloseHandle(process)
    return found


def group_alive(group, pids):
    """POSIX asks the process group. Windows has none to ask, so it looks for the known children."""
    if OS == "windows":
        return bool(still_running(pids))
    try:
        os.killpg(group, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        pass
    return True


def end_process(pid):
    """Ends one process of a detached session, which is not a child of this script."""
    if OS == "windows":
        JOB[0].end(pid)
    else:
        os.kill(pid, signal.SIGKILL)


def end_session(group, pids):
    """Ends a detached session that this run started. False if it is still there after the wait."""
    if OS == "windows":
        for pid in pids:
            with contextlib.suppress(Failed):  # group_alive says if one is left
                end_process(pid)
    else:
        kill_tree(group)
    return wait_until(lambda: not group_alive(group, pids), RELEASE_LIMIT_S)


def cpu_times():
    """(idle, total) CPU time of a Windows machine."""
    idle, kernel, user = (ctypes.c_ulonglong() for _ in range(3))
    if not ctypes.windll.kernel32.GetSystemTimes(*map(ctypes.byref, (idle, kernel, user))):
        raise OSError("GetSystemTimes failed")
    return idle.value, kernel.value + user.value  # kernel time includes idle time


CPU_SEEN = []


def load_per_cpu():
    """The 1-minute load average per CPU. Windows has none, so the busy share since the last call."""
    if OS != "windows":
        return os.getloadavg()[0] / os.cpu_count()
    if not CPU_SEEN:
        CPU_SEEN.append(cpu_times())
        time.sleep(1)
    before = CPU_SEEN.pop()
    while (now := cpu_times())[1] == before[1]:  # two calls can fall into one tick of the clock
        time.sleep(1)
    CPU_SEEN.append(now)
    return 1 - (now[0] - before[0]) / (now[1] - before[1])


@contextlib.contextmanager
def load_record(out, phase):
    """Samples the load while the block runs. The gate refuses a run with a high sample."""
    seen, done = [load_per_cpu()], threading.Event()

    def sample():
        while not done.wait(LOAD_SAMPLE_S):
            seen.append(load_per_cpu())

    with concurrent.futures.ThreadPoolExecutor(max_workers=1) as pool:
        try:
            sampler = pool.submit(sample)
            yield
        finally:
            done.set()  # before the pool closes, because closing waits for the sampler
            concurrent.futures.wait([sampler])
            for value in seen:
                out.row("load", phase, round(value, 4))
            sampler.result()  # raises what a periodic reading raised
            out.row("load", phase, round(load_per_cpu(), 4))


def wait_for_quiet():
    """The build just before loads the machine, so give the load average time to fall."""
    end = time.monotonic() + QUIET_WAIT_S
    while (load := load_per_cpu()) > gate.MAX_LOAD_PER_CPU and time.monotonic() < end:
        print(f"waiting for a quiet machine: load {load:.2f} per CPU, limit {gate.MAX_LOAD_PER_CPU}",
              file=sys.stderr)
        time.sleep(30)


def memory_kb(pids):
    """footprint on macOS, PSS on Linux, private working set on Windows. Not rounded."""
    if OS == "windows":
        rows = powershell("Get-CimInstance Win32_PerfRawData_PerfProc_Process | Select-Object IDProcess,WorkingSetPrivate")
        sizes = {r["IDProcess"]: int(r["WorkingSetPrivate"]) / 1024 for r in rows}
        return sum(sizes[p] for p in pids)
    total = 0
    for pid in pids:
        if OS == "linux":
            total += int(re.search(r"^Pss:\s+(\d+) kB", Path(f"/proc/{pid}/smaps_rollup").read_text(), re.M)[1])
            continue
        # Without -f bytes, footprint rounds to whole MB above 10 MB.
        out = subprocess.run(["footprint", "-f", "bytes", "-p", str(pid)], capture_output=True, text=True).stdout
        found = re.search(r"Footprint: (\d+) B\b", out)
        if not found:
            raise Failed(f"footprint gave no number for pid {pid}")
        total += int(found[1]) / 1024
    return total


def counters(pids):
    """{pid: (wakeups, context switches, cpu_ms, thread ids)} on Linux and Windows."""
    if OS == "windows":
        threads = powershell("Get-CimInstance Win32_PerfRawData_PerfProc_Thread | "
                             "Select-Object IDProcess,IDThread,ContextSwitchesPersec")
        times = powershell("Get-CimInstance Win32_Process | Select-Object ProcessId,KernelModeTime,UserModeTime")
        cpu = {r["ProcessId"]: (int(r["KernelModeTime"]) + int(r["UserModeTime"])) / 10_000 for r in times}
        result = {}
        for pid in pids:
            rows = [t for t in threads if t["IDProcess"] == pid]
            switches = sum(int(t["ContextSwitchesPersec"]) for t in rows)
            result[pid] = switches, switches, cpu[pid], frozenset(t["IDThread"] for t in rows)
        return result
    result, tick = {}, os.sysconf("SC_CLK_TCK")
    for pid in pids:
        voluntary, forced, threads = 0, 0, set()
        for task in Path(f"/proc/{pid}/task").iterdir():
            status = (task / "status").read_text()
            voluntary += int(re.search(r"^voluntary_ctxt_switches:\s+(\d+)", status, re.M)[1])
            forced += int(re.search(r"^nonvoluntary_ctxt_switches:\s+(\d+)", status, re.M)[1])
            threads.add(task.name)
        fields = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()
        cpu = (int(fields[11]) + int(fields[12])) * 1000 / tick
        result[pid] = voluntary, voluntary + forced, cpu, frozenset(threads)
    return result


def idle_sums(before, after, pids):
    """[wakeups, context switches, cpu_ms] of one process tree over the window."""
    for pid in pids:
        threads = after[pid][3]
        # macOS counts per process (None). Elsewhere a lost thread takes its counts with it.
        if threads is not None and (not threads or threads != before[pid][3]):
            raise Failed(f"pid {pid}: its threads are unreadable or changed, so counts are lost")
    return [sum(after[p][i] - before[p][i] for p in pids) for i in range(3)]


def parse_top(text):
    """One {pid: (idle wakeups, context switches, power)} per sample that top printed."""
    samples = []
    for line in text.splitlines():
        words = line.split()
        if words[:1] == ["PID"]:
            samples.append({})
        elif samples and len(words) == 4 and words[0].rstrip("*").isdigit():
            # top marks changed values with a trailing + or -.
            idlew, csw, power = (w.rstrip("+-") for w in words[1:])
            samples[-1][int(words[0].rstrip("*"))] = int(idlew), int(csw), float(power)
    return samples


def mac_cpu_ms(pid):
    out = subprocess.run(["ps", "-o", "time=", "-p", str(pid)], capture_output=True, text=True).stdout.strip()
    seconds = 0.0
    for part in out.split(":"):
        seconds = seconds * 60 + float(part)
    return seconds * 1000


def idle_window(secs, pids):
    """Counters before and after `secs` of doing nothing, plus energy impact on macOS."""
    if OS != "macos":
        before = counters(pids)
        time.sleep(secs)
        return before, counters(pids), {}
    cpu = {p: mac_cpu_ms(p) for p in pids}
    out = subprocess.run(["top", "-c", "e", "-l", "2", "-s", str(secs), "-stats", "pid,idlew,csw,power"],
                         capture_output=True, text=True, check=True).stdout
    first, second = parse_top(out)
    before = {p: (*first[p][:2], cpu[p], None) for p in pids}
    after = {p: (*second[p][:2], mac_cpu_ms(p), None) for p in pids}
    return before, after, {p: second[p][2] for p in pids}


def warn_real_settings(name):
    if name in REAL_SETTINGS:
        print(f"warning: this starts {name}. {REAL_SETTINGS[name]}", file=sys.stderr)


def build():
    """One release build of both programs. cargo says where it put them, whatever its settings are."""
    out = subprocess.run(["cargo", "build", "--release", "--locked", "--message-format=json-render-diagnostics"],
                         cwd=ROOT, check=True, stdout=subprocess.PIPE, text=True).stdout
    found = {}
    for message in map(json.loads, out.splitlines()):
        if message["reason"] == "compiler-artifact" and message["executable"] and "bin" in message["target"]["kind"]:
            found[message["target"]["name"]] = Path(message["executable"])
    missing = [name for name in BINARIES if name not in found]
    if missing:
        sys.exit(f"bench: cargo built no {' or '.join(missing)} program. See the output above.")
    return {name: found[name] for name in BINARIES}


def source_state():
    """The commit that is checked out, and the uncommitted changes of what a build reads."""
    changed = subprocess.run(["git", "-C", str(ROOT), "status", "--porcelain", "--", "Cargo.toml", "Cargo.lock",
                              "crates", "bench"], capture_output=True, text=True, check=True).stdout
    return gate.head(), changed


def refuse_running_session(keepwake):
    """On Linux the temporary home does not hide the session of this user, and the runs stop sessions."""
    try:
        done = subprocess.run([str(keepwake), "status"], capture_output=True, text=True, timeout=PROBE_LIMIT_S)
    except (OSError, subprocess.SubprocessError) as why:
        sys.exit(f"bench: cannot ask {keepwake} if a session runs: {why}")
    if done.returncode == 0:
        sys.exit("bench: a keepwake session runs. End it with 'keepwake stop', then start again.")
    if done.returncode != NOT_RUNNING:
        sys.exit(f"bench: cannot tell if a keepwake session runs: {done.stderr.strip()}")


def refuse_running_tray(parent=STATE_PARENT):
    """A second tray only opens a notice, so its numbers would be wrong."""
    if OS != "linux":
        return
    import fcntl
    with contextlib.suppress(FileNotFoundError), open(f"{parent}/keepwake-{os.getuid()}/{TRAY_LOCK}", "rb") as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_SH | fcntl.LOCK_NB)
        except BlockingIOError:
            sys.exit("bench: the keepwake tray app runs. Quit it, then start again.")


class Bench:
    def __init__(self, args, out, home):
        self.args, self.out = args, out
        self.env = isolated_env(home)
        self.probe_cmd = build_probe(out.folder)

    def holds(self, pid, env):
        return int(probe([*self.probe_cmd, "held", str(pid)], env)["held"])

    def check_free(self, env):
        if self.holds(0, env):  # group 0 owns nothing, so only blocks that name no PID answer
            raise Failed("something else already holds a sleep block")

    def check_block(self, tool, pid, idle_tray):
        mask = self.holds(pid, tool["env"])
        if idle_tray and mask:
            raise Failed("holds a sleep block while idle")
        if not idle_tray and not blocks(mask, tool["need"]):
            raise Failed("does not hold every sleep block of its mode")

    def attempt(self, tool, metric, action):
        try:
            action()
            return True
        except MEASURE_ERRORS as why:
            self.out.error(tool, metric, f"{type(why).__name__}: {why}")
            return False

    def memory(self, tools, metric, idle_tray):
        with load_record(self.out, "mem"):
            for _ in range(self.args.mem_runs):
                for name, tool in tools.items():
                    def measure():
                        self.check_free(tool["env"])
                        child = start(tool["cmd"], tool["env"])
                        try:
                            time.sleep(SETTLE_S)
                            if child.poll() is not None:
                                raise Failed(f"exited with {child.returncode}")
                            self.check_block(tool, child.pid, idle_tray)
                            self.out.row(metric, name, memory_kb(tree(child.pid)))
                        finally:
                            stop(child)
                    self.attempt(name, metric, measure)

    def idle(self, tools, prefix, idle_tray):
        """All tools sit side by side, so drift in the machine hits each one equally.

        The first tool is the subject. It starts alone, so that a block that names no PID is its own.
        """
        # One window gives both numbers, so a failure counts for both.
        metric = wakeups_metric, switches_metric = f"{prefix}idle_wakeups", f"{prefix}idle_csw"
        subject = next(iter(tools))
        children = {}

        def alone():
            self.check_free(tools[subject]["env"])
            children[subject] = start(tools[subject]["cmd"], tools[subject]["env"])
            time.sleep(SETTLE_S)
            self.check_block(tools[subject], children[subject].pid, idle_tray)

        try:
            proven = self.attempt(subject, metric, alone)
            for name, tool in tools.items():
                if name != subject:
                    children[name] = start(tool["cmd"], tool["env"])
            time.sleep(SETTLE_S)
            trees = {}
            for name, child in children.items():
                if child.poll() is not None:
                    self.out.error(name, metric, f"exited with {child.returncode}")
                elif proven or name != subject:
                    trees[name] = tree(child.pid)
            # The gate has no line for the idle counts of a tray, so one window is enough there.
            for _ in range(1 if idle_tray else self.args.idle_windows):
                with load_record(self.out, "idle"):
                    try:
                        before, after, energy = idle_window(self.args.idle_secs, [p for t in trees.values() for p in t])
                    except MEASURE_ERRORS as why:
                        for name in trees:
                            self.out.error(name, metric, f"{type(why).__name__}: {why}")
                        break

                def recorded(name, pids):
                    def record():
                        if children[name].poll() is not None:
                            raise Failed("exited during the idle window")
                        self.check_block(tools[name], children[name].pid, idle_tray)
                        wakeups, switches, cpu_ms = idle_sums(before, after, pids)
                        self.out.row(wakeups_metric, name, wakeups)
                        self.out.row(switches_metric, name, switches)
                        self.out.row(f"{prefix}idle_cpu_ms", name, round(cpu_ms, 1))
                        if energy:
                            self.out.row(f"{prefix}idle_energy", name, round(sum(energy[p] for p in pids), 2))
                    return self.attempt(name, metric, record)

                trees = {name: pids for name, pids in trees.items() if recorded(name, pids)}
        finally:
            for child in children.values():
                stop(child)

    def kill9_background(self, tool):
        """kill -9 against a session started with -b, which is in no process group of the probe."""
        binary = tool["cmd"][0]
        run = {"env": tool["env"], "capture_output": True, "text": True, "timeout": 30}
        if subprocess.run([binary, "status"], **run).returncode != NOT_RUNNING:
            raise Failed("a keepwake session already runs")
        self.check_free(tool["env"])
        pid, others = None, set()  # a PID here means that a session of this run may be left
        try:
            with deferred_signals():  # a stop between the start and its PID would leave the session running
                front = subprocess.run([*tool["cmd"], "-b"], **run, **new_group())
                found = re.search(r"\(pid (\d+)\)", front.stdout)
                if front.returncode or not found:
                    raise Failed(f"start -b exit {front.returncode}: {front.stderr.strip()}")
                pid = int(found[1])
            if OS != "windows" and os.getpgid(pid) != pid:
                end_process(pid)
                raise Failed("the session has no process group of its own")
            self.check_block(tool, pid, idle_tray=False)
            others = set(tree(pid)) - {pid}
            end_process(pid)
            leaked = not wait_until(lambda: not self.holds(pid, tool["env"]), RELEASE_LIMIT_S)
            dead_holder = leaked and self.holds(pid, tool["env"]) & ORPHAN_LOCK
            orphans = not wait_until(lambda: not group_alive(pid, others), EXIT_LIMIT_S)
            self.out.row("kill9_leaked", gate.BACKGROUND, int(leaked))
            self.out.row("kill9_orphans", gate.BACKGROUND, int(bool(orphans or dead_holder)))
            if not orphans:
                pid = None
        finally:
            # Not `keepwake stop`: that ends any session of this user, also one that this run did not start.
            if pid and not end_session(pid, {pid, *others}):
                self.out.error(gate.BACKGROUND, "kill9_leaked", f"the session (process {pid}) does not end")

    def timed(self, command):
        begin = time.perf_counter_ns()
        code = subprocess.run(command, env=self.env, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                              stderr=subprocess.DEVNULL, timeout=30).returncode
        if code:
            raise Failed(f"exit {code}")
        return round((time.perf_counter_ns() - begin) / 1e6, 3)

    def cli_tools(self):
        found = install.paths(self.args.tools)
        keepwake, keep_args = str(Path(self.args.keepwake).resolve()), self.args.keepwake_args.split()
        rs, alive, wakepy = (str(found[n]) for n in ("keepawake-rs", "keepalive", "wakepy"))
        tools = {
            "keepwake": {"cmd": [keepwake, *keep_args], "version": [keepwake, "--version"],
                         "status": [keepwake, "status"], "bad": lambda d: [keepwake, *keep_args[:-1], d]},
            "keepawake-rs": {"cmd": [rs, "-i"], "version": [rs, "--version"]},
            "keepalive": {"cmd": [alive, "--plain", "--keep-display=false", "-d", SESSION],
                          "version": [alive, "--version"], "status": [alive, "status"],
                          "bad": lambda d: [alive, "--plain", "-d", d]},
            "wakepy": {"cmd": [wakepy, "-r"], "version": [wakepy, "--help"]},
        }
        os_tool = gate.OS_TOOL[OS]
        if OS == "macos":
            caffeinate = "/usr/bin/caffeinate"
            tools[os_tool] = {"cmd": [caffeinate, "-i", "-t", SESSION_S],
                              "bad": lambda d: [caffeinate, "-i", "-t", d.rstrip("smhd")]}
        elif OS == "linux":
            inhibit = shutil.which("systemd-inhibit") or "systemd-inhibit"
            tools[os_tool] = {"cmd": [inhibit, "--what=sleep:idle", "--mode=block", "--who=bench",
                                      "--why=bench", "sleep", SESSION_S], "version": [inhibit, "--version"]}
        else:
            awake = str(found[os_tool])
            tools[os_tool] = {"cmd": [awake, "--time-limit", SESSION_S, "--display-on", "false"],
                              "bad": lambda d: [awake, "--time-limit", d, "--display-on", "false"]}
        for name, tool in tools.items():
            tool["env"], tool["need"] = self.env, NEED[OS].get(name, DEFAULT_NEED[OS])
        return tools

    def cli(self):
        tools = self.cli_tools()
        out, runs = self.out, self.args.runs
        for name in tools:
            warn_real_settings(name)
        out.meta("subject_version", subprocess.run(tools["keepwake"]["version"], env=self.env, capture_output=True,
                                                   text=True, check=True).stdout.strip())
        for name, tool in tools.items():
            def size():
                binary = Path(tool["cmd"][0])
                if name == "wakepy":
                    package = next((binary.parent.parent).rglob("wakepy/__init__.py")).parent
                    out.row("size_bytes", name, sum(f.stat().st_size for f in package.rglob("*") if f.is_file()))
                else:
                    out.row("size_bytes", name, binary.stat().st_size)
            self.attempt(name, "size_bytes", size)

        # Round -1 is not recorded: the first start of a fresh binary pays a one-time OS scan.
        with load_record(out, "active"):
            for i in range(-1, runs):
                for name, tool in tools.items():
                    def active():
                        got = probe([*self.probe_cmd, "active", str(tool["need"]), *tool["cmd"]], self.env)
                        if i >= 0:
                            out.row("active_ms", name, got["active_ms"])
                    self.attempt(name, "active_ms", active)
        with load_record(out, "kill9"):
            for _ in range(self.args.kill_runs):
                for name, tool in tools.items():
                    def kill9():
                        got = probe([*self.probe_cmd, "kill9", str(tool["need"]), *tool["cmd"]], self.env)
                        for key, metric in (("leaked", "kill9_leaked"), ("orphans", "kill9_orphans"),
                                            ("release_ms", "release_ms")):
                            out.row(metric, name, got[key])
                    self.attempt(name, "kill9_leaked", kill9)
            for _ in range(self.args.kill_runs):
                self.attempt(gate.BACKGROUND, "kill9_leaked", lambda: self.kill9_background(tools["keepwake"]))
        self.memory(tools, "mem_kb", idle_tray=False)

        versioned = {n: t for n, t in tools.items() if "version" in t}
        for i in range(-1, runs):
            for name, tool in versioned.items():
                def latency():
                    ms = self.timed(tool["version"])
                    if i >= 0:
                        out.row("cli_ms", name, ms)
                self.attempt(name, "cli_ms", latency)
        with_status = {n: t for n, t in tools.items() if "status" in t}
        children = [start(t["cmd"], self.env) for t in with_status.values()]
        time.sleep(SETTLE_S)
        for _ in range(runs):
            for name, tool in with_status.items():
                self.attempt(name, "status_ms", lambda: out.row("status_ms", name, self.timed(tool["status"])))
        for name, tool in with_status.items():
            second = start(tool["cmd"], self.env)
            time.sleep(2)
            out.row("second_instance", name, "stacked" if second.poll() is None else f"exit={second.returncode}")
            stop(second)
        for child in children:
            stop(child)

        for name, tool in tools.items():
            for bad in BAD_INPUTS if "bad" in tool else ():
                def rejected():
                    child = start(tool["bad"](bad), self.env)
                    time.sleep(1)
                    out.row("bad_input", name, f"{ascii(bad)} {'ACCEPTED' if child.poll() is None else child.returncode}")
                    stop(child)
                self.attempt(name, "bad_input", rejected)
        self.idle(tools, "", idle_tray=False)

    def tray(self):
        found = install.paths(self.args.tools)
        binary = Path(self.args.tray).resolve()
        rival = gate.TRAY_RIVAL[OS]
        name = "keepwake-tray" if binary.name == f"keepwake-tray{EXE}" else binary.name
        self.out.meta("subject_version", name)
        rival_cmd, rival_env = [str(found[rival])], dict(self.env)
        if OS == "linux":
            prefix = found[rival].parent.parent
            site = [str(p) for p in prefix.glob("lib*/python3*/*-packages")]
            rival_env["PYTHONPATH"] = os.pathsep.join(site)
            rival_env["GSETTINGS_SCHEMA_DIR"] = str(prefix / "share/glib-2.0/schemas")
        elif OS == "windows":
            # Without arguments Awake keeps the PC awake. The settings of the user are passive by default.
            rival_cmd.append("--use-pt-config")
        tools = {"keepwake-tray": {"cmd": [str(binary)], "env": self.env},
                 rival: {"cmd": rival_cmd, "env": rival_env}}
        warn_real_settings(rival)
        self.memory(tools, "tray_mem_kb", idle_tray=True)
        self.idle(tools, "tray_", idle_tray=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("suite", choices=("cli", "tray"))
    parser.add_argument("--tools", required=True, help="folder that install.py filled")
    parser.add_argument("--keepwake", help="measure this binary instead of a fresh build; the gate refuses it")
    parser.add_argument("--keepwake-args", default=gate.KEEPWAKE_ARGS, help="arguments that start a session (default: %(default)s)")
    parser.add_argument("--tray", help="the same for the tray binary")
    parser.add_argument("--out", type=Path, help="results folder (default: bench/results/<system>-<suite>-<time>)")
    parser.add_argument("--runs", type=int, default=gate.MIN_SAMPLES["active_ms"])
    parser.add_argument("--kill-runs", type=int, default=gate.MIN_SAMPLES["kill9_leaked"])
    parser.add_argument("--mem-runs", type=int)
    parser.add_argument("--idle-secs", type=int, default=gate.MIN_IDLE_SECS)
    parser.add_argument("--idle-windows", type=int, default=gate.MIN_SAMPLES["idle_wakeups"])
    args = parser.parse_args()
    if args.mem_runs is None:
        args.mem_runs = gate.MIN_SAMPLES["mem_kb" if args.suite == "cli" else "tray_mem_kb"]
    option = "keepwake" if args.suite == "cli" else "tray"
    subject = getattr(args, option)
    if subject and not Path(subject).is_file():
        parser.error(f"--{option} must name a built binary")
    pins = install.installed(args.tools)
    commit, changed = source = source_state()
    if subject:
        binaries, built = {BINARIES[args.suite == "tray"]: Path(subject)}, "external"
    else:
        binaries, built = build(), "release"
        setattr(args, option, str(binaries[BINARIES[args.suite == "tray"]]))
    # The tray has no command for this, so the program beside it answers.
    refuse_running_session(binaries.get("keepwake") or Path(subject).with_name(f"keepwake{EXE}"))
    refuse_running_tray()
    if not subject:
        wait_for_quiet()
        if source_state() != source:
            sys.exit("error: the sources changed during the build. Run it again.")
    hashes = {name: sha256(path) for name, path in binaries.items()}

    now = datetime.datetime.now().astimezone()
    out = Out((args.out or HERE / "results" / f"{OS}-{args.suite}-{now:%Y%m%d-%H%M%S}").resolve())
    for key, value in (("os", OS), ("suite", args.suite), ("host", f"{platform.platform()} {platform.machine()}"),
                       ("started", f"{now:%Y-%m-%d %I:%M:%S %p %z}"), ("runs", args.runs),
                       ("idle_secs", args.idle_secs), ("pins", pins), ("build", built),
                       ("commit", commit), ("dirty", int(bool(changed))),
                       ("keepwake_args", args.keepwake_args), ("cpus", os.cpu_count()),
                       *((f"sha256_{name}", digest) for name, digest in hashes.items())):
        out.meta(key, value)
    load = load_per_cpu()
    out.row("load", "start", round(load, 4))
    if load > gate.MAX_LOAD_PER_CPU:
        print(f"warning: load {load:.2f} per CPU is above {gate.MAX_LOAD_PER_CPU}. The gate will give no result "
              "for this run. Stop it, make the machine quiet and start again.", file=sys.stderr)

    home = Path(tempfile.mkdtemp(prefix="kwb-", dir=os.environ.get("BENCH_TMPDIR") or (None if OS == "windows" else "/tmp")))
    try:
        with cleanup_on_exit():
            contain()
            getattr(Bench(args, out, home), args.suite)()
            if {name: sha256(path) for name, path in binaries.items()} == hashes:
                out.meta("complete", 1)
            else:
                sys.exit("error: a binary changed during the run. Run it again.")
    finally:
        shutil.rmtree(home, ignore_errors=True)
    print(out.folder)


if __name__ == "__main__":
    main()
