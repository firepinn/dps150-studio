#!/bin/sh
# Runs the Linux build under Xvfb (dps150-run image) and saves a screenshot
# and the log to target/shots/NAME.png / NAME.log.
#
# Usage: tools/shot.sh NAME [STEPS]
#   STEPS: xdotool commands run after start, ';'-separated.
# Environment:
#   SIM=1      start the simulated DPS-150 (tools/sim_dps150.py) on /tmp/ttyDPS
#              and preselect that port
#   LANG_APP   language code to start in (default en)
#   SIZE       screen size (default 1920x1080)
here=$(cd "$(dirname "$0")/.." && pwd)
mkdir -p "$here/target/shots"
name=${1:-shot}
steps=${2:-}
exec docker run --rm --network none -v "$here/target/debug":/app:ro -v "$here/tools":/tools:ro \
  -v "$here/target/shots":/out \
  -e STEPS="$steps" -e NAME="$name" -e SIM="${SIM:-}" -e LANG_APP="${LANG_APP:-en}" -e SIZE="${SIZE:-1920x1080}" \
  dps150-run bash -c '
mkdir -p /tmp/cwd /root/.local/share/dps150-studio && cd /tmp/cwd
port=""
if [ -n "$SIM" ]; then
  socat pty,raw,echo=0,link=/tmp/ttyDPS pty,raw,echo=0,link=/tmp/ttySIM 2>/dev/null &
  sleep 0.5
  python3 /tools/sim_dps150.py /tmp/ttySIM 8 > /out/$NAME.sim.log 2>&1 &
  port="/tmp/ttyDPS"
fi
printf "{\n    \"app\": \"(port:\\\\\"%s\\\\\",language:Some(\\\\\"%s\\\\\"))\",\n}\n" "$port" "$LANG_APP" \
  > /root/.local/share/dps150-studio/app.ron
Xvfb :9 -screen 0 ${SIZE}x24 >/dev/null 2>&1 &
export DISPLAY=:9 LIBGL_ALWAYS_SOFTWARE=1
sleep 1
/app/dps150-studio > /out/$NAME.log 2>&1 &
sleep 4
IFS=";"
for s in $STEPS; do sh -c "$s"; done
sleep 1
import -window root /out/$NAME.png
cat /root/.local/share/dps150-studio/app.ron >> /out/$NAME.log
xdotool search --name . getwindowgeometry 2>/dev/null | head -3 >> /out/$NAME.log
chown '"$(id -u):$(id -g)"' /out/$NAME*
'
