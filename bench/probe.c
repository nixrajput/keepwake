// probe <active|kill9> <need> cmd [args...]   |   probe held <pgid>
// Starts cmd in a new process group and polls the OS until that group holds every block in <need>,
// a bit mask (0 = any one block). kill9 then SIGKILLs only the group leader and reports whether a
// block or a child outlives it. SIGINT, SIGTERM and SIGHUP kill the group before the probe exits.
// Build: macOS -framework IOKit -framework CoreFoundation; Linux -lsystemd.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <spawn.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#define ACTIVE_LIMIT_NS 10000000000ULL
#define RELEASE_LIMIT_NS 3000000000ULL
#define EXIT_LIMIT_NS 500000000ULL
// A block whose process is dead: something that outlived it holds the block. The same bit as in bench.py.
#define ORPHAN_LOCK 8

extern char **environ;

static uint64_t now_ns(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return (uint64_t)t.tv_sec * 1000000000ULL + (uint64_t)t.tv_nsec;
}

// The process group of the tool that runs now, or 0. Only this group is ever signalled.
static volatile pid_t group;

static void reap(void) {
    if (group > 0) killpg(group, SIGKILL);
}

static void stopped(int number) {
    reap();
    _exit(128 + number);
}

static void die(const char *error) {
    reap();
    printf("error=%s\n", error);
    exit(1);
}

#if defined(__APPLE__) && !defined(FAKE_LOGIND)  // the tests run the other branch
#include <CoreFoundation/CoreFoundation.h>
#include <IOKit/pwr_mgt/IOPMLib.h>

// The same bits as in bench.py.
#define SYSTEM_SLEEP 1
#define OTHER_ASSERTION 2

static int held_by_group(pid_t pg) {
    CFDictionaryRef d = NULL;
    if (IOPMCopyAssertionsByProcess(&d) != kIOReturnSuccess) die("iokit");
    if (!d) return 0;
    CFIndex n = CFDictionaryGetCount(d);
    const void **keys = malloc((size_t)n * sizeof(void *)), **values = malloc((size_t)n * sizeof(void *));
    CFDictionaryGetKeysAndValues(d, keys, values);
    int mask = 0;
    for (CFIndex i = 0; i < n; i++) {
        int pid = 0;
        CFNumberGetValue((CFNumberRef)keys[i], kCFNumberIntType, &pid);
        if (pid <= 0 || getpgid(pid) != pg) continue;
        CFArrayRef list = (CFArrayRef)values[i];
        for (CFIndex j = 0; j < CFArrayGetCount(list); j++) {
            CFStringRef type = CFDictionaryGetValue(CFArrayGetValueAtIndex(list, j), kIOPMAssertionTypeKey);
            mask |= type && CFEqual(type, kIOPMAssertionTypePreventUserIdleSystemSleep) ? SYSTEM_SLEEP
                                                                                        : OTHER_ASSERTION;
        }
    }
    free(keys);
    free(values);
    CFRelease(d);
    return mask;
}
#else
#include <systemd/sd-bus.h>

// The same bits as in bench.py.
#define LOGIND_SLEEP 1
#define LOGIND_IDLE 2
#define DESKTOP 4

static sd_bus *system_bus, *user_bus;

static void connect_buses(void) {
    if (system_bus) return;
    if (sd_bus_open_system(&system_bus) < 0) die("no-system-bus");
    if (sd_bus_open_user(&user_bus) < 0) user_bus = NULL;
}

static int desktop_flag(const char *name, const char *path, const char *interface, const char *member, int gnome) {
    sd_bus_message *reply = NULL;
    int value = 0, r;
    connect_buses();
    if (!user_bus) return 0;
    r = gnome ? sd_bus_call_method(user_bus, name, path, interface, member, NULL, &reply, "u", 4u | 8u)
              : sd_bus_call_method(user_bus, name, path, interface, member, NULL, &reply, "");
    if (r >= 0 && sd_bus_message_read(reply, "b", &value) < 0) value = 0;
    sd_bus_message_unref(reply);
    return value;
}

static int gnome_flag(void) {
    return desktop_flag("org.gnome.SessionManager", "/org/gnome/SessionManager", "org.gnome.SessionManager",
                        "IsInhibited", 1);
}

static int pm_flag(void) {
    return desktop_flag("org.freedesktop.PowerManagement", "/org/freedesktop/PowerManagement/Inhibit",
                        "org.freedesktop.PowerManagement.Inhibit", "HasInhibit", 0);
}

// Desktop inhibitors name no pid, so the machine must hold none before a tool starts.
static int desktop_busy(void) { return gnome_flag() || pm_flag(); }

static int held_by_group(pid_t pg) {
    connect_buses();
    sd_bus_message *reply = NULL;
    const char *what, *who, *why, *mode;
    uint32_t uid, pid;
    int mask = 0;
    if (sd_bus_call_method(system_bus, "org.freedesktop.login1", "/org/freedesktop/login1",
                           "org.freedesktop.login1.Manager", "ListInhibitors", NULL, &reply, "") < 0 ||
        sd_bus_message_enter_container(reply, 'a', "(ssssuu)") < 0)
        die("no-logind");
    while (sd_bus_message_read(reply, "(ssssuu)", &what, &who, &why, &mode, &uid, &pid) > 0) {
        int bits = (strstr(what, "sleep") ? LOGIND_SLEEP : 0) | (strstr(what, "idle") ? LOGIND_IDLE : 0);
        if (strcmp(mode, "block") || !bits) continue;
        if (getpgid((pid_t)pid) == pg) mask |= bits;
        else if (kill((pid_t)pid, 0) < 0 && errno == ESRCH) mask |= ORPHAN_LOCK;
    }
    sd_bus_message_unref(reply);
    return mask | (desktop_busy() ? DESKTOP : 0);
}
#endif

int main(int argc, char **argv) {
    if (argc == 3 && !strcmp(argv[1], "held")) {
        printf("held=%d\n", held_by_group((pid_t)atoi(argv[2])));
        return 0;
    }
    if (argc < 4 || (strcmp(argv[1], "active") && strcmp(argv[1], "kill9"))) {
        fprintf(stderr, "usage: probe <active|kill9> <need> cmd [args...] | probe held <pgid>\n");
        return 2;
    }
    int kill9 = !strcmp(argv[1], "kill9"), need = atoi(argv[2]);
    char **command = &argv[3];

    // Blocked around the start, so that no signal arrives between the tool and its group number.
    sigset_t stops, none;
    sigemptyset(&none);
    sigemptyset(&stops);
    struct sigaction action = {.sa_handler = stopped};
    int signals[] = {SIGINT, SIGTERM, SIGHUP};
    for (int i = 0; i < 3; i++) {
        sigaddset(&stops, signals[i]);
        sigaction(signals[i], &action, NULL);
    }

    posix_spawnattr_t attr;
    posix_spawnattr_init(&attr);
    posix_spawnattr_setflags(&attr, POSIX_SPAWN_SETPGROUP | POSIX_SPAWN_SETSIGMASK);
    posix_spawnattr_setpgroup(&attr, 0);
    posix_spawnattr_setsigmask(&attr, &none);
    posix_spawn_file_actions_t fa;
    posix_spawn_file_actions_init(&fa);
    posix_spawn_file_actions_addopen(&fa, 0, "/dev/null", O_RDONLY, 0);
    posix_spawn_file_actions_addopen(&fa, 1, "/dev/null", O_WRONLY, 0);
    posix_spawn_file_actions_addopen(&fa, 2, "/dev/null", O_WRONLY, 0);

    // Group 0 owns nothing, so this sees only blocks that are already there.
    if (held_by_group(0)) die("baseline-busy");
    pid_t pid;
    sigprocmask(SIG_BLOCK, &stops, NULL);
    uint64_t t0 = now_ns();
    if (posix_spawnp(&pid, command[0], &fa, &attr, command, environ) != 0) die("spawn-failed");
    group = pid;
    sigprocmask(SIG_UNBLOCK, &stops, NULL);
    uint64_t t1 = 0;
    while (now_ns() - t0 < ACTIVE_LIMIT_NS) {
        int mask = held_by_group(pid);
        if ((mask & ~ORPHAN_LOCK) && (mask & need) == need) { t1 = now_ns(); break; }
        if (waitpid(pid, NULL, WNOHANG) == pid) die("exited-early");
        usleep(100);
    }
    if (!t1) die("timeout");
    double active_ms = (double)(t1 - t0) / 1e6;

    if (!kill9) {
        killpg(pid, SIGTERM);
        uint64_t end = now_ns() + RELEASE_LIMIT_NS;
        while (waitpid(pid, NULL, WNOHANG) == 0 && now_ns() < end) usleep(1000);
        killpg(pid, SIGKILL);
        waitpid(pid, NULL, 0);
        printf("active_ms=%.3f\n", active_ms);
        return 0;
    }
    int status;
    kill(pid, SIGKILL);
    waitpid(pid, &status, 0);
    uint64_t t2 = now_ns();
    // kill also succeeds on a tool that has ended but was not waited for.
    if (!WIFSIGNALED(status) || WTERMSIG(status) != SIGKILL) die("exited-early");
    int leaked = 1, mask = 0;
    while (now_ns() - t2 < RELEASE_LIMIT_NS) {
        mask = held_by_group(pid);
        if (!mask) { leaked = 0; break; }
        usleep(1000);
    }
    double release_ms = (double)(now_ns() - t2) / 1e6;
    int orphans = 1;
    uint64_t t3 = now_ns();
    while (orphans && now_ns() - t3 < EXIT_LIMIT_NS) {
        orphans = killpg(pid, 0) == 0;
        usleep(1000);
    }
    orphans |= (mask & ORPHAN_LOCK) != 0;  // its holder may have left the group
    killpg(pid, SIGKILL);  // only the group that this probe started
    printf("active_ms=%.3f leaked=%d release_ms=%.1f orphans=%d\n", active_ms, leaked, release_ms, orphans);
    return 0;
}
