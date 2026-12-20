#!/usr/bin/env bash
# Runs the example against DATABASE_URL and checks every route.
set -euo pipefail
cd "$(dirname "$0")"
cargo build -q
PACA_LISTEN=127.0.0.1:18090 ./target/debug/paca-example-crud &
PID=$!
trap 'kill $PID 2>/dev/null || true' EXIT
B=http://127.0.0.1:18090
for i in $(seq 1 100); do curl -sf $B/todos >/dev/null && break; sleep 0.1; done
J='content-type: application/json'
ID=$(curl -sf -X POST $B/todos -H "$J" -d '{"title":"try paca"}' | sed 's/.*"id":\([0-9]*\).*/\1/')
curl -sf $B/todos/$ID | grep -q '"done":false'
curl -sf -X PATCH $B/todos/$ID -H "$J" -d '{"done":true}' | grep -q '"done":true'
curl -sf $B/todos | grep -q '"title":"try paca"'
test "$(curl -s -o /dev/null -w '%{http_code}' -X POST $B/todos -H "$J" -d '{"title":""}')" = 400
test "$(curl -s -o /dev/null -w '%{http_code}' -X DELETE $B/todos/$ID)" = 204
test "$(curl -s -o /dev/null -w '%{http_code}' $B/todos/$ID)" = 404
test "$(curl -s -o /dev/null -w '%{http_code}' $B/todos/abc)" = 400
echo "crud-postgres: all routes ok"
