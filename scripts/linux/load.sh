#!/usr/bin/env bash
# Sets up a desktop with sound for load.py. Started by scripts/linux.sh load.
set -euo pipefail
export HOME=/root DISPLAY=:9 XDG_RUNTIME_DIR=/run/desktop
export LIBGL_ALWAYS_SOFTWARE=1 WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS=1
mkdir -m 700 -p "$XDG_RUNTIME_DIR"
dpkg -i "/out/$1" >/dev/null
Xvfb :9 -screen 0 1600x900x24 >/dev/null 2>&1 &
sleep 1
openbox >/dev/null 2>&1 &
# A sink nobody hears, whose monitor load.py records.
pulseaudio -D --exit-idle-time=-1 --log-level=error -n \
  -L "module-null-sink sink_name=out" -L module-native-protocol-unix 2>/dev/null
sleep 1
exec python3 /s/load.py
