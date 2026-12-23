#!/bin/bash
# Measures memory and fails if a limit from the design is missed.
#
#   scripts/measure.sh one              one markdown file open, limit 60MB
#   RUNS=3 scripts/measure.sh one       repeat; runs go side by side
#
# Memory is the physical footprint, the figure Activity Monitor shows. It is
# read 10 seconds after the last action. Each run is its own process, so
# running them at the same time does not change what each one uses.
set -euo pipefail
cd "$(dirname "$0")/.."

runs=${RUNS:-1}
settle=10
limit_one=60

cargo build --quiet --release -p mdview --features drive
app=$PWD/target/release/mdview
tmp=$(mktemp -d)
trap 'kill $(cat "$tmp"/*.pid 2>/dev/null) 2>/dev/null || true; rm -rf "$tmp"' EXIT

# start NAME: runs the app with the commands on stdin.
start() {
  cat > "$tmp/$1.drive"
  MDVIEW_DRIVE="$tmp/$1.drive" "$app" 2> "$tmp/$1.err" &
  echo $! > "$tmp/$1.pid"
}

# await FILE NAME: waits up to 20 seconds for the app to write FILE.
await() {
  for _ in $(seq 400); do
    [ -e "$1" ] && return
    kill -0 "$(cat "$tmp/$2.pid")" 2>/dev/null || { echo "$2: the app stopped early"; cat "$tmp/$2.err"; exit 1; }
    sleep 0.05
  done
  echo "$2: timed out waiting for the app"; exit 1
}

# memory NAME: prints the footprint in MB with one decimal.
memory() {
  footprint -f bytes "$(cat "$tmp/$1.pid")" | awk '/phys_footprint:/ { printf "%.1f", $2 / 1048576; exit }'
}

# check LABEL VALUE LIMIT
check() {
  if awk -v v="$2" -v l="$3" 'BEGIN { exit !(v > 0 && v <= l) }'; then
    echo "$1: $2 MB (limit $3)"
  else
    echo "$1: $2 MB (limit $3)  OVER"; return 1
  fi
}

one() {
  start "one$1" <<< "open fixtures/typical.md
state $tmp/one$1.state"
  await "$tmp/one$1.state" "one$1"
  sleep "$settle"
  check "one #$1" "$(memory "one$1")" "$limit_one"
}

jobs=()
for situation in "${@:-one}"; do
  for run in $(seq "$runs"); do
    "$situation" "$run" & jobs+=($!)
  done
done
failed=0
for job in "${jobs[@]}"; do wait "$job" || failed=1; done
exit "$failed"
