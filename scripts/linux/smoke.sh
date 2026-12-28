#!/usr/bin/env bash
# Installs the .deb or .rpm on a bare system, runs the app on a virtual display,
# drags samples out of it into another program and uninstalls it. Unit tests
# cannot see the drag: it can report success while the target receives nothing.
set -euo pipefail

export DEBIAN_FRONTEND=noninteractive DISPLAY=:9 HOME=/root
export LIBGL_ALWAYS_SOFTWARE=1 WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS=1
package=/out/$1

quiet() { # command...: its output only matters when it fails
  "$@" >/tmp/quiet.log 2>&1 && return
  tail -30 /tmp/quiet.log
  echo "SMOKE FAILED: $*"
  exit 1
}

# Only what the package requires: recommended packages must not be what makes
# the app start.
case $package in
*.deb)
  install="apt-get install -y -qq --no-install-recommends"
  remove="apt-get remove -y -qq"
  tools="xvfb openbox xdotool sqlite3 imagemagick python3-gi gir1.2-gtk-3.0"
  quiet apt-get update -qq
  quiet $install "$package"
  ;;
*.rpm)
  if command -v zypper >/dev/null; then
    install="zypper --non-interactive install --no-recommends"
    remove="zypper --non-interactive remove"
    tools="xorg-x11-server-Xvfb openbox xdotool sqlite3 ImageMagick python3 python3-gobject typelib-1_0-Gtk-3_0 dejavu-fonts binutils findutils"
    quiet $install --allow-unsigned-rpm "$package"
  else
    install="dnf install -y --setopt=install_weak_deps=False"
    remove="dnf remove -y"
    tools="xorg-x11-server-Xvfb openbox xdotool sqlite ImageMagick python3-gobject gobject-introspection binutils findutils"
    quiet $install "$package"
  fi
  ;;
esac
# Before the tools below, which bring libraries of their own.
if ldd /usr/bin/beatcache 2>&1 | grep "not found"; then
  echo "SMOKE FAILED: the package does not require everything the app links to"
  exit 1
fi
quiet $install $tools

for file in applications/BeatCache.desktop icons/hicolor/{32x32,128x128,256x256@2}/apps/beatcache.png; do
  [ -s "/usr/share/$file" ] || { echo "SMOKE FAILED: no /usr/share/$file"; exit 1; }
done
if [[ $package == *.rpm ]]; then
  # tauri.conf.json names the newest symbol versions by hand, once for both
  # processors. They keep the package off systems that are too old, so they
  # must not be older than what the program needs.
  objdump -T /usr/bin/beatcache >/tmp/symbols
  rpm -q --requires beat-cache >/tmp/requires
  for family in GLIBC GLIBCXX CXXABI; do
    needed=$(grep -oE "\b${family}_[0-9.]+" /tmp/symbols | sort -V | tail -1)
    stated=$(grep -oE "\b${family}_[0-9.]+" /tmp/requires | sort -V | tail -1) || true
    [ -n "$needed" ] && [ "$(printf '%s\n' "$needed" "$stated" | sort -V | tail -1)" = "$stated" ] ||
      { echo "SMOKE FAILED: the app needs $needed, the package says ${stated:-nothing}"; exit 1; }
  done
fi

# One name with a space, one with '#', one with '%' and a decomposed umlaut.
python3 - <<'PY'
import math, os, struct, wave
for name, hz in [("a kick.wav", 60), ("bass C#.wav", 69), ("c 100% wu\u0308t 100bpm.wav", 440)]:
    os.makedirs("/root/Samples", exist_ok=True)
    w = wave.open(f"/root/Samples/{name}", "wb")
    w.setparams((1, 2, 44100, 0, "NONE", ""))
    w.writeframes(b"".join(struct.pack("<h", int(
        20000 * math.exp(-i / 8000) * math.sin(2 * math.pi * hz * i / 44100))) for i in range(30000)))
PY
Xvfb :9 -screen 0 1600x900x24 >/dev/null 2>&1 &
sleep 1
openbox >/dev/null 2>&1 &
db=/root/.local/share/sampleorganizer/library.db
start() {
  beatcache >/tmp/app.log 2>&1 &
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

# Fedora's image loaders sometimes fail, and GTK aborts an app that then needs an
# icon from the theme. Without any, a drag has to work all the same.
rm -rf /usr/libexec/glycin-loaders /usr/share/glycin-loaders

# First start creates the library (and there is no sound device here).
start
wait_for 40 "app did not start" grep -q "queued 0 pending" /tmp/app.log
kill "$app"; wait "$app" || true
sqlite3 "$db" "insert into roots (path, path_key) values ('/root/Samples', '/root/samples')"

python3 /s/drop_target.py >/tmp/drops &
start
wait_for 60 "samples were not analyzed" \
  query "select count(*) from samples where analysis_state in ('embedded', 'categorized')" 3
win=$(xdotool search --name '^BeatCache$' | tail -1)
xdotool windowmove "$win" 0 0 sleep 3

drag_from() { # x, y
  xdotool mousemove "$1" "$2" sleep 0.3 mousedown 1 sleep 0.3
  for step in 10 25 40; do xdotool mousemove $(($1 + step)) "$2" sleep 0.15; done
  for x in 600 1000 1300 1400; do xdotool mousemove "$x" 260 sleep 0.15; done
  xdotool mouseup 1 sleep 1.5
}
# Twice round, because a missed button release loses every second drag.
# The three rows' heights; they move when what is above the list grows a line.
for y in 236 274 312 236 274 312; do drag_from 300 "$y"; done
kill -0 "$app" || fail "app died"
[ "$(sort /tmp/drops | uniq -c | grep -cE '^ +2 ok ')" = 3 ] && [ "$(wc -l </tmp/drops)" -eq 6 ] ||
  fail "expected each of the 3 files dropped twice"

# The player holds the last one: out of the waveform, and by the name.
drag_from 300 735
drag_from 120 587
[ "$(tail -n +7 /tmp/drops | grep -c '^ok .*100bpm\.wav$')" = 2 ] || fail "expected the player's sample twice more"
cat /tmp/drops

kill "$app"; wait "$app" || true
quiet $remove beat-cache
left=$(find /usr -iname '*beat*cache*')
[ -z "$left" ] || fail "uninstalling left $left"
[ -s "$db" ] || fail "uninstalling removed the library"
echo "smoke test passed"
