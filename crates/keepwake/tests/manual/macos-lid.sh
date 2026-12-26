#!/bin/bash
# Manual test of `keepwake start --lid` on a real Mac. It changes the real SleepDisabled setting.
#
#   macos-lid.sh <path to keepwake>          run every case, then check the original value
#   macos-lid.sh <path to keepwake> --check  only show the current state, for example after a restart
#
# WARNING: While a case runs, this Mac does not sleep with the lid closed. Do not put it in a bag.
# Ctrl-C at any step ends the sessions and restores the setting. It can ask for the password again.
set -u

MARKER_DIR=/private/var/db/keepwake
LIMIT=30

BIN=$(cd "$(dirname "${1:?give the path to keepwake}")" && pwd -P)/$(basename "$1")
[ -x "$BIN" ] || { echo "$BIN is not a program"; exit 2; }
[ "$(basename "$BIN")" = keepwake ] || { echo "The program must have the name keepwake"; exit 2; }
[ "$(uname)" = Darwin ] || { echo "This test needs macOS"; exit 2; }
[ "$(id -u)" != 0 ] || { echo "Run this test as a normal user, not with sudo"; exit 2; }

passed=0
failed=0
session=""
dialog=""
pmset_used=""

setting() {
  case $(ioreg -r -k SleepDisabled -d 1 | grep '"SleepDisabled"') in
    *Yes*) echo 1 ;;
    *No*) echo 0 ;;
    *) echo unknown ;;
  esac
}
marker() { [ -e "$MARKER_DIR" ] && echo present || echo absent; }
guard_pid() { pgrep -u root -x keepwake; }
state() { echo "SleepDisabled=$(setting) marker=$(marker) guard=$(guard_pid || echo none)"; }

if [ "${2:-}" = --check ]; then
  state
  exit 0
fi

[ -t 0 ] || { echo "Run this test in a terminal"; exit 2; }
if pgrep -x keepwake >/dev/null || [ "$(marker)" = present ]; then
  state
  echo "A keepwake session is running, or an old one left a marker. End it first."
  exit 2
fi
original=$(setting)
[ "$original" != unknown ] || { echo "SleepDisabled is not readable"; exit 2; }

ok() { passed=$((passed + 1)); echo "  ok    $1"; }
bad() { failed=$((failed + 1)); echo "  FAIL  $1 ($(state))"; }
expect() { if [ "$2" = "$3" ]; then ok "$1"; else bad "$1: expected $3, got $2"; fi; }

# until_is <what> <command> <value>
until_is() {
  local end=$((SECONDS + LIMIT))
  until [ "$($2)" = "$3" ]; do
    if [ $SECONDS -ge $end ]; then bad "$1"; return 1; fi
    sleep 0.2
  done
  ok "$1"
}
restored() {
  until_is "the marker is gone" marker absent
  expect "the value is the original" "$(setting)" "$1"
}

is_keepwake() { [ -n "$1" ] && [ "$(basename "$(ps -o comm= -p "$1")")" = keepwake ]; }

finish() {
  local status=$?
  trap - EXIT
  # Not ignored, because a program that this function starts must still accept Ctrl-C.
  trap : INT TERM HUP
  LIMIT=30
  echo
  echo "Ending every session of this test"
  for pid in $(jobs -pr); do kill "$pid" 2>/dev/null; done
  is_keepwake "$dialog" && kill "$dialog"
  # This also ends a background session, and it repairs the setting if a guard died.
  "$BIN" stop
  local end=$((SECONDS + LIMIT))
  while [ "$(marker)" = present ] && [ $SECONDS -lt $end ]; do sleep 0.2; done
  if [ -n "$pmset_used" ] && [ "$(marker)" = absent ] && [ "$(setting)" != "$original" ]; then
    sudo pmset -a disablesleep "$original"
  fi
  echo
  state
  echo "$passed passed, $failed failed"
  if [ "$(setting)" = "$original" ] && [ "$(marker)" = absent ]; then
    echo "The original value ($original) is back."
  else
    failed=$((failed + 1))
    echo "WARNING: The original value ($original) is NOT back."
    if guard_pid >/dev/null; then
      echo "A lid guard still runs and keeps trying. Do not change the setting or delete its folder."
      echo "Free some disk space, wait a minute, then run: $0 $BIN --check"
    elif [ "$(marker)" = present ]; then
      echo "No lid guard runs. Run: $BIN stop"
      echo "Only if that fails, run:"
      echo "  sudo pmset -a disablesleep $original && sudo rm -rf $MARKER_DIR"
    else
      echo "Run: sudo pmset -a disablesleep $original"
    fi
  fi
  # An interrupt keeps its own code.
  [ "$status" = 0 ] || exit "$status"
  [ "$failed" = 0 ] || exit 1
  exit 0
}
trap finish EXIT
trap 'exit 130' INT TERM HUP

answers() { "$BIN" status 2>/dev/null | grep -qF "(pid $session)" && echo yes || echo no; }
start_foreground() {
  sudo -v || exit 1
  # Job control gives the session its own group. Without it, a background job ignores Ctrl-C.
  set -m
  "$BIN" start --lid 10m &
  session=$!
  set +m
  # The setting can be on before the session starts, so it cannot show that the session is ready.
  until_is "the session answers" answers yes
  expect "the marker is there" "$(marker)" present
  expect "the setting is on" "$(setting)" 1
}

echo "Original value: $original"
[ "$original" = 0 ] || echo "The value is already 1, so most cases cannot show a change."

echo "1. Ctrl-C restores"
start_foreground
kill -INT "$session"; wait "$session" 2>/dev/null; session=""
restored "$original"

echo "2. kill -9 of the session restores"
start_foreground
kill -9 "$session"; wait "$session" 2>/dev/null; session=""
restored "$original"

echo "3. A second guard is refused"
start_foreground
reply=$(sleep 3 | sudo "$BIN" __lid-guard | cat)
case $reply in
  error*Another*) ok "the second guard replied: $reply" ;;
  *) bad "the second guard replied: $reply" ;;
esac
expect "the first guard still holds the setting" "$(setting)" 1
kill -INT "$session"; wait "$session" 2>/dev/null; session=""
restored "$original"

echo "4. A background session holds the setting, and stop restores it"
sudo -v || exit 1
"$BIN" start --background --lid 10m; expect "start exits with 0" $? 0
until_is "the setting is on" setting 1
"$BIN" stop; expect "stop exits with 0" $? 0
restored "$original"

echo "5. A killed guard ends the session, and stop repairs the setting"
start_foreground
sudo kill -9 "$(guard_pid)"
no_session() { kill -0 "$session" 2>/dev/null && echo running || echo ended; }
until_is "the session ended" no_session ended
session=""
expect "the marker is still there" "$(marker)" present
expect "status warns without a password" "$("$BIN" status 2>&1 | grep -c 'lid setting changed')" 1
"$BIN" stop; expect "stop exits with 0" $? 0
restored "$original"

echo "6. A value that was already on stays on"
echo "   If this window closes during this case, run: sudo pmset -a disablesleep $original"
pmset_used=1
sudo pmset -a disablesleep 1
until_is "pmset turned it on" setting 1
"$BIN" start --lid 2s
until_is "the marker is gone" marker absent
expect "the value is still on" "$(setting)" 1
sudo pmset -a disablesleep "$original"
until_is "the original value is back" setting "$original"

echo "7. The password dialog, for a start with no terminal"
echo "   Type the password in the dialog."
dialog=$(perl -MPOSIX -e '
  my $pid = fork; if ($pid) { print $pid; exit }
  open STDOUT, ">&", \*STDERR; setsid; exec @ARGV' "$BIN" start --lid 20s </dev/null)
LIMIT=120
until_is "the marker is there" marker present
until_is "the setting is on" setting 1
until_is "the marker is gone" marker absent
expect "the value is the original" "$(setting)" "$original"
LIMIT=30

echo "8. The lid"
start_foreground
read -r -p "   Unplug the charger and any display. Press Return, then close the lid for 60 seconds. "
gap=0 last=$(date +%s) end=$(($(date +%s) + 90))
while [ "$last" -lt "$end" ]; do
  sleep 1
  now=$(date +%s)
  [ $((now - last)) -gt "$gap" ] && gap=$((now - last))
  last=$now
done
if [ "$gap" -le 5 ]; then ok "the Mac stayed awake (longest gap ${gap}s)"; else bad "the Mac slept for ${gap}s"; fi
kill -INT "$session"; wait "$session" 2>/dev/null; session=""
restored "$original"

cat <<TEXT

Two cases need you, because they end this script. After each one, run this script with --check.
Expect SleepDisabled=$original marker=absent guard=none.
  A. Close the terminal: run "$BIN start --lid 10m" in a new window, then close that window.
  B. Restart: run "$BIN start --background --lid 10m", then restart the Mac.
     If the marker is still present after the restart, run "$BIN stop" and check again.
TEXT
