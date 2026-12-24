# Security

This page says what keepwake does with administrator rights, and which risks remain. To report a problem, see [SECURITY.md](../SECURITY.md).

## What keepwake can do

- It has no network code. It does not update itself and sends nothing.
- It reads the command line, one settings file, and requests from programs of the same user.
- Another user cannot read, start or stop your session. The connection checks the user at both ends.
- On Linux, the folder of a session is in `/var/tmp`, where every user can create files. keepwake uses it only if you own it and nobody else can open it. Another user can take its name first, and then you cannot start a session until an administrator deletes that folder.
- It never stores or reads a password.

## What runs with administrator rights

| System | Without `--lid` | With `--lid` |
| --- | --- | --- |
| macOS | nothing | the lid guard, as root |
| Linux | nothing | nothing. logind decides with polkit |
| Windows | nothing | nothing extra. The lid guard has the rights of the user |

The lid guard is a second `keepwake` process. It exists because the setting must also come back when the session is killed.

On macOS, the lid guard:

1. saves the current lid setting in `/private/var/db/keepwake`, a folder that only root can open
2. turns the setting on, and waits until the session ends for any reason
3. restores the saved value and exits. If that fails, it tries again every 5 seconds until it works

It takes no input except the end of the session, and it starts no other program. `sudo` or the password dialog of macOS asks for the password.

On Windows, the lid guard does the same with the lid action of the power plan. It tries again every 2 seconds, until the restore works, a group policy forbids it, or the user signs out. If another program ends the guard, for example because all of them are in one Windows job, the setting stays changed until `keepwake stop` restores it. keepwake refuses `--lid` if it sees such a job, and warns if it cannot rule one out. The saved value is in `%ProgramData%\keepwake`. Every user of the computer can change that file, because any user may have to restore the setting. By default, every user can also change the setting itself. keepwake creates this folder. An installer must not create it, because it would then have the wrong access rules.

## Accepted risk on macOS

**A program that already runs as you can replace the `keepwake` file before you type the password. The replaced file then runs as root.**

keepwake refuses `--lid` when the owner or the permission bits of its file, or of a folder above it, let another user without administrator rights replace it. It does not read access control lists (ACLs), so it misses a right that only an ACL gives. It also cannot protect the file from your own programs. The same risk exists for every program in your home folder that you start with `sudo`. A full fix needs a signed helper that root owns.

To avoid the risk, do not use `--lid`, or keep the program in a folder that only root can change.

## Dependencies

CI checks the dependencies for known vulnerabilities with `cargo deny`.
