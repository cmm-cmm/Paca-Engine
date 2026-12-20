#!/usr/bin/env bash
# Syscalls per request (strace -c -f over a fixed number of requests).
set -euo pipefail
mkdir -p "${CG_DIR:-/tmp/paca-cg}"
BIN=$1; NAME=$2; URLPATH=$3; METHOD=$4; BODY=${5:-}
OUT=${CG_DIR:-/tmp/paca-cg}/$NAME.strace
strace -f -c -o $OUT "$BIN" >/dev/null 2>&1 &
SPID=$!
for i in $(seq 1 100); do (echo > /dev/tcp/127.0.0.1/8080) 2>/dev/null && break; sleep 0.1; done
ARGS=(--no-tui -c 32 -m "$METHOD")
[ -n "$BODY" ] && ARGS+=(-D "$BODY" -H "Content-Type: application/octet-stream")
oha "${ARGS[@]}" -n 20000 "http://127.0.0.1:8080$URLPATH" >/dev/null
pkill -TERM -x "$(basename $BIN)" || true; sleep 1; wait $SPID 2>/dev/null || true
echo "== $NAME"; awk 'NR>2 && $0 !~ /^-/ {print}' $OUT | sort -k4 -nr | head -8
