# systemd, logind, a D-Bus service mock and a screen without hardware for the tests that run.sh starts.
FROM ubuntu:26.04@sha256:a8417def3fc37c2d8cf513fe69ef871d415a45a27847779fae461c5047710edd
RUN apt-get update \
 && apt-get install -y --no-install-recommends \
    dbus dbus-user-session libpam-systemd login polkitd python3-dbusmock python3-gi systemd systemd-sysv \
    libx11-xcb1 libxcursor1 libxi6 libxkbcommon-x11-0 mesa-vulkan-drivers procps python3-dbus xauth xvfb \
 && rm -rf /var/lib/apt/lists/* \
 && useradd --create-home tester
STOPSIGNAL SIGRTMIN+3
CMD ["/sbin/init"]
