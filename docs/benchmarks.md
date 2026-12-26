# Benchmarks

Measured on 2026-12-26 with the suite in [`bench/`](../bench/README.md), on macOS 27.2.1 (Apple silicon, 8 CPUs), at commit `5fb7fcc`. There are no results for Linux and Windows yet.

## Command line

| Median | keepwake 0.1.0 | caffeinate | keepawake-rs 0.6.1 | keepalive 2.0.1 | wakepy 1.0.0 |
| --- | --- | --- | --- | --- | --- |
| Memory | 1,856 KB | 1,552 KB | 1,872 KB | 4,417 KB | 16,689 KB |
| Time until the sleep block is active | 2.86 ms | 1.80 ms | 2.97 ms | 4.47 ms | 47.96 ms |
| Wakeups in 10 idle minutes | 0 | 0 | 0 | 20 | 69 |
| Context switches in 10 idle minutes | 0 | 0 | 0 | 149 | 758 |
| Sleep blocks left after 10 times `kill -9` | 0 | 0 | 0 | 0 | 0 |

- keepwake and keepawake-rs are about equal. `caffeinate`, which is part of macOS, is smaller and starts sooner than both.
- Memory is the median of 3 starts, the time that of 30 starts, and the idle numbers that of 3 windows of 10 minutes.

## Tray app

| Idle | keepwake-tray 0.1.0 | KeepingYouAwake 1.6.8 |
| --- | --- | --- |
| Memory, median of 30 starts | 15,001 KB | 15,329 KB |
| Wakeups in one window of 10 minutes | 2 | 1 |
| Context switches in one window of 10 minutes | 39 | 9 |

- Both apps need about 15 MB. The memory of one app varies by up to 1,100 KB from start to start.
- A run with only 3 starts each, on the same day, had the opposite order: 15,217 KB for keepwake-tray and 15,057 KB for KeepingYouAwake. So the suite measures 30 starts now.

## Raw data

[`bench/published/`](../bench/published) holds every sample of these runs, also of the one with 3 starts. Eight other runs broke the load limit of the suite and give no result. They are not published.

`gate.py` accepts a run only at the commit that it measured. To check the results, run the suite on your own computer, as [`bench/README.md`](../bench/README.md) says.
