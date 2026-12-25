#!/usr/bin/env bash
# Runs the ignored Linux tests and the tray in a container. $1 is the test program of the keepwake
# library, $2 the folder with debug builds of both programs.
# A container has no virtual terminals, so logind accepts a local session on seat0 there.
set -euo pipefail
program=$(realpath "$1")
programs=$(realpath "$2")
here=$(dirname "$(realpath "$0")")
script=$(realpath "$here/../../crates/keepwake-tray/tests/manual/linux-tray.py")
# More than the time limit of the script itself, which also cleans up.
tray_limit=600
name=zz-keepwake-linux-services

docker build --quiet --tag "$name" "$here" >/dev/null
docker run --detach --name "$name" --network none \
    --cap-add SYS_ADMIN --security-opt seccomp=unconfined --security-opt apparmor=unconfined \
    --cgroupns private --tmpfs /run --tmpfs /run/lock --tmpfs /tmp:exec --env container=docker \
    --volume "$program:/keepwake-tests:ro" --volume "$programs:/programs:ro" \
    --volume "$script:/linux-tray.py:ro" "$name" \
    sh -c 'mount -o remount,rw /sys/fs/cgroup && exec /sbin/init' >/dev/null
trap 'docker rm --force "$name" >/dev/null' EXIT
timeout 60 docker exec "$name" sh -c \
    'until systemctl is-active --quiet multi-user.target 2>/dev/null; do sleep 0.2; done'

as_tester() {
    docker exec "$name" systemd-run --quiet --collect --pipe --wait \
        --property PAMName=login --property User=tester --property WorkingDirectory=/tmp \
        --setenv XDG_SEAT=seat0 "$@"
}

# One thread, because the tests read the same list of locks.
for group in desktop_ logind_; do
    output=$(as_tester /keepwake-tests --ignored --test-threads=1 "$group" 2>&1) ||
        { echo "$output" && exit 1; }
    echo "$output"
    # A renamed test must not turn this job into a check of nothing.
    [[ $output =~ test\ result:\ ok\.\ [1-9] ]] || { echo "No test matches '$group'." && exit 1; }
done

echo "The tray with a fake panel:"
as_tester --property "RuntimeMaxSec=$tray_limit" \
    dbus-run-session -- xvfb-run --auto-servernum python3 -u /linux-tray.py /programs ||
    { echo "The tray checks failed. The lines with FAILED and the last line say what." && exit 1; }
