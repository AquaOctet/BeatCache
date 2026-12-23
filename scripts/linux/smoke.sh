#!/usr/bin/env bash
# Installs the .deb on a bare Ubuntu, runs the app on a virtual display and
# drags samples out of it into another program. Unit tests cannot see that
# path: a drag can report success while the target receives nothing.
set -euo pipefail

export DEBIAN_FRONTEND=noninteractive DISPLAY=:9 HOME=/root
export LIBGL_ALWAYS_SOFTWARE=1 WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS=1
apt-get update -qq
apt-get install -y -qq --no-install-recommends "/out/$1" >/dev/null 2>&1
apt-get install -y -qq --no-install-recommends xvfb openbox xdotool sqlite3 \
  imagemagick python3-gi gir1.2-gtk-3.0 >/dev/null 2>&1

# One name with a space, one with '#', one with '%' and a decomposed umlaut.
python3 - <<'PY'
import math, os, struct, wave
for name, hz in [("a kick.wav", 60), ("bass C#.wav", 69), ("c 100% wu\u0308t.wav", 440)]:
    os.makedirs("/root/Samples", exist_ok=True)
    w = wave.open(f"/root/Samples/{name}", "wb")
    w.setparams((1, 2, 44100, 0, "NONE", ""))
    w.writeframes(b"".join(struct.pack("<h", int(
        20000 * math.exp(-i / 8000) * math.sin(2 * math.pi * hz * i / 44100))) for i in range(30000)))
PY
cat >/tmp/target.py <<'PY'
import gi
gi.require_version("Gtk", "3.0")
from gi.repository import Gdk, Gio, Gtk
w = Gtk.Window(title="DropTarget")
w.set_default_size(300, 300)
box = Gtk.EventBox()
w.add(box)
box.drag_dest_set(Gtk.DestDefaults.ALL, [], Gdk.DragAction.COPY)
box.drag_dest_add_uri_targets()
def received(_w, _c, _x, _y, data, _i, _t):
    for uri in data.get_uris() or ["nothing"]:
        ok = uri != "nothing" and Gio.File.new_for_uri(uri).query_exists(None)
        print("ok" if ok else "bad", uri, flush=True)
box.connect("drag-data-received", received)
w.show_all()
w.move(1250, 100)
Gtk.main()
PY

Xvfb :9 -screen 0 1600x900x24 >/dev/null 2>&1 &
sleep 1
openbox >/dev/null 2>&1 &
db=/root/.local/share/sampleorganizer/library.db
start() {
  sample-organizer >/tmp/app.log 2>&1 &
  app=$!
}
fail() {
  echo "SMOKE FAILED: $1"
  import -window root /out/smoke-failure.png || true
  cat /tmp/app.log /tmp/drops 2>/dev/null
  exit 1
}
wait_for() { # seconds, description, command...
  local n=$1 what=$2
  shift 2
  for _ in $(seq "$n"); do "$@" >/dev/null 2>&1 && return; sleep 1; done
  fail "$what"
}
query() { [ "$(sqlite3 "$db" "$1")" = "$2" ]; }

# First start creates the library (and there is no sound device here).
start
wait_for 40 "app did not start" grep -q "queued 0 pending" /tmp/app.log
kill "$app"; wait "$app" || true
sqlite3 "$db" "insert into roots (path, path_key) values ('/root/Samples', '/root/samples')"

python3 /tmp/target.py >/tmp/drops &
start
wait_for 60 "samples were not analyzed" \
  query "select count(*) from samples where analysis_state in ('embedded', 'categorized')" 3
win=$(xdotool search --name '^Sample Organizer$' | tail -1)
xdotool windowmove "$win" 0 0 sleep 3

# Twice round, because a missed button release loses every second drag.
for y in 242 270 298 242 270 298; do
  xdotool mousemove 300 "$y" sleep 0.3 mousedown 1 sleep 0.3
  for x in 310 325 340 600 1000 1300 1400; do xdotool mousemove "$x" 260 sleep 0.15; done
  xdotool mouseup 1 sleep 1.5
done
kill -0 "$app" || fail "app died"
[ "$(grep -c '^ok' /tmp/drops)" = 6 ] || fail "expected 6 good drops"
cat /tmp/drops
echo "smoke test passed"
