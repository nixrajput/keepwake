// The inhibitor list is the file named by FAKE_LOCKS, one "<what> <pid>" per line.
// FAKE_DESKTOP names the one desktop service that runs, and that service holds a block.
// FAKE_END is a file. The fake makes it when it shows a lock, and then waits until the tool has ended.
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/wait.h>
#include <systemd/sd-bus.h>

struct sd_bus_message {
    int desktop;
    FILE *locks;
    char what[64];
};

int sd_bus_open_system(sd_bus **bus) { *bus = (sd_bus *)1; return 0; }
int sd_bus_open_user(sd_bus **bus) { *bus = (sd_bus *)2; return getenv("FAKE_DESKTOP") ? 0 : -1; }

// The names that keepwake itself calls, see crates/keepwake/src/platform/linux/inhibit.rs.
static const char *desktops[][4] = {
    {"org.gnome.SessionManager", "/org/gnome/SessionManager", "org.gnome.SessionManager", "IsInhibited"},
    {"org.freedesktop.PowerManagement", "/org/freedesktop/PowerManagement/Inhibit",
     "org.freedesktop.PowerManagement.Inhibit", "HasInhibit"},
};

static int desktop_answers(const char *destination, const char *path, const char *interface, const char *member) {
    for (int i = 0; i < 2; i++)
        if (!strcmp(destination, desktops[i][0]) && !strcmp(destination, getenv("FAKE_DESKTOP")) &&
            !strcmp(path, desktops[i][1]) && !strcmp(interface, desktops[i][2]) && !strcmp(member, desktops[i][3]))
            return 1;
    return 0;
}

int sd_bus_call_method(sd_bus *bus, const char *destination, const char *path, const char *interface,
                       const char *member, sd_bus_error *error, sd_bus_message **reply, const char *types, ...) {
    (void)error, (void)types;
    int desktop = bus == (sd_bus *)2;
    if (desktop ? !desktop_answers(destination, path, interface, member) : strcmp(member, "ListInhibitors") != 0)
        return -1;
    *reply = calloc(1, sizeof **reply);
    (*reply)->desktop = desktop;
    if (desktop) return 0;
    (*reply)->locks = fopen(getenv("FAKE_LOCKS"), "r");  // no file means no locks
    return 0;
}

int sd_bus_message_enter_container(sd_bus_message *reply, char type, const char *contents) {
    (void)reply, (void)type, (void)contents;
    return 1;
}

int sd_bus_message_read(sd_bus_message *reply, const char *types, ...) {
    unsigned pid;
    va_list out;
    if (reply->desktop) {
        va_start(out, types);
        *va_arg(out, int *) = 1;
        va_end(out);
        return 1;
    }
    if (!reply->locks || fscanf(reply->locks, "%63s %u", reply->what, &pid) != 2) return 0;
    if (getenv("FAKE_END")) {
        siginfo_t ended;
        fclose(fopen(getenv("FAKE_END"), "w"));
        waitid(P_ALL, 0, &ended, WEXITED | WNOWAIT);  // the probe can still wait for it
    }
    va_start(out, types);
    *va_arg(out, const char **) = reply->what;
    *va_arg(out, const char **) = "who";
    *va_arg(out, const char **) = "why";
    *va_arg(out, const char **) = "block";
    *va_arg(out, uint32_t *) = 0;
    *va_arg(out, uint32_t *) = pid;
    va_end(out);
    return 1;
}

sd_bus_message *sd_bus_message_unref(sd_bus_message *reply) {
    if (reply) {
        if (reply->locks) fclose(reply->locks);
        free(reply);
    }
    return NULL;
}
