# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.1.3] - 2026-12-31

### Security

- Linux: zbus and zvariant are updated, because a D-Bus message could cut keepwake off from D-Bus or use up its memory.

## [0.1.0] - 2026-12-27

### Added

- `keepwake start` keeps a computer awake for a duration, until a time or while a process runs, on macOS, Linux and Windows. `status` and `stop` control the session.
- `--display` also keeps the screen on, and `--lid` keeps a laptop running with the lid closed.
- A `--lid` session stops at a battery limit or when the computer is too hot.
- Project documents, licence, code of conduct and continuous integration.
- `keepwake tray` opens the tray app: a menu to start and stop a session, and a settings window.
- The logo is in the tray, the settings window, the Windows programs, the Linux menu entry and the help on a terminal.
- `keepwake completions` prints completions for bash, zsh, fish and PowerShell.
- Releases for macOS, Linux and Windows with installers, a Homebrew formula, a Scoop manifest, a Debian package with an apt repository, a dependency list and a signed checksum list.
- `cargo binstall` installs both programs from the release archives, without a build.
- An install guide for each system, with the commands to update and remove.
- Documents for the limits of each system, the use of administrator rights and the check of a download.
- Benchmarks for macOS, with their raw data.
