"""Run: python3 -m unittest discover -s bench. The stand-ins only sleep, so nothing keeps the machine awake
except the one macOS test that runs caffeinate for a few seconds."""
import contextlib
import io
import json
import os
import signal
import subprocess
import sys
import tarfile
import tempfile
import textwrap
import time
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

import bench
import gate
import install

HERE = Path(__file__).resolve().parent
MACOS = bench.OS == "macos"
POSIX = bench.OS != "windows"


class ParseTest(unittest.TestCase):
    @unittest.skipUnless(MACOS, "footprint is macOS only")
    def test_footprint_is_read_in_bytes(self):
        out = "======\nsleep [1]: 64-bit    Footprint: 17291264 B (16384 bytes per page)\n"
        with mock.patch.object(bench.subprocess, "run", return_value=SimpleNamespace(stdout=out)) as run:
            self.assertEqual(bench.memory_kb([1]), 16886.0)
        self.assertIn("-f", run.call_args.args[0])
        self.assertIn("bytes", run.call_args.args[0])
        rounded = SimpleNamespace(stdout="x    Footprint: 16 MB (16384 bytes per page)\n")
        with mock.patch.object(bench.subprocess, "run", return_value=rounded), self.assertRaises(bench.Failed):
            bench.memory_kb([1])

    def test_top_gives_wakeups_and_context_switches(self):
        text = ("Processes: 1\n\nPID    IDLEW  CSW      POWER\n7*     3      10+      0.0\n"
                "PID    IDLEW  CSW      POWER\n7      5+     1154135+ 0.2\n")
        self.assertEqual(bench.parse_top(text), [{7: (3, 10, 0.0)}, {7: (5, 1154135, 0.2)}])

    def test_counts_are_refused_when_threads_are_missing_or_change(self):
        before = {1: (5, 9, 1.0, frozenset({1, 2})), 2: (1, 1, 0.0, None)}
        after = {1: (7, 12, 3.0, frozenset({1, 2})), 2: (2, 3, 0.5, None)}
        self.assertEqual(bench.idle_sums(before, after, [1, 2]), [3, 5, 2.5])
        for threads in (frozenset(), frozenset({1}), frozenset({1, 2, 3})):
            with self.subTest(threads), self.assertRaises(bench.Failed):
                bench.idle_sums(before, {**after, 1: (7, 12, 3.0, threads)}, [1])
        with self.assertRaises(bench.Failed):
            bench.idle_sums({1: (0, 0, 0.0, frozenset())}, {1: (0, 0, 0.0, frozenset())}, [1])

    def test_windows_process_without_thread_rows_has_no_threads(self):
        answers = [[], [{"ProcessId": 4, "KernelModeTime": 0, "UserModeTime": 0}]]
        with mock.patch.object(bench, "OS", "windows"), mock.patch.object(bench, "powershell", side_effect=answers):
            counted = bench.counters([4])
        with self.assertRaises(bench.Failed):
            bench.idle_sums(counted, counted, [4])

    def test_a_windows_cpu_total_that_did_not_move_gives_no_error(self):
        times = [(10, 100), (10, 100), (40, 200)]
        with mock.patch.object(bench, "OS", "windows"), mock.patch.object(bench, "CPU_SEEN", [(10, 100)]), \
                mock.patch.object(bench, "cpu_times", side_effect=times), \
                mock.patch.object(bench.time, "sleep") as wait:
            self.assertAlmostEqual(bench.load_per_cpu(), 0.7)
            self.assertEqual(bench.CPU_SEEN, [(40, 200)])
        self.assertEqual(wait.call_count, 2)

    def test_a_tool_needs_every_block_of_its_mode(self):
        sleep, idle, desktop = bench.LOGIND_SLEEP, bench.LOGIND_IDLE, bench.DESKTOP
        for tool, enough, parts in (("keepwake", sleep | desktop, (sleep, idle, desktop, sleep | idle, idle | desktop)),
                                    ("systemd-inhibit", sleep | idle, (sleep, idle, desktop, sleep | desktop))):
            with self.subTest(tool):
                self.assertTrue(bench.blocks(enough, bench.NEED["linux"][tool]))
                for part in parts:
                    self.assertFalse(bench.blocks(part, bench.NEED["linux"][tool]))
        self.assertFalse(bench.blocks(0, 0))
        self.assertFalse(bench.blocks(bench.ORPHAN_LOCK, 0))
        self.assertTrue(bench.blocks(bench.DESKTOP, 0))
        self.assertFalse(bench.blocks(bench.MAC_OTHER, bench.NEED["macos"]["keepwake"]))

    def test_keepwake_takes_the_idle_lock_only_with_the_display(self):
        self.assertNotIn("-d", gate.KEEPWAKE_ARGS)
        source = (bench.ROOT / "crates/keepwake/src/platform/linux/inhibit.rs").read_text(encoding="utf-8")
        for line in ('SLEEP: &str = "sleep";', "let what = if display { SLEEP_AND_IDLE } else { SLEEP };"):
            self.assertIn(line, source)


@unittest.skipUnless(POSIX, "probe.c is for macOS and Linux")
class ProbeCase(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.tmp = tempfile.TemporaryDirectory()
        cls.addClassCleanup(cls.tmp.cleanup)
        cls.probe = bench.build_probe(Path(cls.tmp.name))[0]


@unittest.skipUnless(MACOS, "needs IOKit assertions")
class MacBlockTest(ProbeCase):
    def test_only_a_system_sleep_assertion_stops_the_clock(self):
        need = str(bench.NEED["macos"]["keepwake"])
        for flag, want in (("-i", "active_ms="), ("-d", "error=timeout")):
            with self.subTest(flag):
                out = subprocess.run([self.probe, "active", need, "/usr/bin/caffeinate", flag, "-t", "20"],
                                     capture_output=True, text=True, timeout=30).stdout
                self.assertTrue(out.startswith(want), out)


class CleanupTest(ProbeCase):
    """A stand-in that writes its PID and sleeps must be gone soon after each way of stopping a run."""

    STANDIN = 'echo $$ > "$0" && exec sleep 300'
    DRIVER = textwrap.dedent("""
        import os, sys, time
        sys.path.insert(0, sys.argv[1])
        import bench
        mode, probe, command = sys.argv[2], sys.argv[3], sys.argv[4:]
        with bench.cleanup_on_exit():
            if mode == "probe":
                bench.probe([probe, "active", "1", *command], dict(os.environ))
            else:
                bench.start(command, dict(os.environ))
                time.sleep(60)
        """)
    # (name, signal, to the whole process group as a terminal does)
    STOPS = (("Ctrl+C", "SIGINT", True), ("SIGTERM", "SIGTERM", False), ("SIGHUP", "SIGHUP", True))

    def standin(self):
        pidfile = Path(self.tmp.name) / f"pid-{time.monotonic_ns()}"
        return ["/bin/sh", "-c", self.STANDIN, str(pidfile)], pidfile

    def pid_of(self, pidfile):
        end = time.monotonic() + 8
        while time.monotonic() < end:
            if pidfile.exists() and pidfile.read_text().strip():
                return int(pidfile.read_text())
            time.sleep(0.01)
        self.fail("the stand-in did not start")

    def assert_gone(self, pid):
        # Far below the probe's own 10 s limit, which would also end the stand-in.
        end = time.monotonic() + 3
        while time.monotonic() < end:
            try:
                os.kill(pid, 0)
            except ProcessLookupError:
                return
            time.sleep(0.02)
        os.kill(pid, signal.SIGKILL)  # the stand-in that this test started
        self.fail("the stand-in is still running")

    def check(self, argv, pidfile, name, group, limit_s=8):
        driver = subprocess.Popen(argv, start_new_session=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        try:
            pid = self.pid_of(pidfile)
            (os.killpg if group else os.kill)(driver.pid, getattr(signal, name))
            driver.wait(timeout=limit_s)
            self.assert_gone(pid)
        finally:
            if driver.poll() is None:
                driver.kill()
                driver.wait()

    def test_nothing_stays_after_a_stop(self):
        for mode in ("probe", "start"):
            for title, name, group in self.STOPS:
                with self.subTest(f"{mode}, {title}"):
                    command, pidfile = self.standin()
                    self.check([sys.executable, "-c", self.DRIVER, str(HERE), mode, self.probe, *command],
                               pidfile, name, group,
                               # A lost signal would keep the "start" driver for 60 s, a busy machine only for some.
                               30 if mode == "start" else 8)

    def test_the_probe_alone_kills_its_tool_on_a_stop(self):
        for mode in ("active", "kill9"):
            for title, name, group in self.STOPS:
                with self.subTest(f"{mode}, {title}"):
                    command, pidfile = self.standin()
                    self.check([self.probe, mode, "1", *command], pidfile, name, group)

    def test_nothing_stays_after_the_probe_time_limit(self):
        command, pidfile = self.standin()
        with mock.patch.object(bench, "PROBE_LIMIT_S", 1), self.assertRaises(subprocess.TimeoutExpired):
            bench.probe([self.probe, "active", "1", *command], dict(os.environ))
        self.assert_gone(self.pid_of(pidfile))


def gone(pid, limit_s=3):
    end = time.monotonic() + limit_s
    while time.monotonic() < end:
        try:
            os.kill(pid, 0)
        except ProcessLookupError:
            return True
        time.sleep(0.02)
    os.kill(pid, signal.SIGKILL)  # a stand-in that the test started
    return False


def stand_in_bench(test, **args):
    """A Bench without a probe build, writing into a temporary folder."""
    tmp = tempfile.TemporaryDirectory()
    test.addCleanup(tmp.cleanup)
    b = bench.Bench.__new__(bench.Bench)
    b.args = SimpleNamespace(**{"runs": 1, "kill_runs": 1, "mem_runs": 1, "idle_secs": 0, "idle_windows": 3, **args})
    b.env, b.probe_cmd = dict(os.environ), ["probe"]
    b.out = bench.Out(Path(tmp.name) / "results")
    test.addCleanup(b.out.file.close)
    test.rows = lambda: [line.split("\t") for line in (b.out.folder / "samples.tsv").read_text().splitlines()]
    return b


def patched(test, target, **names):
    for name, value in names.items():
        patch = mock.patch.object(target, name, value)
        patch.start()
        test.addCleanup(patch.stop)


def nothing_counted(secs, pids):
    zero = {p: (0, 0, 0.0, None) for p in pids}
    return zero, zero, {}


@unittest.skipUnless(POSIX, "the stand-ins are POSIX programs")
class BlockCheckTest(unittest.TestCase):
    """A number is kept only for a tool that was seen to hold its block on a free machine."""

    def setUp(self):
        self.bench = stand_in_bench(self)
        self.started = []

        def start(command, env, real=bench.start):
            self.started.append(command[-1])
            return real(command, env)

        patched(self, bench, SETTLE_S=0, start=start, memory_kb=lambda pids: 1.0, idle_window=nothing_counted)
        self.tools = {name: {"cmd": ["/bin/sleep", secs], "env": dict(os.environ), "need": 1}
                      for name, secs in (("keepwake", "31"), ("other", "32"))}

    def holds(self, first=1, later=1, free=0):
        seen = {}

        def answer(pid, env):
            if not pid:
                return free
            seen[pid] = seen.get(pid, 0) + 1
            return first if seen[pid] == 1 else later

        self.bench.holds = answer

    def recorded(self, metric):
        return [row[1] for row in self.rows() if row[0] == metric]

    def test_memory(self):
        cases = {"holds its block": (dict(), False, True), "holds nothing": (dict(first=0, later=0), False, False),
                 "tray that holds nothing": (dict(first=0, later=0), True, True),
                 "tray that holds a block": (dict(), True, False), "machine not free": (dict(free=1), False, False)}
        for name, (answers, tray, kept) in cases.items():
            with self.subTest(name), contextlib.redirect_stderr(io.StringIO()):
                self.setUp()
                self.holds(**answers)
                self.bench.memory(self.tools, "mem_kb", idle_tray=tray)
                self.assertEqual(self.recorded("mem_kb"), ["keepwake", "other"] if kept else [])
                self.assertEqual(bool(self.started), name != "machine not free")

    def test_idle(self):
        cases = {"holds its block": (dict(), True), "no block at the start": (dict(first=0, later=1), False),
                 "block gone at the end": (dict(first=1, later=0), False), "machine not free": (dict(free=1), False)}
        gated = ("idle_wakeups", "idle_csw")
        for name, (answers, kept) in cases.items():
            with self.subTest(name), contextlib.redirect_stderr(io.StringIO()):
                self.setUp()
                self.holds(**answers)
                self.bench.idle(self.tools, "", idle_tray=False)
                for metric in gated:
                    self.assertEqual(self.recorded(metric).count("keepwake"), 3 if kept else 0)
                self.assertEqual("31" in self.started, name != "machine not free")
                self.assertEqual(self.failed("keepwake"), set() if kept else set(gated))

    def failed(self, tool):
        return {row[2].split(":")[0] for row in self.rows() if row[:2] == ["error", tool]}

    def test_a_late_idle_failure_counts_for_every_gated_number(self):
        """The three good windows before it are enough samples for the gate."""
        self.bench.args.idle_windows = 4
        seen = []
        self.bench.holds = lambda pid, env: int(bool(pid) and (seen.append(pid) or seen.count(pid) <= 4))
        with contextlib.redirect_stderr(io.StringIO()):
            self.bench.idle({"keepwake": self.tools["keepwake"]}, "", idle_tray=False)
        self.assertEqual(self.recorded("idle_csw"), ["keepwake"] * 3)
        self.assertEqual(self.failed("keepwake"), {"idle_wakeups", "idle_csw"})

    def test_a_counter_read_that_fails_is_an_error_of_every_tool_in_the_window(self):
        self.holds()
        windows = []

        def window(secs, pids):
            windows.append(pids)
            if len(windows) == 2:
                raise FileNotFoundError("the tool is gone")
            return nothing_counted(secs, pids)

        patched(self, bench, idle_window=window)
        with contextlib.redirect_stderr(io.StringIO()):
            self.bench.idle(self.tools, "", idle_tray=False)
        for metric in ("idle_wakeups", "idle_csw"):
            self.assertEqual(self.recorded(metric), ["keepwake", "other"])
        for name in self.tools:
            self.assertEqual(self.failed(name), {"idle_wakeups", "idle_csw"})
        self.assertEqual(len(windows), 2)

    def test_a_load_reading_that_fails_in_the_idle_window_stops_the_run(self):
        self.holds()
        calls = []

        def load():
            calls.append(None)
            if len(calls) == 2:  # the first periodic reading
                raise OSError("no load")
            return 0.1

        def window(secs, pids):
            end = time.monotonic() + 5
            while len(calls) < 2 and time.monotonic() < end:
                time.sleep(0.01)
            return nothing_counted(secs, pids)

        patched(self, bench, LOAD_SAMPLE_S=0.01, load_per_cpu=load, idle_window=window)
        with self.assertRaisesRegex(OSError, "no load"):
            self.bench.idle(self.tools, "", idle_tray=False)

    def test_a_tool_that_ends_before_the_idle_window_has_no_idle_numbers(self):
        self.holds()
        tools = {**self.tools, "other": {**self.tools["other"], "cmd": ["/usr/bin/true"]}}
        patched(self, bench, SETTLE_S=0.5)
        with contextlib.redirect_stderr(io.StringIO()):
            self.bench.idle(tools, "", idle_tray=False)
        self.assertEqual(self.failed("other"), {"idle_wakeups", "idle_csw"})


@unittest.skipUnless(POSIX, "the stand-ins are POSIX programs")
class LoadRecordTest(unittest.TestCase):
    def test_samples_taken_during_a_phase_are_kept(self):
        b = stand_in_bench(self)
        seen = []

        inside = True

        def load():
            # Only the first sample taken while the phase runs is high.
            seen.append(9.0 if inside and len(seen) == 1 else 0.1)
            return seen[-1]

        patched(self, bench, LOAD_SAMPLE_S=0.01, load_per_cpu=load)
        with bench.load_record(b.out, "idle"):
            end = time.monotonic() + 5
            while len(seen) < 3 and time.monotonic() < end:
                time.sleep(0.01)
            inside = False
        self.assertIn(["load", "idle", "9.0"], self.rows())

    def test_a_sample_that_fails_fails_the_phase(self):
        b = stand_in_bench(self)
        calls = []

        def load():
            # Only one periodic reading fails, so a later reading cannot raise in its place.
            calls.append(None)
            if len(calls) == 3:
                raise OSError("no load")
            return len(calls) / 10

        patched(self, bench, LOAD_SAMPLE_S=0.01, load_per_cpu=load)
        with self.assertRaisesRegex(OSError, "no load"), bench.load_record(b.out, "idle"):
            end = time.monotonic() + 5
            while len(calls) < 3 and time.monotonic() < end:
                time.sleep(0.01)
        self.assertEqual(self.rows(), [["load", "idle", "0.1"], ["load", "idle", "0.2"]])

    def test_every_gated_measurement_runs_inside_its_load_record(self):
        b = stand_in_bench(self)
        phase, calls = [None], set()

        @contextlib.contextmanager
        def record(out, name):
            phase.append(name)
            try:
                yield
            finally:
                phase.pop()

        def probe(command, env):
            if command[1] != "held":
                calls.add((command[1], phase[-1]))
            return {"held": "1" if command[-1] != "0" else "0", "active_ms": "1", "leaked": "0", "orphans": "0",
                    "release_ms": "1"}

        def seen(kind, result):
            calls.add((kind, phase[-1]))
            return result

        patched(self, bench, SETTLE_S=0, load_record=record, probe=probe,
                memory_kb=lambda pids: seen("memory", 1.0),
                idle_window=lambda secs, pids: seen("idle_window", nothing_counted(secs, pids)))
        b.kill9_background = lambda tool: seen("background", None)
        tool = {"cmd": ["/bin/sleep", "33"], "version": ["/bin/echo", "keepwake 0"], "status": ["/usr/bin/true"],
                "env": dict(os.environ), "need": 1}
        b.cli_tools = lambda: {"keepwake": tool}
        b.cli()
        self.assertEqual(calls, {("active", "active"), ("kill9", "kill9"), ("background", "kill9"),
                                 ("memory", "mem"), ("idle_window", "idle")})


@unittest.skipUnless(POSIX, "the stand-ins are POSIX programs")
class MainTest(unittest.TestCase):
    """The header of a run says where its binary came from."""

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        for folder in ("crates", "bench"):
            (self.root / folder).mkdir()
        (self.root / "crates/lib.rs").write_text("")
        git = ["git", "-C", tmp.name, "-c", "user.name=t", "-c", "user.email=t@example.test",
               "-c", "commit.gpgsign=false"]
        for command in (["init", "-q"], ["add", "crates/lib.rs"], ["commit", "-qm", "x"]):
            subprocess.run(git + command, check=True)
        self.binary = self.root / "keepwake"
        self.binary.write_text("one")
        for s in bench.STOP_SIGNALS:  # main installs its own handlers
            self.addCleanup(signal.signal, s, signal.getsignal(s))

    def run_main(self, *extra, suite="cli", during=lambda: None, building=lambda: None, head=lambda: "abc"):
        out = self.root / f"out-{time.monotonic_ns()}"
        patched(self, bench, ROOT=self.root, load_per_cpu=lambda: 0.0, build_probe=lambda folder: ["probe"],
                build=lambda: building() or {"keepwake": self.binary}, refuse_running_session=lambda program: None,
                refuse_running_tray=lambda: None)
        patched(self, bench.install, installed=lambda root: f"pins of {root}")

        def run(b):
            self.mem_runs = b.args.mem_runs
            during()
        patched(self, bench.Bench, cli=run, tray=run)
        patched(self, gate, head=head)
        argv = ["bench.py", suite, "--tools", str(self.root), "--out", str(out), *extra]
        with mock.patch.object(sys, "argv", argv), contextlib.redirect_stdout(io.StringIO()), \
                contextlib.redirect_stderr(io.StringIO()):
            bench.main()
        return gate.Run(out).meta

    def test_a_built_binary_is_a_release_and_a_named_one_is_external(self):
        for extra, want in (((), "release"), (("--keepwake", str(self.binary)), "external")):
            with self.subTest(want):
                meta = self.run_main(*extra)
                self.assertEqual((meta["build"], meta["dirty"], meta.get("complete")), (want, "0", "1"))
                self.assertEqual(meta["sha256_keepwake"], bench.sha256(self.binary))
                self.assertEqual(meta["pins"], f"pins of {self.root}")

    def test_the_memory_runs_are_the_minimum_of_the_suite(self):
        tray = ("--tray", str(self.binary))
        for suite, extra, want in (("cli", (), 3), ("tray", tray, 30), ("cli", ("--mem-runs", "5"), 5),
                                   ("tray", (*tray, "--mem-runs", "5"), 5)):
            with self.subTest(suite=suite, want=want):
                self.run_main(*extra, suite=suite)
                self.assertEqual(self.mem_runs, want)

    def test_the_run_is_in_its_job_before_it_measures(self):
        order = []
        patched(self, bench, contain=lambda: order.append("job"))
        self.run_main(during=lambda: order.append("suite"))
        self.assertEqual(order, ["job", "suite"])

    def test_uncommitted_source_is_recorded(self):
        (self.root / "crates/new.rs").write_text("")
        self.assertEqual(self.run_main()["dirty"], "1")

    def test_sources_that_change_during_the_build_stop_the_run(self):
        commits = ["abc"]
        cases = {"another commit": lambda: commits.append("def"),
                 "another file": lambda: (self.root / "crates/new.rs").write_text("")}
        for name, change in cases.items():
            with self.subTest(name), self.assertRaisesRegex(SystemExit, "sources changed during the build"):
                self.run_main(building=change, head=lambda: commits[-1])
            self.assertEqual(list(self.root.glob("out-*")), [])

    def test_the_recorded_commit_is_read_before_the_build(self):
        order = []
        commits = iter(["abc", "abc", "later"])
        meta = self.run_main(building=lambda: order.append("build"),
                             head=lambda: order.append("head") or next(commits))
        self.assertEqual((order, meta["commit"]), (["head", "build", "head"], "abc"))

    def test_a_binary_that_changes_during_the_run_does_not_complete(self):
        with self.assertRaisesRegex(SystemExit, "a binary changed during the run"):
            self.run_main(during=lambda: self.binary.write_text("two"))
        [out] = self.root.glob("out-*")
        self.assertNotIn("complete", gate.Run(out).meta)


@unittest.skipUnless(POSIX, "the archive is the one for macOS and Linux")
class InstallTest(unittest.TestCase):
    """Only a finished install of the versions in versions.json can give a result."""

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve() / "tools"
        self.archive = Path(tmp.name) / "tool.tar.gz"
        program = Path(tmp.name) / "keepalive"
        program.write_text("keepalive")
        with tarfile.open(self.archive, "w:gz") as t:
            t.add(program, "keepalive")

    def install(self, sh=None, **names):
        def fake_sh(*command, **kwargs):
            for name in install.expected():
                path = install.paths(self.root)[name]
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(name)

        names = {"download": lambda pin, folder: self.archive, **names}
        with mock.patch.multiple(install, sh=sh or fake_sh, **names), contextlib.redirect_stdout(io.StringIO()):
            install.main(self.root)

    def refusal(self):
        with self.assertRaises(SystemExit) as refused:
            install.installed(self.root)
        self.assertIn("bench/install.py", str(refused.exception))
        return str(refused.exception)

    def test_a_finished_install_gives_its_versions(self):
        self.install()
        self.assertEqual(install.installed(self.root), install.pinned())

    def test_a_folder_without_a_usable_manifest_is_refused(self):
        self.install()
        manifest = self.root / install.MANIFEST
        for text in ("", "[]", "{}"):
            with self.subTest(text):
                manifest.write_text(text)
                self.assertIn("not a finished install", self.refusal())
        manifest.unlink()
        self.assertIn("not a finished install", self.refusal())

    def test_other_versions_are_refused(self):
        self.install()
        newer = {**install.PINS, "wakepy": {**install.PINS["wakepy"], "version": "9.9.9"}}
        with mock.patch.object(install, "PINS", newer):
            self.assertIn("other versions", self.refusal())

    def test_a_changed_or_missing_program_is_refused(self):
        for name in install.expected():
            for change in (lambda path: path.write_text("updated itself"), Path.unlink):
                with self.subTest(name):
                    self.install()
                    change(install.paths(self.root)[name])
                    self.assertIn(f"since the install: {name}.", self.refusal())

    def test_an_install_that_fails_leaves_no_manifest(self):
        def broken(*command, **kwargs):
            raise subprocess.CalledProcessError(1, command)

        self.install()
        with self.assertRaises(subprocess.CalledProcessError):
            self.install(sh=broken)
        self.assertIn("not a finished install", self.refusal())

    def test_a_wrong_checksum_leaves_no_manifest(self):
        self.install()
        pin = install.PINS["keepalive"][f"{install.OS}-{install.ARCH}"]
        (self.root / "downloads" / pin["url"].rsplit("/", 1)[1]).write_text("not the archive")
        with self.assertRaisesRegex(SystemExit, "has sha256"):
            self.install(download=install.download)
        self.assertIn("not a finished install", self.refusal())

    def test_a_second_install_replaces_every_program(self):
        def lazy_sh(*command, **kwargs):
            """cargo and pip keep a program that they already installed, unless a flag forces them."""
            for step, name, forced in (("cargo", "keepawake-rs", "--force" in command),
                                       ("pip", "wakepy", "--force-reinstall" in command),
                                       ("ditto", "keepingyouawake", True), ("meson", "caffeine-ng", True)):
                path = install.paths(self.root)[name]
                if step in command and (forced or not path.exists()):
                    path.parent.mkdir(parents=True, exist_ok=True)
                    path.write_text(name)

        self.install(sh=lazy_sh)
        first = install.programs(self.root)
        extra = self.root / "KeepingYouAwake.app/Contents/extra"
        for name in install.expected():
            install.paths(self.root)[name].write_text("changed")
        if install.OS == "macos":
            extra.write_text("left by an update")
        self.install(sh=lazy_sh)
        self.assertEqual(install.programs(self.root), first)
        self.assertFalse(extra.exists())

    def test_a_second_windows_install_starts_without_the_old_folders(self):
        def windows_sh(*command, **kwargs):
            """dotnet can refuse a tool that is there, and msiexec can keep a file of the same version."""
            if command[0] == "dotnet":
                (self.root / "wix").mkdir()
            for name in install.expected():
                path = install.paths(self.root)[name]
                if name != "powertoys-awake" or (command[0] == "msiexec" and not path.exists()):
                    path.parent.mkdir(parents=True, exist_ok=True)
                    path.write_text(name)
            if "burn" in command:
                (self.root / "burn").mkdir()
                (self.root / "burn/awake.msi").write_text("")

        with mock.patch.object(install, "OS", "windows"):
            self.install(sh=windows_sh)
            program = install.paths(self.root)["powertoys-awake"]
            program.write_text("changed")
            self.install(sh=windows_sh)
            self.assertEqual(program.read_text(), "powertoys-awake")

    def test_an_older_python_is_refused(self):
        for version, refused in ((3, 13, 18), True), ((3, 14, 0), False):
            for program in ("install", "bench"):
                with self.subTest(program, version=version):
                    code = f"import sys; sys.path[0] = {str(HERE)!r}; sys.version_info = {version}; import {program}"
                    done = subprocess.run([sys.executable, "-c", code], capture_output=True, text=True)
                    self.assertEqual("needs Python 3.14 or later" in done.stderr, refused, done.stderr)
                    self.assertEqual(done.returncode, int(refused))

    def test_a_run_does_not_start_without_an_install(self):
        self.root.mkdir()
        built = mock.Mock(side_effect=AssertionError("the run started"))
        for suite in ("cli", "tray"):
            with self.subTest(suite), mock.patch.object(bench, "build", built), \
                    mock.patch.object(sys, "argv", ["bench.py", suite, "--tools", str(self.root)]), \
                    self.assertRaisesRegex(SystemExit, "not a finished install"):
                bench.main()


class FakeKernel32:
    """Records the calls. `own` holds the PIDs that are in the job, `ended` the ones that have exited, and
    `errors` the Windows error of each PID that does not open."""

    def __init__(self, own=(), refuses="", ended=(), errors=(), failed=()):
        self.calls, self.own, self.refuses = [], own, refuses
        self.ended, self.errors, self.error, self.failed = ended, dict(errors), 0, failed

    def __getattr__(self, name):
        def call(*args):
            self.calls.append((name, args))
            if name == "IsProcessInJob":
                args[2]._obj.value = args[0].value in self.own
            if name == "WaitForSingleObject":
                return -1 if args[0].value in self.failed else 0 if args[0].value in self.ended else 258
            if name == "OpenProcess" and args[2] in self.errors:
                self.error = self.errors[args[2]]
                return 0
            return 0 if name == self.refuses else args[2] if name == "OpenProcess" else 7
        # The object of a function is the same for each use, as in ctypes.
        self.__dict__[name] = call
        return call

    def named(self, name):
        return [args for called, args in self.calls if called == name]


class JobTest(unittest.TestCase):
    """The Windows job against a stand-in for kernel32. It proves the calls, not what Windows does with them."""

    def job(self, **options):
        api = FakeKernel32(**options)
        with mock.patch.object(bench.ctypes, "WinDLL", lambda *a, **k: api, create=True), \
                mock.patch.object(bench.ctypes, "get_last_error", lambda: 5, create=True), \
                mock.patch.object(bench, "OS", "windows"), mock.patch.object(bench, "JOB", []):
            bench.contain()
            return bench.JOB[0], api

    def test_the_job_ends_with_this_process(self):
        job, api = self.job()
        (handle, kind, limits, size), = api.named("SetInformationJobObject")
        self.assertEqual((handle.value, kind, limits._obj.flags), (7, 9, 0x2000))
        if bench.ctypes.sizeof(bench.ctypes.c_void_p) == 8:
            self.assertEqual((size, bench.JobLimits.flags.offset, bench.JobLimits.io.offset), (144, 16, 64))
        self.assertEqual([a.value for a in api.named("AssignProcessToJobObject")[0]], [7, 7])
        self.assertEqual(api.named("CloseHandle"), [])

    def test_a_job_that_windows_refuses_stops_the_run(self):
        for name in ("CreateJobObjectW", "SetInformationJobObject", "AssignProcessToJobObject"):
            with self.subTest(name), self.assertRaisesRegex(OSError, "Windows error 5"):
                self.job(refuses=name)

    def test_only_a_process_of_the_run_is_ended(self):
        job, api = self.job(own={41})
        job.end(41)
        self.assertEqual([a[0].value for a in api.named("TerminateProcess")], [41])
        with self.assertRaisesRegex(bench.Failed, "not from this run"):
            job.end(42)
        self.assertEqual(len(api.named("TerminateProcess")), 1)
        self.assertEqual([a[0].value for a in api.named("CloseHandle")], [41, 42])
        api.refuses = "OpenProcess"
        with self.assertRaisesRegex(bench.Failed, "gone"):
            job.end(41)


class StillRunningTest(unittest.TestCase):
    """The Windows orphan check against the same stand-in."""

    def still_running(self, pids, **options):
        api = FakeKernel32(**options)
        dll = mock.Mock(return_value=api)
        with mock.patch.object(bench.ctypes, "WinDLL", dll, create=True), \
                mock.patch.object(bench.ctypes, "get_last_error", lambda: api.error, create=True):
            found = bench.still_running(pids)
        dll.assert_called_once_with("kernel32", use_last_error=True)
        self.assertEqual(api.OpenProcess.restype, bench.ctypes.c_void_p)
        return found, api

    def test_a_process_runs_until_its_handle_is_signalled(self):
        found, api = self.still_running({41, 42}, ended={42})
        self.assertEqual(found, {41})
        self.assertEqual({a[:2] for a in api.named("OpenProcess")}, {(0x100000, 0)})
        self.assertEqual(sorted(a[0].value for a in api.named("CloseHandle")), [41, 42])

    def test_a_failed_wait_counts_as_running(self):
        found, api = self.still_running({45}, failed={45})
        self.assertEqual(found, {45})
        self.assertEqual([a[0].value for a in api.named("CloseHandle")], [45])

    def test_only_a_pid_that_windows_does_not_know_is_gone(self):
        found, api = self.still_running({43, 44}, errors={43: 87, 44: 5})
        self.assertEqual(found, {44})
        self.assertEqual(api.named("CloseHandle"), [])

    def test_the_windows_orphan_check_starts_no_process(self):
        with mock.patch.object(bench, "OS", "windows"), \
                mock.patch.object(bench.subprocess, "Popen", side_effect=AssertionError("a child process")), \
                mock.patch.object(bench, "still_running", lambda pids: pids & {41}):
            self.assertEqual([bench.group_alive(0, {41, 42}), bench.group_alive(0, {42})], [True, False])


class BuildTest(unittest.TestCase):
    def cargo(self, *artifacts):
        lines = [{"reason": "compiler-artifact", "target": {"name": n, "kind": [k]}, "executable": e}
                 for n, k, e in artifacts] + [{"reason": "build-finished", "success": True}]
        return SimpleNamespace(stdout="".join(json.dumps(line) + "\n" for line in lines))

    def test_the_program_path_comes_from_cargo(self):
        said = self.cargo(("keepwake", "lib", None), ("keepwake", "bin", "/elsewhere/triple/keepwake"),
                          ("keepwake-tray", "bin", "/elsewhere/triple/keepwake-tray"))
        with mock.patch.object(bench.subprocess, "run", return_value=said) as run:
            self.assertEqual(bench.build(), {n: Path(f"/elsewhere/triple/{n}") for n in bench.BINARIES})
        self.assertTrue(any(a.startswith("--message-format=json") for a in run.call_args.args[0]))

    def test_a_program_that_cargo_does_not_report_stops_the_run(self):
        said = self.cargo(("keepwake", "bin", "/elsewhere/keepwake"))
        with mock.patch.object(bench.subprocess, "run", return_value=said), self.assertRaises(SystemExit):
            bench.build()


@unittest.skipUnless(POSIX, "a POSIX signal stands in for Ctrl+Break")
class WindowsBreakTest(unittest.TestCase):
    DRIVER = textwrap.dedent("""
        import os, signal, subprocess, sys
        sys.path.insert(0, sys.argv[1])
        signal.SIGBREAK = signal.SIGUSR1
        subprocess.CREATE_NEW_PROCESS_GROUP = 0
        import winprobe
        winprobe.held = lambda: False
        winprobe.bench.kill_tree = lambda pid: os.kill(pid, signal.SIGKILL)
        if sys.argv[2] == "during":
            start = subprocess.Popen
            def popen(*args, **kwargs):
                child = start(*args, **kwargs)
                while not (os.path.exists(sys.argv[-1]) and open(sys.argv[-1]).read().strip()):
                    pass
                os.kill(os.getpid(), signal.SIGUSR1)
                return child
            subprocess.Popen = popen
        winprobe.main(["active", "0", *sys.argv[3:]])
        """)

    def test_ctrl_break_stops_the_measured_tool(self):
        for when in ("after", "during"):
            with self.subTest(f"{when} the start"):
                self.stop_with_ctrl_break(when)

    def stop_with_ctrl_break(self, when):
        with tempfile.TemporaryDirectory() as tmp:
            pidfile = Path(tmp) / "pid"
            driver = subprocess.Popen([sys.executable, "-c", self.DRIVER, str(HERE), when, "/bin/sh", "-c",
                                       CleanupTest.STANDIN, str(pidfile)],
                                      stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            try:
                end = time.monotonic() + 8
                while time.monotonic() < end and not (pidfile.exists() and pidfile.read_text().strip()):
                    time.sleep(0.01)
                pid = int(pidfile.read_text())
                if when == "after":
                    driver.send_signal(signal.SIGUSR1)
                driver.wait(timeout=8)
                self.assertTrue(gone(pid), "the measured tool is still running")
            finally:
                if driver.poll() is None:
                    driver.kill()
                    driver.wait()


@unittest.skipUnless(POSIX, "the stand-in is a POSIX program")
class WindowsKillTest(unittest.TestCase):
    DRIVER = textwrap.dedent("""
        import os, subprocess, sys
        sys.path.insert(0, sys.argv[1])
        subprocess.CREATE_NEW_PROCESS_GROUP = 0
        import winprobe
        winprobe.bench.contain = lambda: print("contained")
        winprobe.bench.kill_tree = lambda pid: print("killed by number", pid)
        start = subprocess.Popen
        def popen(command, **kwargs):
            if command[0] == "/bin/sh":
                print("started")
            return start(command, **kwargs)
        subprocess.Popen = popen
        winprobe.held = lambda: os.path.exists(sys.argv[-1]) and os.path.getsize(sys.argv[-1]) > 0
        # A POSIX wait reports signal 9 as -9. Windows reports the code that os.kill gave.
        winprobe.KILLED = -9
        kill = os.kill
        os.kill = lambda pid, code: kill(pid, abs(code))
        tree = winprobe.bench.tree
        def look(pid):
            open(sys.argv[-1] + ".go", "w").close()
            if "GO" in os.environ:
                while b"Z" not in subprocess.check_output(["ps", "-o", "stat=", "-p", str(pid)]):
                    pass
            return tree(pid)
        winprobe.bench.tree = look
        winprobe.bench.still_running = lambda pids: pids & {p for p, _ in winprobe.bench.processes()}
        winprobe.main(["kill9", "0", *sys.argv[2:]])
        """)

    def test_a_child_that_outlives_its_tool_is_left_to_the_job(self):
        """Its number can belong to another program by then, so nothing is ended by number."""
        with tempfile.TemporaryDirectory() as tmp:
            pidfile = Path(tmp) / "pid"
            script = 'sleep 300 & echo $! > "$0"; wait'
            out = subprocess.run([sys.executable, "-c", self.DRIVER, str(HERE), "/bin/sh", "-c", script, str(pidfile)],
                                 capture_output=True, text=True, timeout=30)
            left = int(pidfile.read_text())
            self.addCleanup(gone, left, 0)
            self.assertEqual(out.stdout.splitlines()[:2], ["contained", "started"], out)
            self.assertNotIn("killed by number", out.stdout)
            self.assertIn("orphans=1", out.stdout)

    def test_a_tool_that_ended_before_the_kill_gives_no_sample(self):
        with tempfile.TemporaryDirectory() as tmp:
            script = 'echo held > "$0"; until [ -e "$0.go" ]; do sleep 0.05; done'
            out = subprocess.run([sys.executable, "-c", self.DRIVER, str(HERE), "/bin/sh", "-c", script, f"{tmp}/pid"],
                                 env={**os.environ, "GO": "1"}, capture_output=True, text=True, timeout=30).stdout
        self.assertEqual(out.splitlines()[2:], ["error=exited-early"])


@unittest.skipUnless(POSIX, "probe.c is for macOS and Linux")
class LogindTest(unittest.TestCase):
    """The logind branch of probe.c against a stand-in for libsystemd."""

    @classmethod
    def setUpClass(cls):
        cls.tmp = tempfile.TemporaryDirectory()
        cls.addClassCleanup(cls.tmp.cleanup)
        cls.probe = str(Path(cls.tmp.name) / "probe")
        fake = HERE / "fake_logind"
        subprocess.run(["cc", "-DFAKE_LOGIND", "-I", str(fake), str(HERE / "probe.c"), str(fake / "sd-bus.c"),
                        "-o", cls.probe], check=True)

    def run_probe(self, *args, locks="", **env):
        path = Path(self.tmp.name) / f"locks-{time.monotonic_ns()}"
        path.write_text(locks)
        command = [a.replace("LOCKS", str(path)) for a in args]
        return subprocess.run([self.probe, *command], env={**os.environ, "FAKE_LOCKS": str(path), **env},
                              capture_output=True, text=True, timeout=30).stdout.split()

    def dead_pid(self):
        child = subprocess.Popen(["/usr/bin/true"])
        child.wait()
        return child.pid

    def test_a_lock_of_the_group_counts_by_what_it_blocks(self):
        mine = os.getpid()
        self.assertEqual(self.run_probe("held", str(os.getpgrp()), locks=f"sleep:idle {mine}\n"), ["held=3"])
        self.assertEqual(self.run_probe("held", str(os.getpgrp()), locks=f"idle {mine}\n"), ["held=2"])

    def test_each_desktop_service_is_asked_by_its_own_name(self):
        for service in ("org.gnome.SessionManager", "org.freedesktop.PowerManagement"):
            with self.subTest(service):
                self.assertEqual(self.run_probe("held", "0", FAKE_DESKTOP=service), [f"held={bench.DESKTOP}"])
        self.assertEqual(self.run_probe("held", "0", FAKE_DESKTOP="another service"), ["held=0"])

    def test_a_lock_of_a_dead_process_is_reported(self):
        locks = f"sleep:idle {self.dead_pid()}\n"
        self.assertEqual(self.run_probe("held", "0", locks=locks), [f"held={bench.ORPHAN_LOCK}"])
        self.assertEqual(self.run_probe("active", "0", "/bin/sleep", "20", locks=locks), ["error=baseline-busy"])

    def test_a_dead_lock_that_appears_later_does_not_stop_the_clock(self):
        take = 'echo "sleep:idle $1" > "$0" && exec sleep 20'
        out = self.run_probe("active", "0", "/bin/sh", "-c", take, "LOCKS", str(self.dead_pid()))
        self.assertEqual(out, ["error=timeout"])

    def test_a_lock_that_outlives_its_dead_process_is_a_leak_and_an_orphan(self):
        take = 'echo "sleep:idle $$" > "$0" && exec sleep 20'
        out = self.run_probe("kill9", "3", "/bin/sh", "-c", take, "LOCKS")
        self.assertIn("leaked=1", out)
        self.assertIn("orphans=1", out)

    def test_a_tool_that_ended_before_the_kill_gives_no_sample(self):
        """Its child still holds the block, and the tool ends between the look at the block and the kill."""
        take = 'sleep 20 & echo "sleep:idle $!" > "$0"; until [ -e "$FAKE_END" ]; do sleep 0.01; done; '
        for end in ("exit 0", "kill -TERM $$"):
            with self.subTest(end):
                out = self.run_probe("kill9", "3", "/bin/sh", "-c", take + end, "LOCKS",
                                     FAKE_END=f"{self.tmp.name}/end-{time.monotonic_ns()}")
                self.assertEqual(out, ["error=exited-early"])

    def test_a_tool_that_ends_at_once_gives_no_sample(self):
        self.assertEqual(self.run_probe("kill9", "0", "/usr/bin/true"), ["error=exited-early"])


FAKE_KEEPWAKE = """\
#!{python}
import os, signal, subprocess, sys
from pathlib import Path
state = Path(os.environ["HOME"]) / "session.pid"
def session():
    try:
        pid = int(state.read_text())
        os.kill(pid, 0)
        return pid
    except (OSError, ValueError):
        return None
if sys.argv[1] == "status":
    sys.exit(0 if session() else 3)
if sys.argv[1] == "stop":
    if os.environ.get("STOP_FAILS"):
        sys.exit("The session does not answer.")
    if session():
        os.kill(session(), signal.SIGKILL)
    sys.exit(0 if session() is None else 3)
assert sys.argv[1:] == ["start", "1h", "-b"], sys.argv
# A detached session is nobody's child once the front process exits.
child = subprocess.Popen(["sleep", "300"], start_new_session=True, stdin=subprocess.DEVNULL,
                         stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
state.write_text(str(child.pid))
if os.environ.get("ANOTHER_STARTS"):
    print(f"A session already runs (pid {{child.pid}}). Run 'keepwake stop' first.", file=sys.stderr)
    sys.exit(4)
print(f"Awake in the background for 1h (pid {{child.pid}}). Run 'keepwake stop' to end.")
"""


@unittest.skipUnless(POSIX, "the stand-in is a POSIX script")
class BackgroundKillTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.home = Path(tmp.name)
        fake = self.home / "keepwake"
        fake.write_text(FAKE_KEEPWAKE.format(python=sys.executable))
        fake.chmod(0o755)
        self.tool = {"cmd": [str(fake), "start", "1h"], "need": 1, "env": {**os.environ, "HOME": str(self.home)}}
        self.bench = bench.Bench.__new__(bench.Bench)
        self.bench.out = bench.Out(self.home / "results")
        self.addCleanup(self.bench.out.file.close)

    def alive(self):
        try:
            os.kill(int((self.home / "session.pid").read_text()), 0)
            return True
        except (OSError, ValueError):
            return False

    def run_kill(self, holds):
        self.bench.holds = holds
        self.bench.kill9_background(self.tool)
        return (self.home / "results/samples.tsv").read_text()

    def test_a_clean_session_records_no_leak(self):
        rows = self.run_kill(lambda pid, env: int(bool(pid) and self.alive()))
        for metric in ("kill9_leaked", "kill9_orphans"):
            self.assertIn(f"{metric}\t{gate.BACKGROUND}\t0\n", rows)
        self.assertFalse(self.alive())

    def test_a_block_that_stays_is_a_leak(self):
        rows = self.run_kill(lambda pid, env: int(bool(pid)))
        self.assertIn(f"kill9_leaked\t{gate.BACKGROUND}\t1\n", rows)

    def test_a_lock_of_a_dead_process_is_an_orphan(self):
        rows = self.run_kill(lambda pid, env: 0 if not pid else 1 if self.alive() else bench.ORPHAN_LOCK)
        self.assertIn(f"kill9_leaked\t{gate.BACKGROUND}\t1\n", rows)
        self.assertIn(f"kill9_orphans\t{gate.BACKGROUND}\t1\n", rows)

    def test_a_session_without_a_block_is_stopped_and_not_measured(self):
        with self.assertRaises(bench.Failed):
            self.run_kill(lambda pid, env: 0)
        # The system removes a killed process a moment later.
        self.assertTrue(gone(int((self.home / "session.pid").read_text())))

    def test_a_session_that_does_not_stop_on_request_is_ended(self):
        self.tool["env"]["STOP_FAILS"] = "1"
        with self.assertRaises(bench.Failed):
            self.run_kill(lambda pid, env: 0)
        self.assertTrue(gone(int((self.home / "session.pid").read_text())))

    def test_a_session_that_another_program_starts_is_left_alone(self):
        self.tool["env"]["ANOTHER_STARTS"] = "1"
        with self.assertRaisesRegex(bench.Failed, "already runs"):
            self.run_kill(lambda pid, env: 0)
        self.addCleanup(lambda: gone(int((self.home / "session.pid").read_text()), 0))
        self.assertTrue(self.alive())

    def test_a_stop_signal_during_the_start_ends_the_session(self):
        def run(command, real=subprocess.run, **options):
            done = real(command, **options)
            if command[-1] == "-b":
                signal.raise_signal(signal.SIGTERM)
            return done

        self.addCleanup(signal.signal, signal.SIGTERM, signal.signal(signal.SIGTERM, lambda *_: sys.exit(1)))
        with mock.patch.object(bench.subprocess, "run", run), self.assertRaises(SystemExit):
            self.run_kill(lambda pid, env: int(bool(pid)))
        self.assertTrue(gone(int((self.home / "session.pid").read_text())))

    def test_a_session_that_does_not_end_is_an_error(self):
        patched(self, bench, end_session=lambda group, pids: False)
        self.addCleanup(lambda: gone(int((self.home / "session.pid").read_text()), 0))
        with self.assertRaises(bench.Failed), contextlib.redirect_stderr(io.StringIO()):
            self.run_kill(lambda pid, env: 0)
        self.assertIn("does not end", (self.home / "results/samples.tsv").read_text())

    def test_a_session_that_already_runs_is_left_alone(self):
        subprocess.run([*self.tool["cmd"], "-b"], env=self.tool["env"], check=True, capture_output=True)
        self.addCleanup(subprocess.run, [self.tool["cmd"][0], "stop"], env=self.tool["env"])
        with self.assertRaises(bench.Failed):
            self.run_kill(lambda pid, env: 0)
        self.assertTrue(self.alive())


@unittest.skipUnless(POSIX, "the stand-in is a shell script")
class RunningSessionTest(unittest.TestCase):
    def refusal(self, script):
        with tempfile.TemporaryDirectory() as folder:
            program = Path(folder) / "keepwake"
            program.write_text(f"#!/bin/sh\n[ \"$1\" = status ] || exit 9\n{script}\n")
            program.chmod(0o755)
            try:
                bench.refuse_running_session(program)
            except SystemExit as stop:
                return str(stop)
        return None

    def test_a_run_starts_only_without_a_session(self):
        self.assertIsNone(self.refusal("echo 'Not running.'; exit 3"))
        self.assertIn("keepwake stop", self.refusal("echo 'Running (pid 7)'"))
        self.assertIn("It hangs.", self.refusal("echo 'It hangs.' >&2; exit 1"))
        with self.assertRaises(SystemExit):
            bench.refuse_running_session(Path("/nonexistent/keepwake"))


@unittest.skipUnless(POSIX, "the check runs only on Linux and needs flock")
class RunningTrayTest(unittest.TestCase):
    def test_a_run_starts_only_without_a_tray(self):
        import fcntl
        with tempfile.TemporaryDirectory() as parent, mock.patch.object(bench, "OS", "linux"):
            bench.refuse_running_tray(parent)
            folder = Path(parent) / f"keepwake-{os.getuid()}"
            folder.mkdir()
            with open(folder / bench.TRAY_LOCK, "wb") as lock:
                bench.refuse_running_tray(parent)
                fcntl.flock(lock, fcntl.LOCK_EX)
                with self.assertRaisesRegex(SystemExit, "Quit it"):
                    bench.refuse_running_tray(parent)

    def test_the_lock_is_where_the_tray_makes_it(self):
        for path, line in (("keepwake/src/platform/linux/mod.rs", f'SHARED_DIR: &str = "{bench.STATE_PARENT}";'),
                           ("keepwake/src/platform/linux/mod.rs", 'APP: &str = "keepwake";'),
                           ("keepwake-tray/src/main.rs", f'TRAY_LOCK: &str = "{bench.TRAY_LOCK}";')):
            self.assertIn(line, (bench.ROOT / "crates" / path).read_text(encoding="utf-8"))


if __name__ == "__main__":
    unittest.main()
