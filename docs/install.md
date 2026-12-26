# Install, update and remove

The files are for 64-bit processors: Intel, AMD and ARM on macOS and Linux, Intel and AMD on Windows. Your system may show [a warning](#warnings-of-the-system). You can [check a download](security.md#verify-a-release) before you install it.

## macOS

With [Homebrew](https://brew.sh):

```sh
brew install nixrajput/tap/keepwake
```

## Debian and Ubuntu

Debian 12 or newer, Ubuntu 22.04 or newer, and systems based on them, with the apt repository of nixrajput. This needs `curl` (`sudo apt-get install curl`):

```sh
sudo install -d -m 755 /etc/apt/keyrings &&
sudo curl -fsSLo /etc/apt/keyrings/nixrajput.asc https://raw.githubusercontent.com/nixrajput/keepwake/main/release/apt-key.asc &&
sudo chmod 644 /etc/apt/keyrings/nixrajput.asc &&
echo "deb [arch=$(dpkg --print-architecture) signed-by=/etc/apt/keyrings/nixrajput.asc] https://nixrajput.github.io/apt stable main" | sudo tee /etc/apt/sources.list.d/nixrajput.list &&
sudo apt-get update &&
sudo apt-get install keepwake
```

Or without the repository, from one downloaded file. You then get no updates:

```sh
file=keepwake_$(dpkg --print-architecture).deb &&
curl -fLO "https://github.com/nixrajput/keepwake/releases/latest/download/$file" &&
sudo apt-get install "./$file"
```

## Other Linux systems

With glibc 2.35 or newer, use the [Homebrew command](#macos) or the [script](#script).

## Windows

With [Scoop](https://scoop.sh). Scoop needs Git to add a bucket:

```powershell
scoop bucket add nixrajput https://github.com/nixrajput/scoop-bucket
scoop install nixrajput/keepwake
```

## Script

Without a package manager, a script puts both programs in `~/.local/bin`. On macOS and Linux:

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/nixrajput/keepwake/releases/latest/download/keepwake-installer.sh | sh
```

On Windows, in PowerShell:

```powershell
powershell -ExecutionPolicy Bypass -c "irm https://github.com/nixrajput/keepwake/releases/latest/download/keepwake-installer.ps1 | iex"
```

## Cargo

With Rust 1.100 or newer, on every system. Cargo builds both programs, so it also needs the linker from the [prerequisites](#build-from-source):

```sh
cargo install --locked keepwake keepwake-tray
```

Or without a build, with [cargo-binstall](https://github.com/cargo-bins/cargo-binstall). It downloads the finished programs of the release:

```sh
cargo binstall keepwake keepwake-tray
```

## Update and remove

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

- your [settings file](commands.md#settings-file)
- the session folder: `/var/tmp/keepwake-<user id>` on Linux, `%LOCALAPPDATA%\keepwake` on Windows. On macOS, it is the folder of the settings file
- the folder of the lid setting, if you used `--lid`: `/private/var/db/keepwake` on macOS, `%ProgramData%\keepwake` on Windows
- a line with `keepwake/env.sh` in your shell files, if you used the script on macOS or Linux. Delete it before you delete the folder `~/.config/keepwake`.

The key of the apt repository changes at least every 2 years, and the [changelog](../CHANGELOG.md) names each change. If `apt-get update` then reports a wrong or expired signature, run the `curl` command for the key and the `chmod` command again. Never take a key from the apt repository itself.

## Warnings of the system

The programs have no Apple or Microsoft certificate, so your system may warn about them. Before you allow a program, [check the download](security.md#verify-a-release).

| System | What you may see | What you can do |
| --- | --- | --- |
| macOS | "Apple could not verify" when you open a file that a browser downloaded | Use the install script or Homebrew. Or run `xattr -d com.apple.quarantine keepwake keepwake-tray` in the folder of the programs. |
| Windows | "Windows protected your PC" (SmartScreen) | Select "More info", then "Run anyway". |
| Windows 11 with Smart App Control | The program does not start | Nothing for keepwake alone. Smart App Control has no exception for one program. |

## Build from source

You need:

- [rustup](https://rustup.rs). It installs the Rust version that this repo pins.
- Git and a linker. macOS: `xcode-select --install`. Ubuntu: `sudo apt install git build-essential`. Windows: [Git](https://git-scm.com/downloads/win), and the C++ build tools that rustup offers to install.

```sh
git clone https://github.com/nixrajput/keepwake &&
cd keepwake &&
cargo build --release --locked
```

The two programs are then in `target/release`. Keep them in the same folder, because each one starts the other.

Your terminal does not find them there yet. Run this in the folder `keepwake`. It applies to this terminal only. On macOS and Linux:

```sh
export PATH="$PWD/target/release:$PATH"
```

On Windows, in PowerShell:

```powershell
$env:Path = "$PWD\target\release;$env:Path"
```
