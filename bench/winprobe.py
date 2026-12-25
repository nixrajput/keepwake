"""Windows probe with the same arguments and output as probe.c.

Windows names no holder to a normal user, so this reads the machine-wide execution state.
It refuses to run when something else already keeps the system awake.
"""
import contextlib
import ctypes
import os
import signal
import subprocess
import sys
import time

import bench

SYSTEM_EXECUTION_STATE = 16
ES_SYSTEM_REQUIRED = 0x1
ACTIVE_LIMIT_S = 10
KILLED = 27511  # an exit code that no tool uses, so it proves that the kill ended the process


def held():
    state = ctypes.c_ulong()
    status = ctypes.windll.powrprof.CallNtPowerInformation(
        SYSTEM_EXECUTION_STATE, None, 0, ctypes.byref(state), ctypes.sizeof(state))
    if status:
        sys.exit("error=power-state-unreadable")
    return bool(state.value & ES_SYSTEM_REQUIRED)


def kill_leader(child):
    """False if the process had already ended by itself. The open handle of `child` keeps its PID from being reused."""
    with contextlib.suppress(PermissionError):  # what Windows answers for a process that has ended
        os.kill(child.pid, KILLED)
    return child.wait() == KILLED


def run(mode, command):
    if held():
        print("error=baseline-busy")
        return 1
    bench.contain()  # what the tool leaves behind ends with this probe, also after Ctrl+Break
    child = None
    try:
        with bench.deferred_signals():
            start = time.perf_counter_ns()
            child = subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                                     stderr=subprocess.DEVNULL, creationflags=subprocess.CREATE_NEW_PROCESS_GROUP)
        if not bench.wait_until(lambda: held() or child.poll() is not None, ACTIVE_LIMIT_S) or child.poll() is not None:
            print("error=exited-early" if child.poll() is not None else "error=timeout")
            return 1
        active_ms = (time.perf_counter_ns() - start) / 1e6
        if mode == "active":
            print(f"active_ms={active_ms:.3f}")
            return 0
        others = set(bench.tree(child.pid)) - {child.pid}
        if not kill_leader(child):
            print("error=exited-early")
            return 1
        killed = time.perf_counter()
        leaked = not bench.wait_until(lambda: not held(), bench.RELEASE_LIMIT_S)
        release_ms = (time.perf_counter() - killed) * 1000
        orphans = not bench.wait_until(lambda: not others & {p for p, _ in bench.processes()}, bench.EXIT_LIMIT_S)
        print(f"active_ms={active_ms:.3f} leaked={int(leaked)} release_ms={release_ms:.1f} orphans={int(orphans)}")
        return 0
    finally:
        if child and child.poll() is None:
            bench.kill_tree(child.pid)


def main(argv):
    # By default Ctrl+Break ends this process at once, and the measured tool would keep running.
    if hasattr(signal, "SIGBREAK"):
        signal.signal(signal.SIGBREAK, signal.default_int_handler)
    if argv[0] == "held":
        print(f"held={int(held())}")
        return 0
    # argv[1] is the block mask that probe.c takes. Windows has one kind of block.
    return run(argv[0], argv[2:])


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
