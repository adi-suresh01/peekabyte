#!/bin/bash
# Measures memory and fails if a limit from the design is missed.
#
#   scripts/measure.sh one              one markdown file open, limit 60MB
#   scripts/measure.sh ten              9 more files open as tabs, limit +10MB
#   scripts/measure.sh churn            20 files opened and closed, limit +10MB
#   scripts/measure.sh image            a 6000x4000 image opened, zoomed and closed
#   scripts/measure.sh scroll           the most while flicking through a long page, limit 70MB
#   scripts/measure.sh search           10,000 results, then closed again, limit +10MB
#   scripts/measure.sh speed            launch, opening files, and finding text
#   RUNS=3 scripts/measure.sh one ten   repeat; everything runs side by side
#
# Run speed on its own, because other work slows it down.
#
# Memory is the physical footprint, the figure Activity Monitor shows. It is
# read 10 seconds after the last action. Each run is its own process, so
# running them at the same time does not change what each one uses. macOS takes
# memory away from windows nobody can see, so keep the main screen clear.
set -euo pipefail
cd "$(dirname "$0")/.."

runs=${RUNS:-1}
settle=10
limit_one=60
limit_growth=10
limit_scroll=70

cargo build --quiet --release -p peekabyte --features drive
app=$PWD/target/release/peekabyte
tmp=$(mktemp -d)
trap 'kill $(cat "$tmp"/*.pid 2>/dev/null) 2>/dev/null || true; rm -rf "$tmp"' EXIT

# start NAME: runs the app with the commands on stdin.
start() {
  cat > "$tmp/$1.drive"
  # With a folder to save the session in, as the installed app has. The window
  # is put on the main screen, because a sharper screen takes more memory, and
  # shows the explorer, which is hidden unless the session says otherwise.
  mkdir "$tmp/$1.support"
  echo '{"windows": [{"frame": [100, 100, 1200, 800], "sidebar_visible": true, "sidebar_width": 260}]}' > "$tmp/$1.support/session.json"
  PEEKABYTE_SUPPORT_DIR="$tmp/$1.support" PEEKABYTE_DRIVE="$tmp/$1.drive" "$app" 2> "$tmp/$1.err" &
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
  start "one$1" <<< "folder .
expand crates/app/src
open fixtures/typical.md
state $tmp/one$1.state"
  await "$tmp/one$1.state" "one$1"
  sleep "$settle"
  check "one #$1" "$(memory "one$1")" "$limit_one"
}

# grow NAME LABEL: measures with one file open, lets the app run the commands on
# stdin, measures again, and checks how much was added.
grow() {
  local name=$1 before after
  start "$name" <<< "folder .
expand crates/app/src
open fixtures/typical.md
state $tmp/$name.before
pause $tmp/$name.go
$(cat)
state $tmp/$name.after"
  await "$tmp/$name.before" "$name"
  sleep "$settle"
  before=$(memory "$name")
  touch "$tmp/$name.go"
  await "$tmp/$name.after" "$name"
  sleep "$settle"
  after=$(memory "$name")
  check "$2: $before -> $after MB, added" "$(awk -v a="$after" -v b="$before" 'BEGIN { d = a - b; printf "%.1f", (d > 0.1 ? d : 0.1) }')" "$limit_growth"
}

# copies NAME COUNT: makes COUNT different files the size of typical.md.
copies() {
  for i in $(seq "$2"); do
    sed "s/Harbor/Harbor$i/g" fixtures/typical.md > "$tmp/$1-$i.md"
    echo "$tmp/$1-$i.md"
  done
}

ten() {
  copies "ten$1" 9 | sed 's/^/open /' | grow "ten$1" "ten #$1"
}

churn() {
  copies "churn$1" 20 | sed 's/^/open /; s/$/\
close/' | grow "churn$1" "churn #$1"
}

image() {
  local name="image$1"
  sips -z 4000 6000 docs/screenshots/tabs.png --out "$tmp/$name.png" > /dev/null
  grow "$name" "image #$1" <<< "open $tmp/$name.png
wait 50
wait-images
zoom in
zoom in
wait 50
wait-images
wait 500
close"
}

search() {
  grow "search$1" "search #$1" <<< "search-folder
search-type e
wait-search
search-key down
search-key return
wait 500
search-key escape
close"
}

scroll() {
  local name="scroll$1"
  repeat 20 > "$tmp/$name.md"
  start "$name" <<< "open $tmp/$name.md
wait 5000
$(seq -f 'scroll-y %.0f' 60 60 12000)
$(for speed in 300 300 1500 -1500 1500 -1500; do echo "flick $speed"; echo wait-flick; done)
state $tmp/$name.state"
  await "$tmp/$name.state" "$name"
  check "scroll #$1, most" "$(grep -oE '"most_mb":[0-9]+' "$tmp/$name.state" | cut -d: -f2)" "$limit_scroll"
}

# repeat COUNT: typical.md over and over, each copy with its own words.
repeat() {
  for i in $(seq "$1"); do sed "s/Harbor/Harbor$i/g" fixtures/typical.md; echo; done
}

speed() {
  local name="speed$1" file key limit value failed=0
  repeat 7 > "$tmp/$name-long.md"
  repeat 114 > "$tmp/$name-huge.md"
  start "$name" <<< "open fixtures/typical.md
wait 500
state $tmp/$name.typical
open $tmp/$name-long.md
state $tmp/$name.long
open $tmp/$name-huge.md
state $tmp/$name.huge
find
find-type service
state $tmp/$name.page
toggle
find-type e
state $tmp/$name.raw
folder .
search-folder
search-type memory
wait-search
state $tmp/$name.folder"
  await "$tmp/$name.folder" "$name"
  while read -r file key limit; do
    value=$(grep -oE "\"$key\":[0-9.]+" "$tmp/$name.$file" | cut -d: -f2)
    if awk -v v="$value" -v l="$limit" 'BEGIN { exit !(v != "" && v <= l) }'; then
      echo "speed #$1: $file $key $value ms (limit $limit)"
    else
      echo "speed #$1: $file $key $value ms (limit $limit)  OVER"; failed=1
    fi
  done <<< "typical launch_ms 500
long open_ms 100
huge open_ms 1000
page find_ms 50
raw find_ms 50
folder find_ms 200"
  ls -l "$tmp/$name-long.md" "$tmp/$name-huge.md" | awk '{ printf "  %s is %d KB\n", $NF, $5 / 1024 }' | sed "s|$tmp/$name-||"
  return "$failed"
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
