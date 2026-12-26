# Limits

These limits come from how each system works. They are not all tested on hardware yet.

## Differences between the systems

- `--while` with a name: Windows ignores upper and lower case and `.exe`. It fails if it cannot open a process with that name. Linux finds a name with more than 15 characters only for your own processes.
- When you sign out, a background session continues on macOS and ends on Windows. On Linux, it depends on the login settings. This is not tested.
- If a session hangs, only macOS ends its request to stay awake, about one minute after the end time. It comes later if the computer slept, and it does not cover `--while` or the lid setting.
- `status` shows the time zone by name on macOS and Linux, and as an offset from UTC on Windows.
- If the system reports a battery but not the power source, Linux and Windows count it as battery power for the battery limit.

## Lid closed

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

## macOS

- `--lid` needs administrator rights. It asks with `sudo` in a terminal, and with the password dialog of the system otherwise.
- `--lid` uses a private Apple interface, which an update of macOS can change.

## Linux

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

## Windows

- **On battery, a laptop with Modern Standby can sleep during a session.** Windows can end the request 5 minutes after the sleep timeout. This applies with and without `--lid`. To check for Modern Standby, run `powercfg /a` and look for "S0 Low Power Idle".
- `--lid` changes the lid action of the active power plan, on battery and on mains.
- If somebody sets the clock back and the computer then sleeps, a session can end late, by the length of that change at most.
- Some programs end everything that they started when they close. In a terminal of such a program, `--lid` fails with exit code 5. Use another terminal then.
- keepwake cannot always see if such a program started it. `start --lid` then prints a warning and continues. If that program closes and ends the session and its lid guard, the lid setting stays changed until you run `keepwake stop`.
- The tray does not show this warning. The same can happen to a session that you start from the tray.
