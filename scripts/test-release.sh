#!/usr/bin/env bash
# Tests scripts/release.sh, and the lock in scripts/linux/run.sh, in seconds,
# without building, uploading or pushing.
#
# The real release.sh and linux.sh run in a temporary directory that is not a
# git repository. PATH holds only a few harmless tools and stubs for cargo,
# pnpm, codesign, docker, git, glab and uname, so no real one of those can be
# reached. run.sh runs with its container paths moved into the same directory. A stub fails the test run on any call it does not expect.
#
#   scripts/test-release.sh            runs release.sh with /bin/bash (3.2 on macOS)
#   BASH_UNDER_TEST=/path/to/bash ...  runs it with another bash
set -euo pipefail

repo=$(cd "$(dirname "$0")/.." && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
bin=$tmp/bin
work=$tmp/work
state=$tmp/state
failures=0

mkdir -p "$bin"
ln -s "${BASH_UNDER_TEST:-/bin/bash}" "$bin/bash"
for tool in basename cat cp dirname env find grep head jq ls mkdir rm sed sh tail tee touch wc xargs; do
  ln -s "$(command -v "$tool")" "$bin/$tool"
done
printf '#!/bin/sh\nexec "%s" "$@"\n' "$(command -v shasum)" >"$bin/shasum"

stub() { # name; the body comes from stdin
  {
    cat <<'EOF'
#!/usr/bin/env bash
unexpected() {
  echo "${0##*/} $*" >>"$STATE/unexpected"
  echo "stub: unexpected call: ${0##*/} $*" >&2
  exit 97
}
fail_if() {
  if [ "${FAIL:-}" = "$1" ]; then
    echo "stub: $1 failed"
    exit 1
  fi
}
EOF
    cat
  } >"$bin/$1"
}

stub uname <<'EOF'
[ "$*" = "-sm" ] || unexpected "$@"
echo "Darwin arm64"
EOF

stub cargo <<'EOF'
[ "$*" = "test --workspace --locked" ] || unexpected "$@"
fail_if cargo-test
EOF

stub codesign <<'EOF'
case "$*" in "--verify --deep --strict "*.app) ;; *) unexpected "$@" ;; esac
fail_if codesign
EOF

stub pnpm <<'EOF'
case "$*" in
"--dir apps/desktop install --frozen-lockfile") fail_if pnpm-install ;;
"--dir apps/desktop tauri build --bundles app,dmg")
  fail_if tauri-build
  mkdir -p "$CARGO_TARGET_DIR/release/bundle/macos/App.app" "$CARGO_TARGET_DIR/release/bundle/dmg"
  echo dmg >"$CARGO_TARGET_DIR/release/bundle/dmg/App.dmg"
  ;;
*) unexpected "$@" ;;
esac
EOF

stub docker <<'EOF'
case "$1" in
build) exit 0 ;;
run) ;;
*) unexpected "$@" ;;
esac
arch= out=
for arg in "$@"; do
  case "$arg" in
  linux/*) arch=${arg#linux/} ;;
  *:/out) out=${arg%:/out} ;;
  esac
done
case "$*" in
*"run.sh check")
  [ -z "${QUEUED:-}" ] || echo "waiting: stub lock"
  fail_if linux-check
  ;;
*"run.sh build")
  fail_if "linux-build-$arch"
  processor=$arch
  [ "$arch" != arm64 ] || processor=aarch64
  if [ "${EMPTY:-}" != "$arch" ]; then
    echo "new $arch" >"$out/App_9.9.9_$arch.deb"
    echo "new $arch" >"$out/App_9.9.9_$processor.AppImage"
  fi
  # Something happens to the checkout during the last build.
  if [ "$arch" = amd64 ]; then
    case "${DURING:-}" in
    newer-main)
      echo newer >"$STATE/head"
      echo newer >"$STATE/origin"
      ;;
    edit) echo " M src/lib.rs" >"$STATE/dirty" ;;
    # Edited and put back: the same content, so HEAD and status show nothing.
    revert) echo code >src/lib.rs ;;
    esac
  fi
  ;;
*"/s/smoke.sh "*) fail_if "smoke-$arch" ;;
*) unexpected "$@" ;;
esac
EOF

stub git <<'EOF'
case "$*" in
"status --porcelain") cat "$STATE/dirty" ;;
"fetch -q origin main --tags") ;;
"rev-parse HEAD") cat "$STATE/head" ;;
"rev-parse origin/main") cat "$STATE/origin" ;;
"ls-remote --tags origin refs/tags/v9.9.9")
  [ "${FAIL:-}" != ls-remote ] || exit 128
  ;;
"ls-files -z") printf '%s\0' Cargo.toml src/lib.rs ;;
"tag -a v9.9.9 -m Sample Organizer 9.9.9" | "push origin refs/tags/v9.9.9")
  echo "$*" >>"$STATE/published"
  ;;
*) unexpected "$@" ;;
esac
EOF

stub glab <<'EOF'
case "$*" in
"api projects/"*"/packages?"*) echo "[]" ;;
"api --method PUT --input "*) echo "upload $5" >>"$STATE/published" ;;
*) unexpected "$@" ;;
esac
EOF

(cd "$bin" && chmod +x cargo codesign docker git glab pnpm shasum uname)

fresh() { # a new checkout, holding installers left over from an earlier build
  rm -rf "$work" "$state"
  mkdir -p "$work/scripts" "$work/docs/releases" "$work/apps/desktop/src-tauri" \
    "$work/crates/engine/models" "$work/dist-linux" "$work/src" "$state"
  cp "$repo/scripts/release.sh" "$repo/scripts/linux.sh" "$work/scripts/"
  chmod +x "$work/scripts/"*.sh
  printf '[workspace.package]\nversion = "9.9.9"\n' >"$work/Cargo.toml"
  echo '{"version": "9.9.9"}' >"$work/apps/desktop/src-tauri/tauri.conf.json"
  echo notes >"$work/docs/releases/v9.9.9.md"
  echo code >"$work/src/lib.rs"
  printf '%01000000d' 0 >"$work/crates/engine/models/mn10_as.onnx"
  local file
  for file in arm64.deb aarch64.AppImage amd64.deb amd64.AppImage; do
    echo stale >"$work/dist-linux/App_9.9.9_$file"
  done
  echo good >"$state/head"
  echo good >"$state/origin"
  : >"$state/dirty"
}

release() { # build|publish, with FAIL, EMPTY, DURING and QUEUED passed through
  status=0
  env -i PATH="$bin" HOME="$tmp" STATE="$state" \
    FAIL="${FAIL:-}" EMPTY="${EMPTY:-}" DURING="${DURING:-}" QUEUED="${QUEUED:-}" \
    "$bin/bash" "$work/scripts/release.sh" "$1" >"$state/output" 2>&1 || status=$?
  if [ -e "$state/unexpected" ]; then
    cat "$state/unexpected" >&2
    echo "test-release: a stub got a call it does not expect" >&2
    exit 1
  fi
}

check() { # description, command...
  local what=$1
  shift
  if "$@"; then
    echo "  ok: $what"
  else
    echo "  FAIL: $what"
    failures=$((failures + 1))
  fi
}

failed() { [ "$status" != 0 ]; }
succeeded() { [ "$status" = 0 ]; }
says() { [[ "$(cat "$state/output")" == *"$1"* ]]; }
not_recorded() { [ ! -e "$work/dist-release/commit" ]; }
nothing_published() { [ ! -e "$state/published" ]; }
no_stale_installer() {
  local file
  for file in "$work"/dist-release/*; do
    [ ! -f "$file" ] || [ "$(cat "$file")" != stale ] || return 1
  done
}

echo "a good build, then publish"
fresh
release build
check "build succeeds" succeeded
check "records the commit" [ "$(cat "$work/dist-release/commit" 2>/dev/null)" = good ]
check "takes the new installers" no_stale_installer
check "lists five installers" [ "$(wc -l <"$work/dist-release/SHA256SUMS")" -eq 5 ]
release publish
check "publish succeeds" succeeded
check "pushes the tag" says "tag v9.9.9 pushed"

echo "publish with a damaged installer"
fresh
release build
echo damaged >>"$work/dist-release/sample-organizer_9.9.9_linux_amd64.deb"
release publish
check "publish fails" failed
check "nothing is uploaded or tagged" nothing_published

for step in pnpm-install cargo-test tauri-build codesign linux-check \
  linux-build-arm64 smoke-arm64 linux-build-amd64 smoke-amd64; do
  echo "$step fails"
  fresh
  FAIL=$step release build
  check "build fails" failed
  check "shows the log" says "stub: $step failed"
  check "no commit is recorded" not_recorded
  check "no leftover installer is taken" no_stale_installer
done

for arch in arm64 amd64; do
  echo "the $arch build writes no installers"
  fresh
  EMPTY=$arch release build
  check "build fails" failed
  check "no commit is recorded" not_recorded
  check "no leftover installer is taken" no_stale_installer
done

for change in newer-main edit revert; do
  echo "the checkout changes during the build: $change"
  fresh
  DURING=$change release build
  check "build fails" failed
  check "says why" says "changed during the build"
  check "no commit is recorded" not_recorded
  release publish
  check "publish refuses" failed
  check "nothing is uploaded or tagged" nothing_published
done

echo "a step waits for the Linux lock"
fresh
QUEUED=1 release build
check "build succeeds" succeeded
check "says so on screen" says "waiting: stub lock"

echo "origin cannot be asked whether the tag exists"
fresh
FAIL=ls-remote release build
check "build fails" failed
check "no commit is recorded" not_recorded
fresh
release build
FAIL=ls-remote release publish
check "publish fails" failed
check "nothing is uploaded or tagged" nothing_published

# Two containers share the /work volume of one architecture. Here both are the
# real run.sh, with /work, /src and /out moved into directories of this test.
echo "two Linux runs share the work volume"
box=$tmp/box
mkdir -p "$box/bin" "$box/work" "$box/a/src" "$box/a/out" "$box/b/src" "$box/b/out"
for tool in bash cat cp find mkdir rm; do
  ln -s "$(command -v "$tool")" "$box/bin/$tool"
done
if command -v flock >/dev/null; then
  ln -s "$(command -v flock)" "$box/bin/flock"
else
  # macOS has no flock command; this takes the same kernel lock on the same fd.
  cat >"$box/bin/flock" <<EOF
#!/bin/sh
[ "\$1" = -n ] && { mode=6; shift; } || mode=2
exec "$(command -v perl)" -e 'open(F, ">&=", \$ARGV[0]) && flock(F, \$ARGV[1]) or exit 1' "\$1" \$mode
EOF
fi
cat >"$box/bin/rsync" <<'EOF'
#!/usr/bin/env bash
# Stands in for "rsync ... --delete SOURCE/ TARGET/".
while [ $# -gt 2 ]; do shift; done
mkdir -p "$2" && cp -R "$1". "$2"
EOF
cat >"$box/bin/cargo" <<'EOF'
#!/usr/bin/env bash
exit 0
EOF
cat >"$box/bin/pnpm" <<'EOF'
#!/usr/bin/env bash
case "$*" in
*install*)
  echo installing
  [ -z "${GATE:-}" ] || read -r _ <"$GATE"
  ;;
*"--bundles deb" | *"--bundles appimage")
  kind=${!#}
  mkdir -p "$CARGO_TARGET_DIR/release/bundle/$kind"
  extension=deb
  [ "$kind" = deb ] || extension=AppImage
  cat source >"$CARGO_TARGET_DIR/release/bundle/$kind/App.$extension"
  ;;
esac
EOF
chmod +x "$box/bin/rsync" "$box/bin/cargo" "$box/bin/pnpm"
[ -L "$box/bin/flock" ] || chmod +x "$box/bin/flock"
for run in a b; do
  echo "from $run" >"$box/$run/src/source"
  sed -e "s#/work#$box/work#g" -e "s# /src/# $box/$run/src/#g" -e "s#/out/#$box/$run/out/#g" \
    "$repo/scripts/linux/run.sh" >"$box/$run/run.sh"
  mkfifo "$box/$run/log"
done
mkfifo "$box/gate"
exec 5<>"$box/gate" # so that opening the gate cannot block if no build got there
inside() { env -i PATH="$box/bin" HOME="$box" GATE="${GATE:-}" "$box/bin/bash" "$box/$1/run.sh" "$2" >"$box/$1/log" 2>&1; }
until_line() { # fd, pattern...: reads until a line matches one of them
  local fd=$1 line pattern
  shift
  while IFS= read -r line <&"$fd"; do
    for pattern in "$@"; do
      # shellcheck disable=SC2053 # a pattern on purpose
      if [[ "$line" == $pattern ]]; then
        echo "$line"
        return
      fi
    done
  done
}

# a builds, and stops between copying its source and building it.
GATE=$box/gate inside a build &
first=$!
exec 3<"$box/a/log"
until_line 3 installing >/dev/null
# b checks meanwhile: it either starts to work or says that it waits.
inside b check &
second=$!
exec 4<"$box/b/log"
reached=$(until_line 4 installing 'waiting*')
echo >&5
cat <&3 >/dev/null &
cat <&4 >/dev/null &
status=0
wait "$first" || status=$?
check "the first run succeeds" succeeded
status=0
wait "$second" || status=$?
wait
exec 3<&- 4<&- 5<&-
check "the second run succeeds" succeeded
check "the second run says that it waits" [ "${reached%%:*}" = waiting ]
check "the first run builds its own source" [ "$(cat "$box/a/out/App.deb")" = "from a" ]

if [ "$failures" != 0 ]; then
  echo "test-release: $failures checks failed" >&2
  exit 1
fi
echo "test-release: all checks passed"
