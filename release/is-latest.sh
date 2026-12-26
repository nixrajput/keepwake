#!/usr/bin/env bash
# Prints false if a tag on stdin has a higher version than the tag $1, else true. GitHub marks each
# new release as the latest one by default, also if an old release runs again after a newer one.
set -euo pipefail
highest=$({ cat && echo "$1"; } | sort -V | tail -n 1)
if [ "$highest" = "$1" ]; then echo true; else echo false; fi
