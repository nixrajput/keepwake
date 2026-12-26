# systemd, logind and a D-Bus service mock for the tests that run.sh starts.
FROM ubuntu:26.04@sha256:a8417def3fc37c2d8cf513fe69ef871d415a45a27847779fae461c5047710edd
RUN apt-get update \
 && apt-get install -y --no-install-recommends \
    dbus dbus-user-session libpam-systemd login polkitd python3-dbusmock python3-gi systemd systemd-sysv \
 && rm -rf /var/lib/apt/lists/* \
 && useradd --create-home tester
STOPSIGNAL SIGRTMIN+3
CMD ["/sbin/init"]
