// The inhibitor list is the file named by FAKE_LOCKS, one "<what> <pid>" per line. There is no desktop.
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <systemd/sd-bus.h>

struct sd_bus_message {
    FILE *locks;
    char what[64];
};

int sd_bus_open_system(sd_bus **bus) { *bus = (sd_bus *)1; return 0; }
int sd_bus_open_user(sd_bus **bus) { (void)bus; return -1; }

int sd_bus_call_method(sd_bus *bus, const char *destination, const char *path, const char *interface,
                       const char *member, sd_bus_error *error, sd_bus_message **reply, const char *types, ...) {
    (void)bus, (void)destination, (void)path, (void)interface, (void)error, (void)types;
    if (strcmp(member, "ListInhibitors")) return -1;
    *reply = calloc(1, sizeof **reply);
    (*reply)->locks = fopen(getenv("FAKE_LOCKS"), "r");  // no file means no locks
    return 0;
}

int sd_bus_message_enter_container(sd_bus_message *reply, char type, const char *contents) {
    (void)reply, (void)type, (void)contents;
    return 1;
}

int sd_bus_message_read(sd_bus_message *reply, const char *types, ...) {
    unsigned pid;
    if (!reply->locks || fscanf(reply->locks, "%63s %u", reply->what, &pid) != 2) return 0;
    va_list out;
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
