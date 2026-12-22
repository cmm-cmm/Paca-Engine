#!/usr/bin/env bash
# Starts axum_baseline on 127.0.0.1:8081, waits for it, then Caddy in front on
# 8080. Both are children of this shell, so baseline.py counts CPU and PSS for
# the whole stack. SIGTERM stops both; if one exits, the other is stopped.
#   axum_caddy.sh AXUM_BIN [CADDY_BIN]
set -u
AXUM=$1; CADDY=${2:-caddy}
HERE=$(cd "$(dirname "$0")" && pwd)
BASELINE_ADDR=127.0.0.1:8081 "$AXUM" & A=$!
for _ in $(seq 1 100); do (echo > /dev/tcp/127.0.0.1/8081) 2>/dev/null && break; sleep 0.05; done
"$CADDY" run --config "$HERE/Caddyfile" --adapter caddyfile >/dev/null 2>&1 & C=$!
trap 'kill -TERM $C $A 2>/dev/null; wait' TERM INT
# If either exits on its own, stop the other too.
wait -n
kill -TERM $C $A 2>/dev/null
wait
