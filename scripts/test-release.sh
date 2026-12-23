#!/usr/bin/env bash
# Tests scripts/release.sh in seconds, without building, uploading or pushing.
#
# The real release.sh and linux.sh run in a temporary directory that is not a
# git repository. PATH holds only a few harmless tools and stubs for cargo,
# pnpm, codesign, docker, git, glab and uname, so no real one of those can be
# reached. A stub fails the test run on any call it does not expect.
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
for tool in basename cat cp dirname env head jq ls mkdir rm sed tail touch wc; do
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
*"run.sh check") fail_if linux-check ;;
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
"ls-remote --tags origin refs/tags/v9.9.9") ;;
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
    "$work/crates/engine/models" "$work/dist-linux" "$state"
  cp "$repo/scripts/release.sh" "$repo/scripts/linux.sh" "$work/scripts/"
  chmod +x "$work/scripts/"*.sh
  printf '[workspace.package]\nversion = "9.9.9"\n' >"$work/Cargo.toml"
  echo '{"version": "9.9.9"}' >"$work/apps/desktop/src-tauri/tauri.conf.json"
  echo notes >"$work/docs/releases/v9.9.9.md"
  printf '%01000000d' 0 >"$work/crates/engine/models/mn10_as.onnx"
  local file
  for file in arm64.deb aarch64.AppImage amd64.deb amd64.AppImage; do
    echo stale >"$work/dist-linux/App_9.9.9_$file"
  done
  echo good >"$state/head"
  echo good >"$state/origin"
  : >"$state/dirty"
}

release() { # build|publish, with FAIL, EMPTY and DURING passed through
  status=0
  env -i PATH="$bin" HOME="$tmp" STATE="$state" \
    FAIL="${FAIL:-}" EMPTY="${EMPTY:-}" DURING="${DURING:-}" \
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

for change in newer-main edit; do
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

if [ "$failures" != 0 ]; then
  echo "test-release: $failures checks failed" >&2
  exit 1
fi
echo "test-release: all checks passed"
