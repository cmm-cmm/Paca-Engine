#!/usr/bin/env bash
# Instructions per request under callgrind (deterministic, unaffected by VM noise).
# usage: cg_per_request.sh BIN NAME URLPATH METHOD [BODYFILE]
set -euo pipefail
mkdir -p "${CG_DIR:-/tmp/paca-cg}"
BIN=$1; NAME=$2; URLPATH=$3; METHOD=$4; BODY=${5:-}
OUT=${CG_DIR:-/tmp/paca-cg}/$NAME
rm -f $OUT.*
valgrind --tool=callgrind --callgrind-out-file=$OUT.%p --dump-instr=no --collect-atstart=yes "$BIN" >/dev/null 2>$OUT.log &
VPID=$!
for i in $(seq 1 100); do (echo > /dev/tcp/127.0.0.1/8080) 2>/dev/null && break; sleep 0.2; done
ARGS=(--no-tui -c 32 -m "$METHOD")
[ -n "$BODY" ] && ARGS+=(-D "$BODY" -H "Content-Type: application/octet-stream")
oha "${ARGS[@]}" -n 3000 "http://127.0.0.1:8080$URLPATH" >/dev/null
callgrind_control --zero $VPID >/dev/null
oha "${ARGS[@]}" -n 20000 --output-format json "http://127.0.0.1:8080$URLPATH" > $OUT.oha.json
callgrind_control --dump=measured $VPID >/dev/null
sleep 1
kill $VPID; wait $VPID 2>/dev/null || true

F=$(grep -l "measured" $OUT.[0-9]* | head -1)
IR=$(grep -m1 '^summary:' $F | awk '{print $2}')
OK=$(python3 -c "import json;d=json.load(open('$OUT.oha.json'));print(sum(int(v) for k,v in d['statusCodeDistribution'].items()))")
echo "$NAME ir_per_req=$((IR / OK)) requests=$OK file=$F"
