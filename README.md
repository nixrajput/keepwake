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
  <sub>keepwake calls the operating system directly and wraps no other keep-awake program. <a href="https://github.com/nixrajput/keepwake/blob/main/docs/benchmarks.md">Benchmarks</a> for macOS are published with their raw data. Linux and Windows are not measured yet.</sub>
</p>

<p align="center">
  <a href="#before-and-after">Before and after</a> &nbsp;·&nbsp;
  <a href="#quick-start">Quick start</a> &nbsp;·&nbsp;
  <a href="#commands">Commands</a> &nbsp;·&nbsp;
  <a href="#settings">Settings</a> &nbsp;·&nbsp;
  <a href="#limits">Limits</a> &nbsp;·&nbsp;
  <a href="#compared-to">Compared to</a> &nbsp;·&nbsp;
  <a href="https://github.com/nixrajput/keepwake/blob/main/docs/security.md">Security notes</a>
</p>

## Table of contents

- [Table of contents](#table-of-contents)
- [Overview](#overview)
- [Before and after](#before-and-after)
- [Quick start](#quick-start)
  - [Install](#install)
  - [Update and remove](#update-and-remove)
  - [Prerequisites](#prerequisites)
  - [Build from source](#build-from-source)
  - [Keep the computer awake](#keep-the-computer-awake)
  - [Warnings of the system](#warnings-of-the-system)
- [Commands](#commands)
- [Shell completions](#shell-completions)
- [Settings](#settings)
- [Limits](#limits)
  - [Differences between the systems](#differences-between-the-systems)
  - [Lid closed](#lid-closed)
  - [macOS](#macos)
  - [Linux](#linux)
  - [Windows](#windows)
- [Is this for you](#is-this-for-you)
- [Compared to](#compared-to)
- [FAQ](#faq)
- [Contributing](#contributing)
- [Contributors](#contributors)
- [License](#license)
- [Support the project](#support-the-project)
- [Connect](#connect)

## Overview

keepwake is a free, open-source tool that keeps a computer awake while you are away, so that agents, builds and downloads continue. The screen can still lock and turn off.

- Two programs for macOS, Linux and Windows: `keepwake` (command line) and `keepwake-tray` (a tray menu and a settings window).
- It calls the operating system directly. It does not run or wrap another keep-awake program.
- Every session has an end: a time, a duration or a process. There is no unlimited mode.
- A session runs in the foreground or in the background.

**keepwake is new.** While the [release page](https://github.com/nixrajput/keepwake/releases) is empty, nothing is released, and you can only [build from source](#build-from-source).

This page describes how keepwake is designed to behave. It is not a statement that each part is tested on every system. A closed lid and a real sleep were tested by hand on one Mac. They are not tested on a real Windows or Linux laptop yet.

## Before and after

Each system has its own way, and some settings stay changed until you set them back:

```sh
# macOS: 2 hours
caffeinate -i -t 7200
# Linux: 2 hours
systemd-inhibit --what=sleep:idle sleep 2h
# Windows: no end. Afterwards, set your old timeout back by hand.
powercfg /change standby-timeout-ac 0
```

With keepwake, the command is the same on all three, and the session ends. The second command also works with the lid closed, within the [limits](#lid-closed):

```sh
keepwake start 2h
keepwake start 2h --lid
```

## Quick start

### Install

**These commands work from the first release on.** While the [release page](https://github.com/nixrajput/keepwake/releases) is empty, only the [build from source](#build-from-source) works.

**macOS**, with [Homebrew](https://brew.sh):

```sh
brew install nixrajput/tap/keepwake
```

**Debian 12 or newer, Ubuntu 22.04 or newer**, and systems based on them, with the apt repository of nixrajput. This needs `curl` (`sudo apt-get install curl`):

```sh
sudo install -d -m 755 /etc/apt/keyrings
sudo curl -fsSLo /etc/apt/keyrings/nixrajput.asc https://raw.githubusercontent.com/nixrajput/keepwake/main/release/apt-key.asc
sudo chmod 644 /etc/apt/keyrings/nixrajput.asc
echo "deb [arch=$(dpkg --print-architecture) signed-by=/etc/apt/keyrings/nixrajput.asc] https://nixrajput.github.io/apt stable main" | sudo tee /etc/apt/sources.list.d/nixrajput.list
sudo apt-get update
sudo apt-get install keepwake
```

Or without the repository, from one downloaded file. You then get no updates:

```sh
file=keepwake_$(dpkg --print-architecture).deb
curl -fLO "https://github.com/nixrajput/keepwake/releases/latest/download/$file"
sudo apt-get install "./$file"
```

**Other Linux systems with glibc 2.35 or newer:** use the Homebrew command above, or the script below.

**Windows**, with [Scoop](https://scoop.sh). Scoop needs Git to add a bucket:

```powershell
scoop bucket add nixrajput https://github.com/nixrajput/scoop-bucket
scoop install nixrajput/keepwake
```

**Without a package manager**, a script puts both programs in `~/.local/bin`. On macOS and Linux:

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/nixrajput/keepwake/releases/latest/download/keepwake-installer.sh | sh
```

On Windows, in PowerShell:

```powershell
powershell -ExecutionPolicy Bypass -c "irm https://github.com/nixrajput/keepwake/releases/latest/download/keepwake-installer.ps1 | iex"
```

**With Rust 1.100 or newer**, on every system. Cargo builds both programs, so it also needs the linker from the [prerequisites](#prerequisites):

```sh
cargo install --locked keepwake keepwake-tray
```

Or without a build, with [cargo-binstall](https://github.com/cargo-bins/cargo-binstall). It downloads the finished programs of the release:

```sh
cargo binstall keepwake keepwake-tray
```

The files are for 64-bit processors: Intel, AMD and ARM on macOS and Linux, Intel and AMD on Windows. Your system may show [a warning](#warnings-of-the-system). You can [check a download](https://github.com/nixrajput/keepwake/blob/main/docs/security.md#verify-a-release) before you install it.

### Update and remove

First run `keepwake stop` and select "Quit" in the tray menu, so that nothing of keepwake stays active. Remove keepwake before you install it in another way. Otherwise an older copy, for example in `~/.local/bin`, can run in place of the new one.

| Installed with | Update | Remove |
| --- | --- | --- |
| Homebrew | `brew upgrade keepwake` | `brew uninstall keepwake` |
| apt repository | `sudo apt-get update`, then `sudo apt-get install keepwake` | `sudo apt-get remove keepwake`. If you have no other tool from this repository, also run `sudo rm /etc/apt/sources.list.d/nixrajput.list /etc/apt/keyrings/nixrajput.asc` |
| `.deb` file | Run the install commands again. | `sudo apt-get remove keepwake` |
| Scoop | `scoop update keepwake` | `scoop uninstall keepwake` |
| Script | Run the script again. | Delete `keepwake` and `keepwake-tray` from `~/.local/bin`. |
| Cargo | Run the install command again. | `cargo uninstall keepwake keepwake-tray` |

These files stay after a removal. Delete them yourself if you do not need them:

- your [settings file](#settings)
- the session folder: `/var/tmp/keepwake-<user id>` on Linux, `%LOCALAPPDATA%\keepwake` on Windows. On macOS, it is the folder of the settings file
- the folder of the lid setting, if you used `--lid`: `/private/var/db/keepwake` on macOS, `%ProgramData%\keepwake` on Windows
- a line with `keepwake/env.sh` in your shell files, if you used the script on macOS or Linux. Delete it before you delete the folder `~/.config/keepwake`.

The key of the apt repository changes at least every 2 years, and the [changelog](https://github.com/nixrajput/keepwake/blob/main/CHANGELOG.md) names each change. If `apt-get update` then reports a wrong or expired signature, run the `curl` command for the key and the `chmod` command again. Never take a key from the apt repository itself.

### Prerequisites

You need these only to build from source.

- [rustup](https://rustup.rs). It installs the Rust version that this repo pins.
- Git and a linker. macOS: `xcode-select --install`. Ubuntu: `sudo apt install git build-essential`. Windows: [Git](https://git-scm.com/downloads/win), and the C++ build tools that rustup offers to install.

### Build from source

```sh
git clone https://github.com/nixrajput/keepwake
cd keepwake
cargo build --release --locked
```

The two programs are then in `target/release`. Keep them in the same folder, because each one starts the other.

Your terminal does not find them there yet. Run this in the folder `keepwake`. It applies to this terminal only. On macOS and Linux:

```sh
export PATH="$PWD/target/release:$PATH"
```

```powershell
$env:Path = "$PWD\target\release;$env:Path"        # Windows, in PowerShell
```

### Keep the computer awake

This session runs in the background until 2 hours have passed:

```sh
keepwake start 2h --background
keepwake status
keepwake stop
```

One session runs at a time, so end one before you start the next. Without `--background`, the session keeps the terminal, and Ctrl+C ends it earlier:

```sh
keepwake start 2h
keepwake start --until 6:30pm --display
keepwake start 8h --lid --background
```

To stay awake until a process exits, put its id in place of 4242:

```sh
keepwake start --while 4242
```

### Warnings of the system

The programs have no Apple or Microsoft certificate, so your system may warn about them. Before you allow a program, [check the download](https://github.com/nixrajput/keepwake/blob/main/docs/security.md#verify-a-release).

| System | What you may see | What you can do |
| --- | --- | --- |
| macOS | "Apple could not verify" when you open a file that a browser downloaded | Use the install script or Homebrew. Or run `xattr -d com.apple.quarantine keepwake keepwake-tray` in the folder of the programs. |
| Windows | "Windows protected your PC" (SmartScreen) | Select "More info", then "Run anyway". |
| Windows 11 with Smart App Control | The program does not start | Nothing for keepwake alone. Smart App Control has no exception for one program. |

## Commands

```text
keepwake                             print help
keepwake start <duration>...         45s, 30m, 2h, 1d, 1h30m, 1h 30m (max 30d)
keepwake start --until <time>        18:00, 6pm, 6:30pm
keepwake start --while <pid|name>    until that process, or every process with that name, exits
keepwake status
keepwake stop
keepwake tray                        start keepwake-tray from the same folder
keepwake completions <shell>         bash, zsh, fish, powershell
keepwake help [command] | --help | --version
```

Options of `start`:

| Option | Effect |
| --- | --- |
| `-b`, `--background` | Run the session in the background. |
| `-d`, `--display` | Also keep the screen on. |
| `-l`, `--lid` | Keep running when the laptop lid is closed. |

- Give exactly one of a duration, `--until` or `--while`.
- A `--until` time that has passed today means that time tomorrow.
- A `--while` value of digits only is a process id. Any other value is an exact process name. If no process matches, `start` fails.
- Each user has one session at a time. A second `start` is refused.
- A duration counts real time, also while the computer sleeps. A change of the clock does not make it shorter or longer. A `--until` time follows the clock.
- Ctrl+C ends a session as `stop` does. A second Ctrl+C ends it at once.
- If a session ends early, for example at the battery limit, `status` says when and why until the next session starts. If its process was killed or crashed, `status` says only that it did not end normally.
- If `--lid` cannot be set up, `start` fails. It does not continue without the lid setting.
- Output has colour only on a terminal, and only when `NO_COLOR` is unset.
- On a terminal that is wide enough, `keepwake help` shows the logo above the help. `TERM=dumb` turns it off.

| Exit code | Meaning |
| --- | --- |
| 0 | OK |
| 1 | Runtime error, or the session ended early |
| 2 | Usage error |
| 3 | No session is running |
| 4 | A session is already running |
| 5 | The lid setting is not available |

## Shell completions

`keepwake completions <shell>` prints a script. `keepwake` must be on your `PATH`. The `.deb` package also installs the completions. fish loads them by itself. bash loads them only if the package `bash-completion` is installed and active, and zsh only if your `~/.zshrc` runs `compinit`. Otherwise, use the table.

| Shell | How to load it |
| --- | --- |
| bash | Add `eval "$(keepwake completions bash)"` to `~/.bashrc`. |
| zsh | Add `source <(keepwake completions zsh)` to `~/.zshrc`, after the line that runs `compinit`. |
| fish | Run `keepwake completions fish > ~/.config/fish/completions/keepwake.fish` once. |
| PowerShell | Add `keepwake completions powershell \| Out-String \| Invoke-Expression` to the file that `$PROFILE` names. |

## Settings

The settings window of the tray app changes these values. You can also write the file yourself, one `key = value` per line. Without a file, the defaults apply. An unknown key or a value out of range is an error.

| Key | Values | Default | Effect |
| --- | --- | --- | --- |
| `lid_min_battery` | 5 to 50 | 10 | A `--lid` session on battery power stops at this percentage. |
| `display` | `true`, `false` | `false` | Every session acts as with `--display`. |
| `lid` | `true`, `false` | `false` | Every session acts as with `--lid`. |

| System | File |
| --- | --- |
| macOS | `~/Library/Application Support/keepwake/settings` |
| Linux | `$XDG_CONFIG_HOME/keepwake/settings`, or `~/.config/keepwake/settings` |
| Windows | `%APPDATA%\keepwake\settings` |

## Limits

These limits come from how each system works. They are not all tested on hardware yet.

### Differences between the systems

- `--while` with a name: Windows ignores upper and lower case and `.exe`. It fails if it cannot open a process with that name. Linux finds a name with more than 15 characters only for your own processes.
- When you sign out, a background session continues on macOS and ends on Windows. On Linux, it depends on the login settings. This is not tested.
- If a session hangs, only macOS ends its request to stay awake, about one minute after the end time. It comes later if the computer slept, and it does not cover `--while` or the lid setting.
- `status` shows the time zone by name on macOS and Linux, and as an offset from UTC on Windows.
- If the system reports a battery but not the power source, Linux and Windows count it as battery power for the battery limit.

### Lid closed

CAUTION: a closed laptop cools badly. Do not put it in a bag while a `--lid` session runs.

- A `--lid` session checks the battery and the heat every 60 seconds. It stops at the battery limit on battery power, or on a heat warning.
- macOS and Windows have a lid setting for the whole computer. keepwake changes it and puts the old value back when the session ends, also after `kill -9`. Only one `--lid` session can run on such a computer, for all users together.
- If keepwake cannot put the old value back, for example because the disk is full, it keeps trying. `stop` then returns an error, and `status` warns.
- On Windows, keepwake stops trying if a group policy forbids the change. The lid setting can then stay changed. Check the lid action in the Windows power options, and ask an administrator to change it back.
- **After a power cut or a crash of the system, the lid setting stays changed.** Run `keepwake stop` to restore it. `start` and `status` warn about it, and so does a session in the foreground when it ends. On Windows, a power cut right after a session ended can leave the lid action "Do nothing" without a saved value. keepwake does not see that. Then select the lid action in the Windows power options.

| System | Heat stop |
| --- | --- |
| macOS | Uses the heat warning of the system. |
| Linux | Works only if the computer reports a `critical` limit. It stops 5 °C below that limit, after two readings in a row. |
| Windows | **A last resort, not equal to macOS.** It stops only after a sensor stays at 115 °C for several checks. On many laptops it can never act. |

### macOS

- `--lid` needs administrator rights. It asks with `sudo` in a terminal, and with the password dialog of the system otherwise.
- `--lid` uses a private Apple interface, which an update of macOS can change.

### Linux

- keepwake needs systemd-logind.
- **Over SSH, a normal user cannot start a session.** The system refuses the request by default. An administrator can allow it with a polkit rule, shown below.
- **GNOME shows no tray icon without the AppIndicator extension.** Without it, `keepwake tray` opens the settings window instead.
- `start`, `status` and `stop` find the same session from a desktop, SSH, cron, `su` and `sudo -u`. Its folder is `/var/tmp/keepwake-<user id>`. If another user made a folder with that name first, keepwake refuses to start and says so.
- A session that runs with a private `/var/tmp`, such as a service with `PrivateTmp=yes` or a login with `pam_namespace`, is found only from inside that service or login.
- keepwake also asks the desktop to stay awake. If no desktop service runs at the start, or the desktop drops the request, `status` says so in a `desktop:` line. Until the desktop has the request, it can put the computer to sleep or turn off the screen. keepwake asks again when the service starts, or within about a minute after the desktop session itself starts.
- `--while <name>` does not find a program with a name of more than 15 characters if it was started through a link to a program with another name. Use the process id then.
- `--display` needs a desktop that offers a screen saver or session service. Without one, `start` fails.
- On Linux, the computer can still go to sleep during a session if you, or a program that runs as you, ask for it: systemd 255, for example, ignores keepwake's sleep lock for requests from the same user.
- The tray menu can show that a session still runs up to a minute after it hangs, if the menu is open for more than 11 minutes, or if the desktop does not tell keepwake that the menu opened.
- A desktop can handle the lid itself. `--lid` may then have no effect.

The `.deb` package adds keepwake to the application menu. With another way to install, copy two files from the Linux archive of the release. In a clone, they are in `assets/linux`.

```sh
install -Dm644 keepwake.desktop ~/.local/share/applications/keepwake.desktop
install -Dm644 keepwake.png ~/.local/share/icons/hicolor/256x256/apps/keepwake.png
```

The menu finds `keepwake-tray` only if its folder is in the `PATH` of your desktop session.

To allow a user over SSH, save this as `/etc/polkit-1/rules.d/50-keepwake.rules` and replace `NAME`. The second action is for `--lid`.

```js
polkit.addRule(function (action, subject) {
    var actions = [
        "org.freedesktop.login1.inhibit-block-sleep",
        "org.freedesktop.login1.inhibit-handle-lid-switch",
    ];
    if (actions.indexOf(action.id) >= 0 && subject.user == "NAME") {
        return polkit.Result.YES;
    }
});
```

### Windows

- **On battery, a laptop with Modern Standby can sleep during a session.** Windows can end the request 5 minutes after the sleep timeout. This applies with and without `--lid`. To check for Modern Standby, run `powercfg /a` and look for "S0 Low Power Idle".
- `--lid` changes the lid action of the active power plan, on battery and on mains.
- If somebody sets the clock back and the computer then sleeps, a session can end late, by the length of that change at most.
- Some programs end everything that they started when they close. In a terminal of such a program, `--lid` fails with exit code 5. Use another terminal then.
- keepwake cannot always see if such a program started it. `start --lid` then prints a warning and continues. If that program closes and ends the session and its lid guard, the lid setting stays changed until you run `keepwake stop`.
- The tray does not show this warning. The same can happen to a session that you start from the tray.

## Is this for you

Use it when a computer must finish work while you are away: a coding agent, a long build, a large download. It fits if you use more than one system and want one command on each, or if a forgotten keep-awake session is a problem for you.

**Skip it if** you want the computer to stay awake until you say otherwise, because keepwake has no unlimited mode. Skip it too if you want to simulate mouse or keyboard activity, or to start sessions on a schedule. keepwake does neither.

## Compared to

- **`caffeinate`** is built into macOS, with a timeout and a process to wait for. Its manual lists no lid option. Use it if a Mac with an open lid is all you need.
- **[`systemd-inhibit`](https://www.freedesktop.org/software/systemd/man/latest/systemd-inhibit.html)** is part of systemd. It runs one program while it holds an inhibitor lock. Use it on Linux to protect a command that you start yourself.
- **[KeepingYouAwake](https://github.com/newmarcel/KeepingYouAwake)** is a macOS menu bar app around `caffeinate`. Its README says that a laptop with a closed lid still sleeps. Use it for a small menu bar switch on a Mac.
- **[PowerToys Awake](https://learn.microsoft.com/windows/powertoys/awake)** is part of Microsoft PowerToys for Windows. It can keep the computer awake with no end, for an interval, until a date or with a process. Use it if you already run PowerToys and use only Windows.
- **[caffeine-ng](https://codeberg.org/WhyNotHugo/caffeine-ng)** is a Linux tray program that can also act when an application is full screen. keepwake does not watch for full screen.

**keepwake** is for one set of commands, a tray and a lid option on macOS, Linux and Windows, where every session ends.

## FAQ

**Does the screen stay on?**
Not unless you ask. It can lock and turn off. `--display` keeps it on.

**Why is there no unlimited mode?**
A session that you forget then drains the battery or keeps a closed laptop hot. Give a long duration (up to 30 days) or `--while` a process.

**Does it need administrator rights?**
Only `--lid` on macOS does. On Linux, an administrator must add a rule before a normal user can start a session over SSH. The [security notes](https://github.com/nixrajput/keepwake/blob/main/docs/security.md) list what runs with which rights.

**Does it send data anywhere?**
No. It has no network code and does not update itself.

**Is it lighter or faster than other tools?**
On macOS, the command line needs less memory and starts sooner than keepalive and wakepy, and it is about equal to keepawake-rs. Apple's `caffeinate` is smaller and starts sooner. The tray app needs about as much memory as KeepingYouAwake. The [benchmarks](https://github.com/nixrajput/keepwake/blob/main/docs/benchmarks.md) have the numbers. Linux and Windows are not measured yet.

**Is this keepawake?**
No. keepwake is not related to keepawake, or to any other project with a similar name.

## Contributing

Contributions are welcome. Fork, branch and open a pull request - see [CONTRIBUTING.md](https://github.com/nixrajput/keepwake/blob/main/CONTRIBUTING.md) for the checks a PR has to pass, and note that a PR must raise the version unless it changes only documents. Bugs, ideas and questions go to [Issues](https://github.com/nixrajput/keepwake/issues), and vulnerabilities follow [SECURITY.md](https://github.com/nixrajput/keepwake/blob/main/SECURITY.md).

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
