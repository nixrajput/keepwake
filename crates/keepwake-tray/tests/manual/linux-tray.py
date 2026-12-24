#!/usr/bin/env python3
"""Runs the real tray against a small fake desktop panel and portal. It checks what an opened menu shows
and the colour of the icon, and replaces both programs while the tray runs. .github/linux-services/run.sh
runs it in CI.

Needs Xvfb, dbus-daemon, python3-dbus, python3-gi and Vulkan or OpenGL, and both programs in one folder:
    dbus-run-session -- xvfb-run python3 linux-tray.py target/debug
It uses a temporary HOME and state folder, so it needs a debug build. The session it stops with SIGSTOP is its own.
"""
import os
import random
import shutil
import signal
import subprocess
import sys
import tempfile
import time

import dbus
import dbus.mainloop.glib
import dbus.service
from gi.repository import GLib

WATCHER = "org.kde.StatusNotifierWatcher"
ITEM = "org.kde.StatusNotifierItem"
MENU = "com.canonical.dbusmenu"
PORTAL = "org.freedesktop.portal.Desktop"
PORTAL_SETTINGS = "org.freedesktop.portal.Settings"
SCHEME = ("org.freedesktop.appearance", "color-scheme")
DARK, LIGHT = 1, 2
# `ON_DARK` and `ON_LIGHT` in icon.rs.
WHITE, BLACK = 0xFF, 0x1A
QUIET_SECS = 65
# `PANEL_RESTART` in tray_linux.rs.
PANEL_RESTART_SECS = 10
# One tick of a minute or two, and a few threads that work on each.
QUIET_WAKES = 40
STALE_SECS = 2.0
# `OPEN` and `SLOW_SYNC` in sync.rs.
FAST_READS_SECS = 60
SLOW_READ_SECS = 1.7
SLOW_HANGS = 5
# The whole script takes about 4 minutes.
TIME_LIMIT_SECS = 480
CALL_LIMIT_SECS = 40
UNKNOWN = "The session status is not known."
IDLE = "Not keeping awake"
# `UPDATED` in launch.rs.
UPDATED = "keepwake was updated, moved or removed. Quit it, then start it again from its new place."
KILLED = "Ended early: it stopped unexpectedly"
DESKTOP_LOST = "The desktop can still put the computer or its screen to sleep."
POWER = "org.freedesktop.PowerManagement"

NAMES = ["keepwake", "keepwake-tray"]
home = tempfile.mkdtemp(prefix="kw-tray-")
# A copy, because the script replaces and removes them.
programs = os.path.join(home, "programs")
os.mkdir(programs)
for name in NAMES:
    shutil.copy2(os.path.join(sys.argv[1], name), programs)
state = os.path.join(home, "state")
env = dict(os.environ, HOME=home, KEEPWAKE_TEST_STATE_DIR=state)
env.pop("XDG_CONFIG_HOME", None)
env["XDG_CURRENT_DESKTOP"] = "KDE"
dbus.mainloop.glib.DBusGMainLoop(set_as_default=True)
bus = dbus.SessionBus()
failed = []


class Panel(dbus.service.Object):
    """The part of a desktop that shows tray icons."""

    def __init__(self):
        self.name = dbus.service.BusName(WATCHER, bus)
        super().__init__(self.name, "/StatusNotifierWatcher")
        self.items = []

    @dbus.service.method(WATCHER, in_signature="s", sender_keyword="sender")
    def RegisterStatusNotifierItem(self, item, sender):
        self.items.append(sender)

    @dbus.service.method(dbus.PROPERTIES_IFACE, in_signature="ss", out_signature="v")
    def Get(self, interface, name):
        return True


class Power(dbus.service.Object):
    """The part of a desktop that puts the computer to sleep."""

    def __init__(self):
        self.name = dbus.service.BusName(POWER, bus)
        super().__init__(self.name, "/org/freedesktop/PowerManagement/Inhibit")

    @dbus.service.method(POWER + ".Inhibit", in_signature="ss", out_signature="u")
    def Inhibit(self, app, reason):
        return 7


class Portal(dbus.service.Object):
    """The part of a desktop that tells its colours."""

    def __init__(self, scheme):
        self.scheme = scheme
        self.name = dbus.service.BusName(PORTAL, bus)
        super().__init__(self.name, "/org/freedesktop/portal/desktop")

    @dbus.service.method(PORTAL_SETTINGS, in_signature="ss", out_signature="v")
    def Read(self, group, key):
        return dbus.UInt32(self.scheme, variant_level=1)

    @dbus.service.signal(PORTAL_SETTINGS, signature="ssv")
    def SettingChanged(self, group, key, value):
        pass

    def change(self, scheme):
        self.scheme = scheme
        self.SettingChanged(*SCHEME, dbus.UInt32(scheme))


def spin(seconds=0.0, until=lambda: False):
    end = time.monotonic() + seconds
    while time.monotonic() < end and not until():
        GLib.MainContext.default().iteration(False)
        time.sleep(0.002)
    return until()


def check(name, ok, detail=""):
    print(("ok    " if ok else "FAILED"), name, detail, flush=True)
    if not ok:
        failed.append(name)


def cli(*args):
    return subprocess.run([programs + "/keepwake", *args], env=env, capture_output=True, text=True, timeout=CALL_LIMIT_SECS)


def menu_of(panel):
    return dbus.Interface(bus.get_object(panel.items[-1], "/MenuBar"), MENU)


def labels(panel):
    _, (_, _, children) = menu_of(panel).GetLayout(0, -1, dbus.Array([], signature="s"))
    return [(int(c[0]), str(c[1].get("label", "---")), bool(c[1].get("enabled", True))) for c in children]


def open_menu(panel):
    """What a desktop does on a click: it asks, and then it draws the answer."""
    start = time.monotonic()
    menu_of(panel).AboutToShow(0)
    took = time.monotonic() - start
    return labels(panel)[0][1], took


def shade(panel):
    """The grey of the icon, from its first solid pixel."""
    item = dbus.Interface(bus.get_object(panel.items[-1], "/StatusNotifierItem"), dbus.PROPERTIES_IFACE)
    data = bytes(item.Get(ITEM, "IconPixmap")[0][2])
    return next(data[i + 1] for i in range(0, len(data), 4) if data[i] == 0xFF)


def click(panel, label):
    # An item is off while a job runs.
    spin(5, lambda: (label, True) in [(text, on) for _, text, on in labels(panel)])
    number = next(i for i, text, _ in labels(panel) if text == label)
    menu_of(panel).Event(number, "clicked", dbus.String("", variant_level=1), dbus.UInt32(0))


def start_tray():
    return subprocess.Popen([programs + "/keepwake-tray"], env=env, stderr=subprocess.DEVNULL)


def children(pid):
    out = subprocess.run(["ps", "-o", "args=", "--ppid", str(pid)], capture_output=True, text=True)
    return out.stdout


def window_pid(pid):
    """The window process of the tray, or None."""
    out = subprocess.run(["ps", "-o", "pid=,args=", "--ppid", str(pid)], capture_output=True, text=True)
    return next((int(line.split()[0]) for line in out.stdout.splitlines() if "--settings" in line), None)


def switches(pid):
    """How often each thread of the process went to sleep, by thread."""
    counts = {}
    for task in os.listdir(f"/proc/{pid}/task"):
        with open(f"/proc/{pid}/task/{task}/status") as status:
            fields = dict(line.split(":", 1) for line in status)
        counts[f"{fields['Name'].strip()} {task}"] = int(fields["voluntary_ctxt_switches"])
    return counts


def last_shown(panel, text, seconds):
    """How long the menu still gave an older text than this one: up to the start of the last request that
    got it, and up to the first answer with the new text. The change came between the two."""
    begin = last = time.monotonic()
    while last - begin < seconds:
        asked = time.monotonic()
        if labels(panel)[0][1] == text:
            return last - begin, time.monotonic() - begin
        last = asked
        spin(0.002)
    return last - begin, None


def session_pid():
    with open(os.path.join(state, "lock")) as lock:
        return int(lock.read())


cli("status")
if not os.path.isdir(state):
    shutil.rmtree(home)
    sys.exit("This is a release build, which would use your real state folder. Use a debug build.")

def out_of_time(*_):
    raise TimeoutError(f"The checks took more than {TIME_LIMIT_SECS} seconds.")


signal.signal(signal.SIGALRM, out_of_time)
signal.alarm(TIME_LIMIT_SECS)
tray = window = None
try:
    window = subprocess.Popen([programs + "/keepwake-tray", "--settings"], env=env, stdin=subprocess.PIPE)
    spin(3)
    check("the window stays while its pipe is open", window.poll() is None, f"exit code {window.poll()}")
    window.stdin.close()
    spin(30, lambda: window.poll() is not None)
    check("the window ends when its pipe closes", window.poll() == 0, f"exit code {window.poll()}")

    tray = start_tray()
    found = spin(10, lambda: "--settings" in children(tray.pid))
    check("without a panel the window opens", found)
    tray.kill()
    tray.wait()

    panel = Panel()
    portal = Portal(LIGHT)
    tray = start_tray()
    check("the tray registers", spin(10, lambda: bool(panel.items)))
    check("a dark icon on a light desktop", spin(5, lambda: shade(panel) == BLACK))
    portal.change(DARK)
    check("a white icon when the desktop gets dark", spin(5, lambda: shade(panel) == WHITE))

    # No menu has opened yet, so the tray does not read more often than once a minute.
    spin(2)
    before = switches(tray.pid)
    time.sleep(QUIET_SECS)
    sleeps = {name: count - before.get(name, 0) for name, count in switches(tray.pid).items()}
    print(f"      thread sleeps in {QUIET_SECS} s with everything closed: {sleeps}")
    check("a closed tray sleeps", sum(sleeps.values()) <= QUIET_WAKES)

    assert cli("start", "-b", "10m").returncode == 0
    check("a closed menu follows a start", spin(5, lambda: labels(panel)[0][1].startswith("Awake: ")))
    pid = session_pid()
    os.kill(pid, signal.SIGSTOP)
    spin(3)
    text, took = open_menu(panel)
    check("first view of a hung session", text == UNKNOWN and took < 0.5, f"{text!r} in {took * 1000:.0f} ms")
    os.kill(pid, signal.SIGCONT)
    spin(0.3)
    text, took = open_menu(panel)
    check("first view after the recovery", text.startswith("Awake: "), f"{text!r} in {took * 1000:.0f} ms")
    cli("stop")
    text, took = open_menu(panel)
    check("idle", text == IDLE, f"{text!r} in {took * 1000:.0f} ms")

    assert cli("start", "-b", "10m").returncode == 0
    text, took = open_menu(panel)
    check("first view after a start in a terminal", text.startswith("Awake: "), f"{text!r} in {took * 1000:.0f} ms")
    pid = session_pid()
    check("no desktop service", DESKTOP_LOST in [text for _, text, _ in labels(panel)])
    Power()
    gone = spin(10, lambda: DESKTOP_LOST not in [text for _, text, _ in labels(panel)])
    check("a desktop service that starts takes the warning away", gone)
    # This process cannot answer while it waits for `keepwake start`.
    bus.release_name(POWER)
    check("a service that stops brings it back", spin(5, lambda: DESKTOP_LOST in [text for _, text, _ in labels(panel)]))

    # The menu counts as open now, so a change shows without a new AboutToShow.
    os.kill(pid, signal.SIGSTOP)
    begin = time.monotonic()
    known = spin(5, lambda: labels(panel)[0][1] == UNKNOWN)
    took = time.monotonic() - begin
    check("an open menu says that a hung session is not known", known and took < STALE_SECS, f"after {took:.2f} s")
    os.kill(pid, signal.SIGCONT)
    begin = time.monotonic()
    back = spin(5, lambda: labels(panel)[0][1].startswith("Awake: "))
    took = time.monotonic() - begin
    check("an open menu shows the recovery", back and took < STALE_SECS, f"after {took:.2f} s")

    # The menu stays open for so long that the fast reads end.
    spin(FAST_READS_SECS + 5)
    for _ in range(SLOW_HANGS):
        spin(random.uniform(0, SLOW_READ_SECS))
        os.kill(pid, signal.SIGSTOP)
        old, new = last_shown(panel, UNKNOWN, 10)
        # Only an old text in an answer to a request after the limit is a sure failure.
        check("a menu that is open for a minute still says so", new and old <= STALE_SECS, f"after {old:.3f} to {new or 0:.3f} s")
        os.kill(pid, signal.SIGCONT)
        check("and shows the recovery", spin(5, lambda: labels(panel)[0][1].startswith("Awake: ")))

    os.kill(pid, signal.SIGKILL)
    begin = time.monotonic()
    gone = spin(5, lambda: labels(panel)[0][1] == KILLED)
    check("a killed session", gone, f"after {time.monotonic() - begin:.2f} s")
    assert cli("start", "-b", "10m").returncode == 0
    check("a start without a new open", spin(5, lambda: labels(panel)[0][1].startswith("Awake: ")))
    click(panel, "Stop")
    check("Stop in the menu ends the session", spin(10, lambda: cli("status").returncode == 3))
    click(panel, "Start for 1 hour")
    check("a start in the menu", spin(10, lambda: labels(panel)[0][1].startswith("Awake: ")))
    cli("stop")

    # Many opens while the tray itself is busy: none may wait for the other for ever.
    slowest = 0.0
    for turn in range(200):
        if turn % 20 == 0:
            subprocess.Popen([programs + "/keepwake", *(["start", "-b", "10m"] if turn % 40 == 0 else ["stop"])],
                             env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).wait()
        slowest = max(slowest, open_menu(panel)[1])
    check("200 opens during changes", slowest < 1, f"slowest {slowest * 1000:.0f} ms")
    cli("stop")

    os.rename(os.path.join(home, ".config", "keepwake"), os.path.join(home, ".config", "old"))
    text, _ = open_menu(panel)
    check("a missing settings folder", text == IDLE, repr(text))

    seen = len(panel.items)
    bus.release_name(WATCHER)
    spin(3)
    bus.request_name(WATCHER)
    check("the tray comes back with the panel", spin(10, lambda: len(panel.items) > seen))
    opened = spin(PANEL_RESTART_SECS + 5, lambda: "--settings" in children(tray.pid))
    check("a panel that restarts opens no window", not opened)
    portal.change(LIGHT)
    check("the icon still follows the colours", spin(5, lambda: shade(panel) == BLACK))

    bus.release_name(WATCHER)
    begin = time.monotonic()
    opened = spin(PANEL_RESTART_SECS + 10, lambda: "--settings" in children(tray.pid))
    took = time.monotonic() - begin
    check("a panel that stays away opens the window", opened and took >= PANEL_RESTART_SECS - 0.5, f"after {took:.1f} s")
    seen = len(panel.items)
    bus.request_name(WATCHER)
    check("the tray comes back after that too", spin(10, lambda: len(panel.items) > seen))
    click(panel, "Quit")
    check("Quit", spin(10, lambda: tray.poll() is not None), f"exit code {tray.poll()}")

    env["XDG_CURRENT_DESKTOP"] = "ubuntu:GNOME"
    seen = len(panel.items)
    tray = start_tray()
    spin(10, lambda: len(panel.items) > seen)
    black = spin(2, lambda: shade(panel) == BLACK)
    check("the icon stays white on GNOME", len(panel.items) > seen and not black)

    # An update renames new files over both programs.
    for name in NAMES:
        new = os.path.join(programs, "new")
        shutil.copy2(os.path.join(programs, name), new)
        os.replace(new, os.path.join(programs, name))
    check("the running tray is the old file", os.readlink(f"/proc/{tray.pid}/exe").endswith(" (deleted)"))
    click(panel, "Start for 1 hour")
    check("a start after an update", spin(10, lambda: labels(panel)[0][1].startswith("Awake: ")), repr(labels(panel)[0][1]))
    click(panel, "Settings...")
    opened = spin(10, lambda: window_pid(tray.pid)) and not spin(3, lambda: window_pid(tray.pid) is None)
    check("the window opens after an update", opened)
    if opened:
        exe = os.readlink(f"/proc/{window_pid(tray.pid)}/exe")
        check("it is the new program", exe == os.path.join(programs, "keepwake-tray"), exe)
        os.kill(window_pid(tray.pid), signal.SIGKILL)
    spin(5, lambda: window_pid(tray.pid) is None)
    cli("stop")

    # An update that installs into a new folder removes the old one.
    os.rename(programs, programs + "-gone")
    for label in ["Start for 1 hour", "Settings..."]:
        click(panel, "Keep screen on")  # takes an older message away
        spin(1)
        before = labels(panel)[0][1]
        click(panel, label)
        told = spin(5, lambda: labels(panel)[0][1] == UPDATED)
        check(f"'{label}' without the programs", told and before != UPDATED, f"{before!r}, then {labels(panel)[0][1]!r}")
    os.rename(programs + "-gone", programs)
finally:
    signal.alarm(0)
    for process in [tray, window]:
        if process and process.poll() is None:
            process.kill()
    if os.path.isdir(programs + "-gone"):
        os.rename(programs + "-gone", programs)
    try:
        os.kill(session_pid(), signal.SIGCONT)
    except (OSError, ValueError):
        pass
    cli("stop")
    shutil.rmtree(home, ignore_errors=True)
sys.exit(f"{len(failed)} failed: {failed}" if failed else 0)
