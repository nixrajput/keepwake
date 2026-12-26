# keepwake benchmarks

The results decide whether keepwake launches. The gate reports NO DATA when it cannot trust a number.

## Prepare the machine

1. Quit other apps. Stop builds, indexing, sync and other automated jobs. The gate refuses a run with a 1-minute load above `MAX_LOAD_PER_CPU` (0.25 per CPU, so 2.0 on 8 CPUs). The load is measured at the start and during every gated phase, so the load of the suite counts too.
2. Connect the power adapter. Keep the lid open. Do not touch the machine during a run.
3. Run `keepwake stop` and quit the keepwake tray app. The suite does not start while a session runs. Quit every other keep-awake tool: `caffeinate`, KeepingYouAwake, Amphetamine, PowerToys Awake, Caffeine. Stop media playback and screen sharing.
4. On Linux, run from a desktop session (GNOME or KDE). wakepy and the desktop part of keepwake need it.
5. Commit your changes. The gate refuses a run from a tree with uncommitted changes in `crates/`, `bench/` or the Cargo files.

Needs Python 3.14 or later, cargo and a C compiler. Linux also needs libsystemd. `install.py` lists the packages for caffeine-ng.

## Run

Run once per operating system:

```
python3 bench/install.py TOOLS_DIR
python3 bench/bench.py cli  --tools TOOLS_DIR
python3 bench/bench.py tray --tools TOOLS_DIR
```

`bench.py` builds both programs with `cargo build --release`, takes their paths from cargo, waits up to 10 minutes for a quiet machine and then measures. It stops what it started on Ctrl+C, SIGTERM and SIGHUP (tested on macOS only). It cannot do that after `kill -9` of `bench.py` itself. On Windows, all programs of a run are in one job, and Windows must end them when `bench.py` ends. The Windows part of the suite has never run.

`install.py` writes `installed.json` into `TOOLS_DIR` as its last step. The file holds the pins of `versions.json` and a hash of each program. `bench.py` records these pins. It does not start if the file is missing, if `versions.json` has other pins now, or if a program changed. Then run `install.py` again.

A `cli` run takes about 35 minutes and a `tray` run about 16 minutes, without the build and the wait. These are estimates from the run counts and waits. The idle windows of 10 minutes each, three for `cli` and one for `tray`, take most of that time.

Then give the gate all results folders. Run it at the commit that the runs measured:

```
python3 bench/gate.py bench/results/*            # all three systems
python3 bench/gate.py bench/results/macos-* --os macos
```

Give one folder per system and suite.

The published results are in `bench/published/`, and [`docs/benchmarks.md`](../docs/benchmarks.md) describes them.

## What the gate refuses

- A binary that `bench.py` did not build (`--keepwake` and `--tray` are for trying the suite).
- A run from another commit, a tree with uncommitted changes, other competitor versions than `versions.json`, or other `--keepwake-args` than the default.
- `cli` and `tray` runs of one system from two builds.
- A loaded machine, a short idle window, too few samples, a probe error, or a value that no measurement can give.

## Idle wakeups and context switches

keepwake must have no more idle wakeups and no more context switches than the OS tool. There is no tolerance. The gate compares the medians of three idle windows, so noise in one window does not decide. The benchmark does not measure `--lid`, which checks battery and heat every 60 s.

## Third-party apps that read your real settings

`bench.py` gives each tool a temporary home folder. Two apps do not follow it, and `bench.py` warns before it starts them:

- KeepingYouAwake reads your real macOS preferences.
- PowerToys Awake reads your real PowerToys settings in a `tray` run, and creates them if there are none. Before the run, set Awake to "Keep using the selected power plan". In any other mode it holds a block, and the run gives no result for it.

## Limits

- On Windows, a program that a tool leaves behind stays until the probe or the run ends. `bench.py` does not end it by its number, because Windows can give that number to another program.
- The hash of wakepy and caffeine-ng covers their start script only, not their Python files.
- A rival's clock stops at its first sleep block. keepwake's stops when it holds every block that its mode needs.
- On Linux, the tools do not ask for the same blocks, and keepwake asks for less than some of them. KDE keeps the screen on for an `idle` block, so keepwake asks for one only with `--display`:

  | Tool | logind | Desktop |
  | --- | --- | --- |
  | keepwake | `sleep` | suspend |
  | systemd-inhibit | `sleep` and `idle` | nothing |
  | keepalive | `sleep` | suspend, GNOME only |
  | keepawake-rs | `idle` | nothing |
  | wakepy | nothing | suspend |

- On macOS, all tools ask for the same block, and keepalive also asks for `PreventSystemSleep`.
- Linux desktop inhibitors and the Windows execution state name no process. The suite refuses to start a tool when one is already set. In the idle window only the first tool, keepwake, is checked alone.
- On Linux and Windows, a tree whose threads change during the idle window is refused. A thread that starts and ends inside the window is not seen.
- Linux counts voluntary context switches as wakeups, and Windows has only context switches. So on Windows both lines use the same number.
