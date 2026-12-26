# Commands in detail

`keepwake help` and `keepwake help start` print the short form.

## Rules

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

## Exit codes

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

## Settings file

The settings window of the tray app changes this file. You can also write it yourself, one `key = value` per line. Without a file, the defaults apply. An unknown key or a value out of range is an error. The [README](../README.md#settings) lists the keys.

| System | File |
| --- | --- |
| macOS | `~/Library/Application Support/keepwake/settings` |
| Linux | `$XDG_CONFIG_HOME/keepwake/settings`, or `~/.config/keepwake/settings` |
| Windows | `%APPDATA%\keepwake\settings` |
