#!/usr/bin/env python3
"""Install the pinned competitors into one folder. Nothing is installed system wide.

usage: install.py TOOLS_DIR

Needs: cargo. Linux also needs these Debian packages (or their equivalents) for caffeine-ng:
  meson scdoc gettext pkg-config libglib2.0-bin libdbus-1-dev libgtk-3-dev libnotify-dev
  libayatana-appindicator3-dev gir1.2-ayatanaappindicator3-0.1 gir1.2-notify-0.7 python3-dev
  python-dbus-dev python-gi-dev python3-dbus python3-gi python3-click python3-ewmh
  python3-setproctitle python3-pulsectl
Windows also needs the .NET SDK, to unpack PowerToys without installing it.
"""
import hashlib
import json
import os
import platform
import shutil
import subprocess
import sys
import tarfile
import urllib.request
import zipfile
from pathlib import Path

if sys.version_info < (3, 14):  # the oldest version that still gets bug fixes and that Ubuntu 26.04 has
    sys.exit(f"bench: needs Python 3.14 or later, this is {platform.python_version()}.")

PINS = json.loads((Path(__file__).parent / "versions.json").read_text())
OS = {"Darwin": "macos", "Linux": "linux", "Windows": "windows"}[platform.system()]
ARCH = {"arm64": "arm64", "aarch64": "arm64", "ARM64": "arm64", "x86_64": "x86_64", "AMD64": "x86_64"}[platform.machine()]
EXE = ".exe" if OS == "windows" else ""
MANIFEST = "installed.json"  # written last, so a folder with this file is complete


def pinned(pins=PINS):
    """The versions that a run records and the gate compares."""
    return json.dumps({name: pin["version"] for name, pin in pins.items()})


def sha256(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def paths(root):
    """Where each competitor lands. bench.py reads the same map."""
    root = Path(root).resolve()
    scripts = root / "py" / ("Scripts" if OS == "windows" else "bin")
    return {
        "keepawake-rs": root / "cargo/bin" / f"keepawake{EXE}",
        "keepalive": root / "bin" / f"keepalive{EXE}",
        "wakepy": scripts / f"wakepy{EXE}",
        "wakepy-python": scripts / f"python{EXE}",
        "keepingyouawake": root / "KeepingYouAwake.app/Contents/MacOS/KeepingYouAwake",
        "caffeine-ng": root / "caffeine-ng/bin/caffeine",
        "powertoys-awake": next((root / "powertoys").rglob("PowerToys.Awake.exe"),
                                root / "powertoys/PowerToys.Awake.exe"),
    }


def download(pin, folder):
    path = folder / pin["url"].rsplit("/", 1)[1]
    if not path.exists():
        urllib.request.urlretrieve(pin["url"], path)
    digest = sha256(path)
    if digest != pin["sha256"]:
        sys.exit(f"install: {path} has sha256 {digest}, versions.json expects {pin['sha256']}. Delete it and check the pin.")
    return path


def sh(*command, **kwargs):
    subprocess.run([str(c) for c in command], check=True, **kwargs)


def main(root):
    root = Path(root).resolve()
    downloads, tools = root / "downloads", paths(root)
    for folder in (downloads, root / "bin"):
        folder.mkdir(parents=True, exist_ok=True)
    (root / MANIFEST).unlink(missing_ok=True)

    # Each step replaces what an earlier install left, because the manifest vouches for all of it.
    sh("cargo", "install", "keepawake", "--version", PINS["keepawake-rs"]["version"], "--locked", "--force",
       "--features", "bin", "--root", root / "cargo", env={**os.environ, "CARGO_TARGET_DIR": str(root / "cargo-target")})

    archive = download(PINS["keepalive"][f"{OS}-{ARCH}"], downloads)
    name = tools["keepalive"].name
    if archive.suffix == ".zip":
        with zipfile.ZipFile(archive) as z:
            z.extract(name, root / "bin")
    else:
        with tarfile.open(archive) as t:
            t.extract(name, root / "bin", filter="data")

    sh(sys.executable, "-m", "venv", root / "py")
    wheels = ["wakepy"] + (["jeepney"] if OS == "linux" else [])
    requirements = root / "requirements.txt"
    requirements.write_text("".join(f"{n}=={PINS[n]['version']} --hash=sha256:{PINS[n]['sha256']}\n" for n in wheels))
    sh(tools["wakepy-python"], "-m", "pip", "install", "--quiet", "--force-reinstall", "--require-hashes", "--no-deps",
       "-r", requirements)

    if OS == "macos":
        if (app := root / "KeepingYouAwake.app").exists():
            shutil.rmtree(app)
        # ditto keeps the executable bits and signatures that zipfile drops.
        sh("ditto", "-x", "-k", download(PINS["keepingyouawake"], downloads), root)
    elif OS == "linux":
        source, build = root / "caffeine-ng-src", root / "caffeine-ng-build"
        with tarfile.open(download(PINS["caffeine-ng"], downloads)) as t:
            t.extractall(source, filter="data")
        shutil.rmtree(build, ignore_errors=True)
        sh("meson", "setup", "-Dpython.install_env=prefix", "--prefix", root / "caffeine-ng", build, source / "caffeine-ng")
        sh("meson", "install", "-C", build)
        sh("glib-compile-schemas", root / "caffeine-ng/share/glib-2.0/schemas")
    else:
        setup = download(PINS["powertoys-awake"][f"{OS}-{ARCH}"], downloads)
        for old in (root / "wix", root / "burn", root / "powertoys"):
            if old.exists():
                shutil.rmtree(old)
        sh("dotnet", "tool", "install", "wix", "--version", PINS["wix"]["version"], "--tool-path", root / "wix")
        burn = root / "burn"
        sh(root / "wix/wix.exe", "burn", "extract", setup, "-out", burn, "-oba", burn)
        for msi in burn.rglob("*.msi"):
            sh("msiexec", "/a", msi, "/qn", f"TARGETDIR={root / 'powertoys'}")
    missing = [n for n in expected() if not paths(root)[n].exists()]
    if missing:
        sys.exit(f"install: not found after install: {', '.join(missing)}. See the output above.")
    (root / MANIFEST).write_text(json.dumps({"pins": PINS, "programs": programs(root)}))
    print(f"installed into {root}")


def expected():
    rival = {"macos": "keepingyouawake", "linux": "caffeine-ng", "windows": "powertoys-awake"}[OS]
    return ["keepawake-rs", "keepalive", "wakepy", rival]


def programs(root):
    found = paths(root)
    return {name: sha256(found[name]) if found[name].is_file() else None for name in expected()}


def installed(root):
    """The versions that install.py put into this folder. Ends the run if they are not those of versions.json."""
    again = f"Run: python3 bench/install.py {root}"
    try:
        manifest = json.loads((Path(root) / MANIFEST).read_text())
        pins, hashes = manifest["pins"], manifest["programs"]
    except (OSError, ValueError, KeyError, TypeError) as why:
        sys.exit(f"bench: {root} is not a finished install: {type(why).__name__}: {why}. {again}")
    if pins != PINS:
        sys.exit(f"bench: {root} holds other versions than versions.json. {again}")
    changed = [name for name, digest in programs(root).items() if digest is None or digest != hashes.get(name)]
    if changed:
        sys.exit(f"bench: changed or missing since the install: {', '.join(changed)}. {again}")
    return pinned(pins)


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    main(sys.argv[1])
