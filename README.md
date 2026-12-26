<p align="center">
  <img src="https://raw.githubusercontent.com/nixrajput/keepwake/main/assets/logo.svg" width="96" alt="keepwake" />
</p>

<h1 align="center">keepwake</h1>

<p align="center">Walk away. The work keeps running.</p>

<p align="center">
  <a href="https://github.com/nixrajput/keepwake/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/nixrajput/keepwake/ci.yml?branch=main&label=CI" alt="CI" /></a>
  <a href="https://github.com/nixrajput/keepwake/blob/main/rust-toolchain.toml"><img src="https://img.shields.io/badge/Rust-1.100.1-orange?logo=rust" alt="Rust 1.100.1" /></a>
  <img src="https://img.shields.io/badge/Platforms-macOS%20%7C%20Linux%20%7C%20Windows-informational" alt="macOS, Linux and Windows" />
  <a href="https://github.com/nixrajput/keepwake/graphs/contributors"><img src="https://img.shields.io/github/contributors/nixrajput/keepwake?label=Contributors" alt="contributors" /></a>
  <a href="https://github.com/nixrajput/keepwake/blob/main/LICENSE"><img src="https://img.shields.io/badge/Licence-MIT-blue" alt="licence" /></a>
</p>

<p align="center">
  <b>3 systems</b> &nbsp;·&nbsp; <b>command line and tray</b> &nbsp;·&nbsp; <b>every session ends</b> &nbsp;·&nbsp; <b>no network code</b>
</p>

<p align="center">
  <sub>keepwake calls the operating system directly and wraps no other keep-awake program. <a href="https://github.com/nixrajput/keepwake/blob/main/docs/benchmarks.md">Benchmarks</a> for macOS are published with their raw data.</sub>
</p>

<p align="center">
  <a href="#quick-start">Quick start</a> &nbsp;·&nbsp;
  <a href="#commands">Commands</a> &nbsp;·&nbsp;
  <a href="#limits">Limits</a> &nbsp;·&nbsp;
  <a href="#compared-to">Compared to</a> &nbsp;·&nbsp;
  <a href="https://github.com/nixrajput/keepwake/blob/main/docs/benchmarks.md">Benchmarks</a> &nbsp;·&nbsp;
  <a href="https://github.com/nixrajput/keepwake/blob/main/docs/security.md">Security notes</a>
</p>

## Table of contents

- [Table of contents](#table-of-contents)
- [Overview](#overview)
- [Before and after](#before-and-after)
- [Quick start](#quick-start)
  - [Prerequisites](#prerequisites)
  - [Install](#install)
  - [Keep the computer awake](#keep-the-computer-awake)
- [Commands](#commands)
- [Settings](#settings)
- [Limits](#limits)
- [Is this for you](#is-this-for-you)
- [Compared to](#compared-to)
- [FAQ](#faq)
- [Contributing](#contributing)
- [Contributors](#contributors)
- [License](#license)
- [Support the project](#support-the-project)
- [Connect](#connect)

## Overview

keepwake keeps a computer awake while you are away, so that agents, builds and downloads continue. The screen can still lock and turn off.

- **One command on three systems:** macOS, Linux and Windows.
- **Every session ends:** after a duration, at a time, or when a process exits.
- **Lid closed:** `--lid` keeps a laptop running, and stops at a low battery or on a heat warning.
- **Command line and tray:** `keepwake` for the terminal, `keepwake-tray` for a menu and a settings window.

keepwake is new. Automatic tests run on all three systems. A closed lid and a real sleep were tested by hand on one Mac, but not yet on a real Windows or Linux laptop.

## Before and after

Each system has its own way, and some settings stay changed until you set them back:

| System | Its own way to stay awake |
| --- | --- |
| macOS, 2 hours | `caffeinate -i -t 7200` |
| Linux, 2 hours | `systemd-inhibit --what=sleep:idle sleep 2h` |
| Windows, no end | `powercfg /change standby-timeout-ac 0`, and set the old timeout back by hand |

With keepwake, the command is the same everywhere, and the session ends:

```sh
keepwake start 2h
```

## Quick start

### Prerequisites

A 64-bit computer: Intel, AMD or ARM on macOS and Linux, Intel or AMD on Windows. Linux also needs glibc 2.35 or newer and systemd-logind.

### Install

On macOS and Linux, with [Homebrew](https://brew.sh):

```sh
brew install nixrajput/tap/keepwake
```

On Windows, with [Scoop](https://scoop.sh):

```powershell
scoop bucket add nixrajput https://github.com/nixrajput/scoop-bucket
scoop install nixrajput/keepwake
```

Debian and Ubuntu have an [apt repository](https://github.com/nixrajput/keepwake/blob/main/docs/install.md#debian-and-ubuntu). The [install guide](https://github.com/nixrajput/keepwake/blob/main/docs/install.md) has every other way, such as Cargo or a script, and how to update, remove and build keepwake. The programs have no Apple or Microsoft certificate, so [your system may warn you](https://github.com/nixrajput/keepwake/blob/main/docs/install.md#warnings-of-the-system).

### Keep the computer awake

This session runs in the background until 2 hours have passed:

```sh
keepwake start 2h --background
keepwake status
keepwake stop
```

Without `--background`, the session keeps the terminal, and Ctrl+C ends it earlier. `keepwake tray` opens the tray app.

## Commands

| Command | What it does |
| --- | --- |
| `keepwake start <duration>` | Keeps the computer awake for `45s`, `30m`, `2h`, `1d` or `1h30m`, 30 days at most. |
| `keepwake start --until <time>` | Until `18:00`, `6pm` or `6:30pm`, today or tomorrow. |
| `keepwake start --while <pid\|name>` | Until that process exits, or every process with that exact name. |
| `keepwake status` | Shows the running session. |
| `keepwake stop` | Stops it. |
| `keepwake tray` | Opens the tray app. |
| `keepwake completions <shell>` | Prints completions for bash, zsh, fish or PowerShell. |

| Option of `start` | Effect |
| --- | --- |
| `-b`, `--background` | Run the session in the background. |
| `-d`, `--display` | Also keep the screen on. |
| `-l`, `--lid` | Keep running when the laptop lid is closed. |

Each user has one session at a time. [Commands in detail](https://github.com/nixrajput/keepwake/blob/main/docs/commands.md) has the rules, the exit codes and the setup of the completions.

## Settings

Change them in the settings window of the tray app, or in the [settings file](https://github.com/nixrajput/keepwake/blob/main/docs/commands.md#settings-file).

| Key | Values | Default | Effect |
| --- | --- | --- | --- |
| `lid_min_battery` | 5 to 50 | 10 | A `--lid` session on battery power stops at this percentage. |
| `display` | `true`, `false` | `false` | Every session acts as with `--display`. |
| `lid` | `true`, `false` | `false` | Every session acts as with `--lid`. |

## Limits

CAUTION: a closed laptop cools badly. Do not put it in a bag while a `--lid` session runs.

- **After a power cut or a crash of the system during a `--lid` session, the lid setting stays changed** on macOS and Windows. Run `keepwake stop` to restore it. [One case on Windows](https://github.com/nixrajput/keepwake/blob/main/docs/limits.md#lid-closed) needs the power options of the system.
- **macOS:** `--lid` needs administrator rights.
- **Linux:** over SSH, a normal user needs a rule from an administrator. GNOME shows the tray icon only with the AppIndicator extension. The heat stop works only if the computer reports a critical limit.
- **Windows:** on battery, a laptop with Modern Standby can still sleep during a session. The heat stop is only a last resort.

[All limits](https://github.com/nixrajput/keepwake/blob/main/docs/limits.md) explains these and the smaller ones for each system.

## Is this for you

Use it when a computer must finish work while you are away: a coding agent, a long build, a large download.

**Skip it if** you want an unlimited mode, simulated mouse or keyboard activity, or sessions on a schedule. keepwake has none of them.

## Compared to

| Tool | Systems | Choose it if |
| --- | --- | --- |
| `caffeinate` | macOS, built in | a Mac with an open lid is all you need |
| [`systemd-inhibit`](https://www.freedesktop.org/software/systemd/man/latest/systemd-inhibit.html) | Linux, part of systemd | you want to protect one command that you start yourself |
| [KeepingYouAwake](https://github.com/newmarcel/KeepingYouAwake) | macOS | you want a small menu bar switch, and the lid stays open |
| [PowerToys Awake](https://learn.microsoft.com/windows/powertoys/awake) | Windows | you already run PowerToys |
| [caffeine-ng](https://codeberg.org/WhyNotHugo/caffeine-ng) | Linux | it must also act when an application is full screen |

**keepwake** is for one set of commands, a tray and a lid option on all three systems, where every session ends.

## FAQ

**Why is there no unlimited mode?**
A session that you forget then drains the battery or keeps a closed laptop hot. Give a long duration, up to 30 days, or `--while` a process.

**Does it need administrator rights?**
Only `--lid` on macOS does. On Linux, an administrator must add a rule before a normal user can start a session over SSH. The [security notes](https://github.com/nixrajput/keepwake/blob/main/docs/security.md) list what runs with which rights.

**Does it send data anywhere?**
No. It has no network code and does not update itself.

**Is it lighter or faster than other tools?**
On macOS, the command line needs less memory and starts sooner than keepalive and wakepy, and it is about equal to keepawake-rs. Apple's `caffeinate` is smaller and starts sooner. The [benchmarks](https://github.com/nixrajput/keepwake/blob/main/docs/benchmarks.md) have the numbers. Linux and Windows are not measured yet.

**Is this keepawake?**
No. keepwake is not related to keepawake, or to any other project with a similar name.

## Contributing

Contributions are welcome. Fork, branch and open a pull request - see [CONTRIBUTING.md](https://github.com/nixrajput/keepwake/blob/main/CONTRIBUTING.md) for the checks a PR has to pass. Bugs, ideas and questions go to [Issues](https://github.com/nixrajput/keepwake/issues), and vulnerabilities follow [SECURITY.md](https://github.com/nixrajput/keepwake/blob/main/SECURITY.md).

## Contributors

Thanks to everyone who has contributed to keepwake.

<a href="https://github.com/nixrajput/keepwake/graphs/contributors">
  <img src="https://contrib.rocks/image?repo=nixrajput/keepwake" alt="Contributors" />
</a>

## License

MIT. See [LICENSE](https://github.com/nixrajput/keepwake/blob/main/LICENSE).

## Support the project

<div align="center">

keepwake is MIT licensed and free to use, always. If it saves you a lost build, sponsorship is welcome.

<br />

<a href="https://github.com/sponsors/nixrajput">
  <img src="https://img.shields.io/badge/Sponsor_on_GitHub-EA4AAA?style=for-the-badge&logo=githubsponsors&logoColor=white" alt="GitHub Sponsors" />
</a>
<a href="https://ko-fi.com/nixrajput">
  <img src="https://img.shields.io/badge/Ko--fi-FF5E5B?style=for-the-badge&logo=kofi&logoColor=white" alt="Ko-fi" />
</a>
<a href="https://www.buymeacoffee.com/nixrajput">
  <img src="https://img.shields.io/badge/Buy_Me_a_Coffee-FFDD00?style=for-the-badge&logo=buymeacoffee&logoColor=black" alt="Buy Me a Coffee" />
</a>

</div>

## Connect

<div align="center">

**Nikhil Rajput**

<a href="https://github.com/nixrajput"><img src="https://img.shields.io/badge/GitHub-181717?style=for-the-badge&logo=github&logoColor=white" alt="GitHub" /></a>
<a href="https://linkedin.com/in/nixrajput"><img src="https://img.shields.io/badge/LinkedIn-0A66C2?style=for-the-badge&logo=linkedin&logoColor=white" alt="LinkedIn" /></a>
<a href="https://x.com/nixrajput"><img src="https://img.shields.io/badge/X-000000?style=for-the-badge&logo=x&logoColor=white" alt="X" /></a>
<a href="https://instagram.com/nixrajput"><img src="https://img.shields.io/badge/Instagram-E4405F?style=for-the-badge&logo=instagram&logoColor=white" alt="Instagram" /></a>
<a href="https://telegram.me/nixrajput"><img src="https://img.shields.io/badge/Telegram-26A5E4?style=for-the-badge&logo=telegram&logoColor=white" alt="Telegram" /></a>
<a href="mailto:nkr.nikhil.nkr@gmail.com"><img src="https://img.shields.io/badge/Email-EA4335?style=for-the-badge&logo=gmail&logoColor=white" alt="Email" /></a>

</div>
