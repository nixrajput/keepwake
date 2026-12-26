#!/usr/bin/env python3
"""Turn raw benchmark data into a table and a verdict for each gate line.

usage: gate.py RESULTS_DIR... [--os macos|linux|windows]

Without --os, all three systems must have data. Exit 0 only if every line passes.
A run counts only if bench.py built it from the commit that is checked out here.
"""
import argparse
import math
import statistics
import subprocess
import sys
from pathlib import Path

import install

OSES = ("macos", "linux", "windows")
THIRD_PARTY = ("keepawake-rs", "keepalive", "wakepy")
OS_TOOL = {"macos": "caffeinate", "linux": "systemd-inhibit", "windows": "powertoys-awake"}
TRAY_RIVAL = {"macos": "keepingyouawake", "linux": "caffeine-ng", "windows": "powertoys-awake"}
# The name of the kill -9 runs against a session started with -b.
BACKGROUND = "keepwake -b"
KEEPWAKE_ARGS = "start 1h"
MIN_SAMPLES = {"active_ms": 30, "mem_kb": 3, "tray_mem_kb": 30, "idle_wakeups": 3, "idle_csw": 3,
               "kill9_leaked": 10, "kill9_orphans": 10}
MIN_IDLE_SECS = 600
# Load per CPU (1-minute average). A busy machine hides idle wakeups, so it gives no result.
MAX_LOAD_PER_CPU = 0.25
SHA_KEYS = ("sha256_keepwake", "sha256_keepwake-tray")
# Each phase of a run that gives a gated number records its load.
LOAD_PHASES = {"cli": ("start", "active", "kill9", "mem", "idle"), "tray": ("start", "mem", "idle")}


def positive(value):
    return value > 0


def not_negative(value):
    return value >= 0


def flag(value):
    return value in (0, 1)


# What a real measurement can look like. Anything else, and any value that is not finite, is no data.
VALID = {"active_ms": positive, "mem_kb": positive, "tray_mem_kb": positive, "idle_wakeups": not_negative,
         "idle_csw": not_negative, "kill9_leaked": flag, "kill9_orphans": flag, "load": not_negative}
TEXT_METRICS = ("bad_input", "second_instance")


class Run:
    def __init__(self, folder):
        self.meta, self.values, self.errors = {}, {}, {}
        for line in (Path(folder) / "samples.tsv").read_text(encoding="utf-8").splitlines():
            metric, tool, value = line.split("\t", 2)
            if metric == "meta":
                if tool in self.meta:  # two runs in one file would add their samples up
                    sys.exit(f"gate: {folder} has two '{tool}' headers. Give one results folder per run.")
                self.meta[tool] = value
            elif metric == "error":
                name, message = value.split(": ", 1)
                self.errors.setdefault((name, tool), []).append(message)
            elif metric not in TEXT_METRICS:
                try:
                    number = float(value)
                except ValueError:
                    number = math.nan
                self.values.setdefault((metric, tool), []).append(number)


class NoData(Exception):
    pass


def head():
    """The commit that is checked out next to this script, or "" if git cannot tell."""
    return subprocess.run(["git", "-C", str(Path(__file__).resolve().parent), "rev-parse", "HEAD"],
                          capture_output=True, text=True).stdout.strip()


def valid(metric, values):
    return all(math.isfinite(v) and VALID[metric](v) for v in values)


def build_of(run):
    return [run.meta.get(key) for key in ("commit", *SHA_KEYS)]


def check_run(run, suite):
    """Refuses a whole run that does not measure this build on a quiet machine."""
    if run is None:
        raise NoData(f"no {suite} run")
    if run.meta.get("complete") != "1":
        raise NoData(f"the {suite} run did not finish")
    expected = "keepwake " if suite == "cli" else "keepwake-tray"
    if not run.meta.get("subject_version", "").startswith(expected):
        raise NoData(f"the {suite} run did not measure {expected.strip()}")
    if run.meta.get("build") != "release":
        raise NoData(f"the {suite} run used a binary that bench.py did not build")
    if not run.meta.get("commit") or run.meta["commit"] != head() or run.meta.get("dirty") != "0":
        raise NoData(f"the {suite} run is not from a clean tree at the commit checked out here")
    if not all(run.meta.get(key) for key in SHA_KEYS):
        raise NoData(f"the {suite} run records no binary hash")
    if run.meta.get("pins") != install.pinned():
        raise NoData(f"the {suite} run used other competitor versions than versions.json")
    if suite == "cli" and run.meta.get("keepwake_args") != KEEPWAKE_ARGS:
        raise NoData(f"the {suite} run did not start keepwake with '{KEEPWAKE_ARGS}'")
    for phase in LOAD_PHASES[suite]:
        load = run.values.get(("load", phase), [])
        if not load or not valid("load", load):
            raise NoData(f"the {suite} run has no usable load record for '{phase}'")
        if max(load) > MAX_LOAD_PER_CPU:
            raise NoData(f"the machine was loaded in the {suite} run: {max(load):.2f} per CPU at '{phase}', "
                         f"limit {MAX_LOAD_PER_CPU}")


def samples(run, suite, metric, tool):
    check_run(run, suite)
    if (metric, tool) in run.errors:
        raise NoData(f"{tool} {metric} had errors: {run.errors[metric, tool][0]}")
    got = run.values.get((metric, tool), [])
    if len(got) < MIN_SAMPLES[metric]:
        raise NoData(f"{tool} {metric} has {len(got)} samples, needs {MIN_SAMPLES[metric]}")
    if not valid(metric, got):
        raise NoData(f"{tool} {metric} has a value that no measurement can give")
    return got


def below_all(run, metric):
    mine = statistics.median(samples(run, "cli", metric, "keepwake"))
    rivals = {t: statistics.median(samples(run, "cli", metric, t)) for t in THIRD_PARTY}
    detail = ", ".join(f"{t} {v:g}" for t, v in rivals.items())
    return mine < min(rivals.values()), f"keepwake {mine:g}; {detail}"


def idle(run, metric, os_tool):
    mine = statistics.median(samples(run, "cli", metric, "keepwake"))
    theirs = statistics.median(samples(run, "cli", metric, os_tool))
    try:
        secs = int(run.meta.get("idle_secs", ""))
    except ValueError:
        secs = 0
    if secs < MIN_IDLE_SECS:
        raise NoData(f"idle window was {secs} s, needs {MIN_IDLE_SECS} s")
    return mine <= theirs, f"keepwake {mine:g}; {os_tool} {theirs:g} in {secs} s"


def kill9(run):
    ok, detail = True, []
    for tool in ("keepwake", BACKGROUND):
        leaked = samples(run, "cli", "kill9_leaked", tool)
        orphans = samples(run, "cli", "kill9_orphans", tool)
        ok &= not any(leaked) and not any(orphans)
        detail.append(f"{tool}: {sum(map(bool, leaked))} leaks, {sum(map(bool, orphans))} orphans "
                      f"in {len(leaked)} kills")
    return ok, "; ".join(detail)


def tray_memory(run, rival):
    mine = statistics.median(samples(run, "tray", "tray_mem_kb", "keepwake-tray"))
    theirs = statistics.median(samples(run, "tray", "tray_mem_kb", rival))
    return mine <= theirs, f"keepwake-tray {mine:g} KB; {rival} {theirs:g} KB"


def lines(os_name, cli, tray):
    os_tool, rival = OS_TOOL[os_name], TRAY_RIVAL[os_name]
    yield "CLI memory below every third-party tool", lambda: below_all(cli, "mem_kb")
    yield "CLI active sooner than every third-party tool", lambda: below_all(cli, "active_ms")
    yield f"CLI idle wakeups not above {os_tool}", lambda: idle(cli, "idle_wakeups", os_tool)
    yield f"CLI idle context switches not above {os_tool}", lambda: idle(cli, "idle_csw", os_tool)
    yield "CLI leaves nothing after kill -9", lambda: kill9(cli)
    yield f"tray idle memory at or below {rival}", lambda: tray_memory(tray, rival)


def table(os_name, suite, run):
    print(f"\n## {os_name} {suite}: median p95 min (n)")
    for key, value in sorted(run.meta.items()):
        print(f"# {key}: {value}")
    for (metric, tool), got in sorted(run.values.items()):
        got = sorted(got)
        p95 = got[min(len(got) - 1, int(len(got) * 0.95 + 0.999) - 1)]
        print(f"{metric:16} {tool:18} {statistics.median(got):g} {p95:g} {got[0]:g} ({len(got)})")
    for (metric, tool), messages in sorted(run.errors.items()):
        print(f"{metric:16} {tool:18} {len(messages)} errors, first: {messages[0]}")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("dirs", nargs="+")
    parser.add_argument("--os", choices=OSES)
    args = parser.parse_args(argv)

    runs = {}
    for folder in args.dirs:
        run = Run(folder)
        key = run.meta.get("os"), run.meta.get("suite")
        # Merging two runs would compare tools that were not interleaved.
        if key in runs:
            sys.exit(f"gate: two {key[0]} {key[1]} runs. Give one results folder per system and suite.")
        runs[key] = run

    for (os_name, suite), run in runs.items():
        table(os_name, suite, run)

    print("\n## gate")
    passed = True
    for os_name in (args.os,) if args.os else OSES:
        cli, tray = runs.get((os_name, "cli")), runs.get((os_name, "tray"))
        mixed = cli is not None and tray is not None and build_of(cli) != build_of(tray)
        for title, check in lines(os_name, cli, tray):
            try:
                if mixed:
                    raise NoData("the cli and tray runs are from different builds")
                ok, detail = check()
                verdict = "PASS" if ok else "FAIL"
            except NoData as why:
                verdict, detail = "NO DATA", str(why)
            passed &= verdict == "PASS"
            print(f"{verdict} {os_name}: {title} ({detail})")
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
