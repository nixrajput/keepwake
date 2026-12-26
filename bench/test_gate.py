"""Run: python3 -m unittest discover -s bench. All numbers here are made up."""
import io
import json
import tempfile
import unittest
from contextlib import redirect_stdout
from pathlib import Path
from unittest import mock

import gate
import install

COMMIT = "c0ffee"
# The gate lines, in the order the gate prints them.
MEM, ACTIVE, WAKEUPS, CSW, KILL9, TRAY = range(6)
BACKGROUND = "keepwake -b"
LOAD_PHASES = {"cli": ("start", "active", "kill9", "mem", "idle"), "tray": ("start", "mem", "idle")}


def run_dir(root, suite, os_name="macos", keepwake=10, meta=None, values=None, drop=(), extra=()):
    """One synthetic results folder. `keepwake` is its value for every metric; rivals score 20.

    `meta` overrides header rows (None deletes one) and `values` replaces the samples of (metric, tool).
    """
    d = Path(root) / f"{os_name}-{suite}"
    d.mkdir()
    header = {"os": os_name, "suite": suite, "idle_secs": 600, "complete": 1, "build": "release",
              "commit": COMMIT, "dirty": 0, "keepwake_args": "start 1h",
              "pins": json.dumps({k: v["version"] for k, v in install.PINS.items()}),
              "sha256_keepwake": "aa", "sha256_keepwake-tray": "bb",
              "subject_version": "keepwake 0.1.0" if suite == "cli" else "keepwake-tray", **(meta or {})}
    samples = {("load", phase): [0.1, 0.1] for phase in LOAD_PHASES[suite]}
    if suite == "cli":
        tools = {"keepwake": keepwake, gate.OS_TOOL[os_name]: 10}
        tools.update({t: 20 for t in gate.THIRD_PARTY})
        for tool, value in tools.items():
            samples["active_ms", tool] = [value] * 30
            samples["mem_kb", tool] = [value] * 3
            samples["idle_wakeups", tool] = [value] * 3
            samples["idle_csw", tool] = [value] * 3
        for tool in ("keepwake", BACKGROUND):
            samples["kill9_leaked", tool] = [0] * 10
            samples["kill9_orphans", tool] = [0] * 10
    else:
        samples["tray_mem_kb", "keepwake-tray"] = [keepwake] * gate.MIN_SAMPLES["tray_mem_kb"]
        samples["tray_mem_kb", gate.TRAY_RIVAL[os_name]] = [20] * gate.MIN_SAMPLES["tray_mem_kb"]
    samples.update(values or {})
    rows = [("meta", k, v) for k, v in header.items() if v is not None]
    rows += [(m, t, v) for (m, t), got in samples.items() if (m, t) not in drop for v in got]
    rows += list(extra)
    (d / "samples.tsv").write_text("".join("\t".join(map(str, r)) + "\n" for r in rows))
    return str(d)


class GateTest(unittest.TestCase):
    def setUp(self):
        patch = mock.patch.object(gate, "head", lambda: COMMIT, create=True)
        patch.start()
        self.addCleanup(patch.stop)

    def gate(self, cli={}, tray={}, suites=("cli", "tray"), args=("--os", "macos")):
        with tempfile.TemporaryDirectory() as root:
            opts = {"cli": cli, "tray": tray}
            dirs = [run_dir(root, s, **opts[s]) for s in suites]
            out = io.StringIO()
            with redirect_stdout(out):
                code = gate.main([*dirs, *args])
            return code, out.getvalue()

    def verdicts(self, out):
        return [line.split()[0] + ("" if not line.startswith("NO ") else " DATA")
                for line in out.splitlines() if line.startswith(("PASS ", "FAIL ", "NO DATA "))]

    def assert_why(self, out, lines, why):
        """A line can get its verdict for another reason than the one that a test is about."""
        got = [line for line in out.splitlines() if line.startswith(("PASS ", "FAIL ", "NO DATA "))]
        for line in lines:
            self.assertIn(why, got[line])

    def expect(self, lines, verdict, why="", **runs):
        """These lines get `verdict` and say `why`, every other line passes."""
        code, out = self.gate(**runs)
        want = ["PASS"] * 6
        for line in lines:
            want[line] = verdict
        self.assertEqual((code, self.verdicts(out)), (int(bool(lines)), want), out)
        self.assert_why(out, lines, why)

    def test_good_data_passes_every_line(self):
        self.expect([], "PASS")

    def test_worse_keepwake_fails(self):
        self.expect([MEM, ACTIVE, WAKEUPS, CSW, TRAY], "FAIL", cli={"keepwake": 30}, tray={"keepwake": 30})

    def test_tie_with_a_third_party_fails_but_tie_with_tray_passes(self):
        self.expect([MEM, ACTIVE, WAKEUPS, CSW], "FAIL", cli={"keepwake": 20}, tray={"keepwake": 20})

    def test_one_more_wakeup_than_the_os_tool_fails(self):
        self.expect([WAKEUPS], "FAIL", cli={"values": {("idle_wakeups", "keepwake"): [11] * 3}})

    def test_the_median_of_three_idle_windows_decides_without_a_tolerance(self):
        # The OS tool has 10 in each window.
        cases = [([10, 10, 10], "PASS"), ([11, 11, 11], "FAIL"), ([10, 10, 99], "PASS"), ([0, 11, 11], "FAIL"),
                 ([10, 10], "NO DATA")]
        for metric, line in (("idle_wakeups", WAKEUPS), ("idle_csw", CSW)):
            for windows, verdict in cases:
                with self.subTest(metric=metric, windows=windows):
                    self.expect([] if verdict == "PASS" else [line], verdict,
                                why="has 2 samples, needs 3" if verdict == "NO DATA" else "",
                                cli={"values": {(metric, "keepwake"): windows}})
        self.expect([CSW], "NO DATA", why="caffeinate idle_csw has 2 samples, needs 3",
                    cli={"values": {("idle_csw", "caffeinate"): [10, 10]}})

    def test_one_low_outlier_does_not_hide_a_slow_median(self):
        for metric, count, line in (("active_ms", 30, ACTIVE), ("mem_kb", 3, MEM)):
            with self.subTest(metric):
                self.expect([line], "FAIL", cli={"values": {(metric, "keepwake"): [1] + [30] * (count - 1)}})

    def test_one_sample_too_few_never_passes(self):
        cli = [("active_ms", "keepwake", 29, ACTIVE), ("active_ms", "wakepy", 29, ACTIVE),
               ("mem_kb", "keepwake", 2, MEM), ("kill9_leaked", "keepwake", 9, KILL9),
               ("kill9_orphans", "keepwake", 9, KILL9), ("kill9_leaked", BACKGROUND, 9, KILL9),
               ("kill9_orphans", BACKGROUND, 9, KILL9)]
        for metric, tool, count, line in cli:
            with self.subTest(f"{tool} {metric}"):
                value = 0 if line == KILL9 else 10
                self.expect([line], "NO DATA", why=f"{tool} {metric} has {count} samples, needs {count + 1}",
                            cli={"values": {(metric, tool): [value] * count}})
        need = gate.MIN_SAMPLES["tray_mem_kb"]
        self.expect([TRAY], "NO DATA", why=f"has {need - 1} samples, needs {need}",
                    tray={"values": {("tray_mem_kb", "keepwake-tray"): [10] * (need - 1)}})
        self.expect([WAKEUPS, CSW], "NO DATA", why="idle window was 599 s", cli={"meta": {"idle_secs": 599}})

    def test_impossible_values_never_pass(self):
        positive = [("cli", "active_ms", "keepwake", ACTIVE), ("cli", "mem_kb", "keepwake", MEM),
                    ("cli", "mem_kb", "keepalive", MEM), ("tray", "tray_mem_kb", "keepwake-tray", TRAY)]
        cases = [(*case, bad) for case in positive for bad in (0, -500, "-inf", "inf", "nan", "x")]
        cases += [("cli", m, "keepwake", line, bad) for m, line in (("idle_wakeups", WAKEUPS), ("idle_csw", CSW))
                  for bad in (-1, "-inf", "nan")]
        cases += [("cli", m, t, KILL9, bad) for m in ("kill9_leaked", "kill9_orphans")
                  for t in ("keepwake", BACKGROUND) for bad in (2, 0.5, -1, "nan")]
        for suite, metric, tool, line, bad in cases:
            with self.subTest(f"{tool} {metric} {bad}"):
                count = gate.MIN_SAMPLES[metric]  # one less would give NO DATA for the count
                self.expect([line], "NO DATA", why=f"{tool} {metric} has a value that no measurement can give",
                            **{suite: {"values": {(metric, tool): [bad] * count}}})

    def test_one_leak_or_orphan_fails(self):
        for metric in ("kill9_leaked", "kill9_orphans"):
            for tool in ("keepwake", BACKGROUND):
                with self.subTest(f"{tool} {metric}"):
                    self.expect([KILL9], "FAIL", cli={"extra": [(metric, tool, 1)]})

    def test_missing_data_never_passes(self):
        cases = {
            "rival samples gone": ({"drop": [("active_ms", "wakepy")]}, [ACTIVE], "has 0 samples"),
            "a probe error": ({"extra": [("error", "keepalive", "active_ms: timeout")]}, [ACTIVE],
                              "keepalive active_ms had errors: timeout"),
            "no OS tool wakeups": ({"drop": [("idle_wakeups", "caffeinate")]}, [WAKEUPS], "has 0 samples"),
            "no context switches": ({"drop": [("idle_csw", "keepwake")]}, [CSW], "has 0 samples"),
            "junk idle window": ({"meta": {"idle_secs": "x"}}, [WAKEUPS, CSW], "idle window was 0 s"),
            "no kill9 rows": ({"drop": [("kill9_leaked", "keepwake")]}, [KILL9], "has 0 samples"),
            "no background kill9": ({"drop": [("kill9_leaked", BACKGROUND)]}, [KILL9], "has 0 samples"),
        }
        for name, (cli, lines, why) in cases.items():
            with self.subTest(name):
                self.expect(lines, "NO DATA", why=why, cli=cli)

    def test_a_run_that_is_not_this_build_never_passes(self):
        cases = {
            "stand-in binary": ({"subject_version": "wakespike 0.1.0"}, "did not measure keepwake"),
            "unfinished": ({"complete": None}, "did not finish"),
            "not built by bench.py": ({"build": "external"}, "did not build"),
            "no build row": ({"build": None}, "did not build"),
            "another commit": ({"commit": "0ld"}, "not from a clean tree at the commit"),
            "no commit": ({"commit": None}, "not from a clean tree at the commit"),
            "uncommitted changes": ({"dirty": 1}, "not from a clean tree at the commit"),
            "old pins": ({"pins": json.dumps({"wakepy": "0.1"})}, "other competitor versions"),
            "other arguments": ({"keepwake_args": "start -d 1h"}, "did not start keepwake with"),
            "no binary hash": ({"sha256_keepwake": None}, "no binary hash"),
        }
        for name, (meta, why) in cases.items():
            with self.subTest(name):
                code, out = self.gate(cli={"meta": meta}, suites=("cli",))
                self.assertEqual((code, self.verdicts(out)), (1, ["NO DATA"] * 6), out)
                self.assert_why(out, [MEM, ACTIVE, WAKEUPS, CSW, KILL9], why)

    def test_cli_and_tray_of_two_builds_never_pass(self):
        for key in ("sha256_keepwake", "sha256_keepwake-tray"):
            with self.subTest(key):
                self.expect([MEM, ACTIVE, WAKEUPS, CSW, KILL9, TRAY], "NO DATA", why="different builds",
                            tray={"meta": {key: "other"}})

    def test_a_loaded_machine_gives_no_result(self):
        lines = {"cli": [MEM, ACTIVE, WAKEUPS, CSW, KILL9], "tray": [TRAY]}
        for suite, phases in LOAD_PHASES.items():
            for phase in phases:
                for name, (why, run) in {
                    # 0.26 is literal, so that a looser limit in the gate fails here.
                    "high once": ("the machine was loaded", {"values": {("load", phase): [0.1, 0.26, 0.1]}}),
                    "never recorded": ("no usable load record", {"drop": [("load", phase)]}),
                    "junk": ("no usable load record", {"values": {("load", phase): ["nan"]}}),
                    "negative": ("no usable load record", {"values": {("load", phase): [-1]}}),
                }.items():
                    with self.subTest(f"{suite} {phase} {name}"):
                        self.expect(lines[suite], "NO DATA", why=why, **{suite: run})
                with self.subTest(f"{suite} {phase} at the limit"):
                    self.expect([], "PASS", **{suite: {"values": {("load", phase): [0.25]}}})

    def test_tray_memory_just_above_the_rival_fails(self):
        self.expect([TRAY], "FAIL", tray={"keepwake": 20.001})

    def test_a_repeated_header_is_refused(self):
        for row in (("meta", "complete", 1), ("meta", "commit", COMMIT), ("meta", "os", "macos")):
            with self.subTest(row), self.assertRaises(SystemExit) as refused:
                self.gate(cli={"extra": [row]})
            self.assertIn(row[1], str(refused.exception))

    def test_missing_suite_or_os_never_passes(self):
        code, out = self.gate(suites=("cli",))
        self.assertEqual((code, self.verdicts(out)[TRAY]), (1, "NO DATA"), out)
        code, out = self.gate(args=())
        self.assertEqual((code, self.verdicts(out).count("NO DATA")), (1, 12), out)

    def test_two_runs_of_one_suite_are_refused(self):
        with tempfile.TemporaryDirectory() as root, tempfile.TemporaryDirectory() as other:
            dirs = [run_dir(root, "cli"), run_dir(other, "cli")]
            with self.assertRaisesRegex(SystemExit, "two macos cli runs"):
                gate.main(dirs)


if __name__ == "__main__":
    unittest.main()
