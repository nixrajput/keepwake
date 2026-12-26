// A stand-in for libsystemd, so that the logind branch of probe.c runs in a test on any POSIX system.
#include <stdint.h>
typedef struct sd_bus sd_bus;
typedef struct sd_bus_message sd_bus_message;
typedef struct sd_bus_error sd_bus_error;
int sd_bus_open_system(sd_bus **bus);
int sd_bus_open_user(sd_bus **bus);
int sd_bus_call_method(sd_bus *bus, const char *destination, const char *path, const char *interface,
                       const char *member, sd_bus_error *error, sd_bus_message **reply, const char *types, ...);
int sd_bus_message_read(sd_bus_message *reply, const char *types, ...);
int sd_bus_message_enter_container(sd_bus_message *reply, char type, const char *contents);
sd_bus_message *sd_bus_message_unref(sd_bus_message *reply);
