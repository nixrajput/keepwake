# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- `keepwake start` keeps a computer awake for a duration, until a time or while a process runs, on macOS, Linux and Windows. `status` and `stop` control the session.
- `--display` also keeps the screen on, and `--lid` keeps a laptop running with the lid closed.
- A `--lid` session stops at a battery limit or when the computer is too hot.
- Project documents, licence, code of conduct and continuous integration.
- The help on a terminal shows the logo.
- `keepwake completions` prints completions for bash, zsh, fish and PowerShell.
- Documents for the limits of each system and the use of administrator rights.
