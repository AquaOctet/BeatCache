#!/usr/bin/env bash
# Tests scripts/release.sh, and the lock in scripts/linux/run.sh, in seconds,
# without building, uploading or pushing.
#
# The real release.sh and linux.sh run in a temporary directory that is not a
# git repository. PATH holds only a few harmless tools and stubs for cargo,
# gh, pnpm, codesign, curl, docker, git, glab and uname, so no real one of those can be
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
for tool in basename cat cmp cp dirname env find grep head jq ls mkdir rm sed sh tail tee touch wc xargs; do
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
  [ "$RUSTFLAGS" = "--remap-path-prefix=$HOME=/build" ] || unexpected "RUSTFLAGS=$RUSTFLAGS"
  mkdir -p "$CARGO_TARGET_DIR/release/bundle/macos/App.app" "$CARGO_TARGET_DIR/release/bundle/dmg"
  echo "${LEAK:-/build}/src/lib.rs" >"$CARGO_TARGET_DIR/release/bundle/macos/App.app/program"
  echo dmg >"$CARGO_TARGET_DIR/release/bundle/dmg/App.dmg"
  ;;
*) unexpected "$@" ;;
esac
EOF

stub gh <<'EOF'
case "$*" in
"run list --repo AquaOctet/BeatCache --workflow windows.yml --status success --limit 20 "*) printf '2 newer\n1 same\n' ;;
"api repos/AquaOctet/BeatCache/git/commits/newer --jq .tree.sha") echo another ;;
"api repos/AquaOctet/BeatCache/git/commits/same --jq .tree.sha")
  [ -z "${NO_WINDOWS:-}" ] || { echo another; exit; }
  echo tree
  ;;
"run download 1 --repo AquaOctet/BeatCache --name windows-installer --dir "*)
  fail_if windows-download
  mkdir -p "${!#}"
  echo exe >"${!#}/BeatCache_9.9.9_x64-setup.exe"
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
    [ "$arch" = arm64 ] || processor=x86_64
    [ -n "${NO_RPM:-}" ] || echo "new $arch" >"$out/App-9.9.9-1.$processor.rpm"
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
*"ubuntu:24.04 bash /s/smoke.sh App_9.9.9_$arch.deb") fail_if "smoke-$arch" ;;
*"fedora:45 bash /s/smoke.sh App-9.9.9-1."*.rpm)
  case "$arch ${!#}" in "arm64 "*.aarch64.rpm | "amd64 "*.x86_64.rpm) ;; *) unexpected "$@" ;; esac
  fail_if "smoke-rpm-$arch"
  ;;
*) unexpected "$@" ;;
esac
EOF

stub git <<'EOF'
case "$*" in
"status --porcelain") cat "$STATE/dirty" ;;
"fetch -q origin main --tags") ;;
"rev-parse HEAD") cat "$STATE/head" ;;
"rev-parse HEAD^{tree}") echo tree ;;
"rev-parse origin/main") cat "$STATE/origin" ;;
"ls-remote --tags origin refs/tags/v9.9.9")
  [ "${FAIL:-}" != ls-remote ] || exit 128
  ;;
"ls-remote --tags origin refs/tags/v9.9.9 refs/tags/v9.9.9^{}")
  [ "${FAIL:-}" != ls-remote ] || exit 128
  [ ! -e "$STATE/tag" ] || cat "$STATE/tag"
  ;;
"status --porcelain -- docs/releases/v9.9.9.md") cat "$STATE/dirty" ;;
"ls-files -z") printf '%s\0' Cargo.toml src/lib.rs ;;
"tag -a v9.9.9 -m BeatCache 9.9.9" | "push origin refs/tags/v9.9.9")
  echo "$*" >>"$STATE/published"
  # An annotated tag has an object of its own; the second line is the commit.
  printf '%s\trefs/tags/v9.9.9%s\n' tag-object "" "$(cat "$STATE/head")" "^{}" >"$STATE/tag"
  ;;
*) unexpected "$@" ;;
esac
EOF

# The public downloads project, as far as release.sh uses it, is the directory
# $STATE/public: files/, README.md, and release.json once it is released.
stub glab <<'EOF'
public=$STATE/public
to=projects/90696613
case "$*" in
*"$to"*)
  # Nothing may be written once the release is out.
  [ "$2" != --method ] || [ ! -e "$public/release.json" ] || unexpected "$@"
  ;;
esac
case "$*" in
"api --method PUT --input "*" $to/packages/generic/beatcache/9.9.9/"*)
  file=${!#}
  file=${file##*/}
  fail_if "upload $file"
  echo "$file" >>"$public/uploads"
  cp "$5" "$public/files/$file"
  [ "${DAMAGE:-}" != "$file" ] || echo damaged >>"$public/files/$file"
  ;;
"api $to/repository/branches")
  fail_if branches
  if [ -e "$public/README.md" ]; then echo '[{"name": "main"}]'; else echo "[]"; fi
  ;;
"api --method POST --input - --header Content-Type: application/json $to/repository/files/README.md")
  fail_if readme
  jq -er 'select(.branch == "main" and .commit_message != "") | .content' >"$public/README.md"
  ;;
"api --method POST --input - --header Content-Type: application/json $to/releases")
  fail_if release
  # A tag needs a commit.
  [ -e "$public/README.md" ] || exit 1
  ls "$public/files" >"$public/files-at-release"
  cat >"$public/release.json"
  ;;
*"$to"*) unexpected "$@" ;;
"api user")
  fail_if user
  jq -n --arg commit_email "${EMAIL:-1-me@users.noreply.gitlab.com}" '{$commit_email}'
  ;;
"api projects/86433557/packages?"*) echo "[]" ;;
"api --method PUT --input "*" projects/86433557/packages/generic/beatcache/9.9.9/"*)
  echo "upload $5" >>"$STATE/published"
  cp "$5" "$STATE/private/"
  ;;
"api projects/86433557/packages/generic/beatcache/9.9.9/"*)
  fail_if private-download
  [ "${DAMAGE:-}" != "private ${!#}" ] || echo damaged
  cat "$STATE/private/${2##*/}"
  ;;
"api --method POST --input - --header Content-Type: application/json projects/86433557/releases")
  fail_if private-release
  # The page needs its tag, and is made once.
  [ -e "$STATE/tag" ] && [ ! -e "$STATE/private-release.json" ] || exit 1
  cat >"$STATE/private-release.json"
  ;;
*) unexpected "$@" ;;
esac
EOF

# Anyone's view of the downloads project: no sign-in of any kind.
stub curl <<'EOF'
[ "$1" = -q ] || unexpected "$@"
case "$*" in *eader* | *" -H"* | *netrc* | *user* | *" -u"* | *oken* | *ookie*) unexpected "$@" ;; esac
url=${!#}
path=${url#https://gitlab.com/api/v4/projects/90696613}
[ "$path" != "$url" ] || unexpected "$@"
while [ "$1" != --output ]; do shift; done
[ "${FAIL:-}" != curl ] || exit 6
if [ "${FAIL:-}" = "status $path" ]; then
  echo oops >"$2"
  printf 503
  exit
fi
public=$STATE/public
case "$path" in
"")
  jq -n --arg visibility "${VISIBILITY:-public}" \
    '{path_with_namespace: "void-realm-solutions/beatcache-downloads", $visibility}' >"$2"
  printf 200
  exit
  ;;
/releases/v9.9.9) file=release.json ;;
/packages/generic/beatcache/9.9.9/*) file=files/${path##*/} ;;
*) unexpected "$@" ;;
esac
if [ -e "$public/$file" ]; then
  cp "$public/$file" "$2"
  printf 200
else
  echo '{"message":"404 Not found"}' >"$2"
  printf 404
fi
EOF

(cd "$bin" && chmod +x cargo codesign curl docker gh git glab pnpm shasum uname)

fresh() { # a new checkout, holding installers left over from an earlier build
  rm -rf "$work" "$state"
  mkdir -p "$work/scripts" "$work/docs/releases" "$work/apps/desktop/src-tauri" \
    "$work/crates/engine/models" "$work/dist-linux" "$work/src" "$state/public/files" "$state/private"
  cp "$repo/scripts/release.sh" "$repo/scripts/linux.sh" "$work/scripts/"
  chmod +x "$work/scripts/"*.sh
  printf '[workspace.package]\nversion = "9.9.9"\n' >"$work/Cargo.toml"
  echo '{"version": "9.9.9"}' >"$work/apps/desktop/src-tauri/tauri.conf.json"
  echo notes >"$work/docs/releases/v9.9.9.md"
  echo code >"$work/src/lib.rs"
  printf '%01000000d' 0 >"$work/crates/engine/models/mn10_as.onnx"
  local file
  for file in _9.9.9_{arm64.deb,aarch64.AppImage,amd64.deb,amd64.AppImage} -9.9.9-1.{aarch64,x86_64}.rpm; do
    echo stale >"$work/dist-linux/App$file"
  done
  echo good >"$state/head"
  echo good >"$state/origin"
  : >"$state/dirty"
}

release() { # command, with FAIL, EMPTY, NO_RPM, NO_WINDOWS, DURING, QUEUED, DAMAGE, VISIBILITY, LEAK and EMAIL passed through
  status=0
  env -i PATH="$bin" HOME="$tmp" STATE="$state" \
    FAIL="${FAIL:-}" EMPTY="${EMPTY:-}" NO_RPM="${NO_RPM:-}" NO_WINDOWS="${NO_WINDOWS:-}" DURING="${DURING:-}" QUEUED="${QUEUED:-}" \
    DAMAGE="${DAMAGE:-}" VISIBILITY="${VISIBILITY:-}" LEAK="${LEAK:-}" EMAIL="${EMAIL:-}" \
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
check "lists eight installers" [ "$(wc -l <"$work/dist-release/SHA256SUMS")" -eq 8 ]
release publish
check "publish succeeds" succeeded
check "pushes the tag" says "tag v9.9.9 pushed"
page=$state/private-release.json
check "makes the release page with the notes" \
  [ "$(jq -r '.tag_name, .name, .description' "$page")" = "$(printf 'v9.9.9\nBeatCache 9.9.9\nnotes')" ]
check "links to the nine files in the private project" \
  [ "$(jq '[.assets.links[] | select(.url == "https://gitlab.com/api/v4/projects/86433557/packages/generic/beatcache/9.9.9/" + .name)] | length' "$page")" = 9 ]
check "leaves no download behind" [ ! -e "$work/dist-release/download" ]
cp "$page" "$state/before"
cp "$state/published" "$state/published-before"
release publish
check "a second run fails" failed
check "and changes nothing" cmp -s "$state/before" "$page"
check "and uploads nothing" cmp -s "$state/published-before" "$state/published"

for step in private-download private-release; do
  echo "publish fails after the tag was pushed: $step"
  fresh
  release build
  FAIL=$step release publish
  check "publish fails" failed
  check "no page is made" [ ! -e "$page" ]
  cp "$state/published" "$state/published-before"
  echo newer >"$state/origin" # main may have moved on since
  release publish
  check "the next run succeeds" succeeded
  check "makes the page" [ -e "$page" ]
  check "uploads and tags nothing twice" cmp -s "$state/published-before" "$state/published"
done

echo "an uploaded file differs"
fresh
release build
DAMAGE="private projects/86433557/packages/generic/beatcache/9.9.9/beatcache_9.9.9_macos_arm64.dmg" release publish
check "publish fails" failed
check "says which" says "beatcache_9.9.9_macos_arm64.dmg is not the one"
check "no page is made" [ ! -e "$page" ]

echo "the tag is another commit"
fresh
release build
printf 'tag-object\trefs/tags/v9.9.9\nother\trefs/tags/v9.9.9^{}\n' >"$state/tag"
release publish
check "publish fails" failed
check "nothing is uploaded or tagged" nothing_published
check "no page is made" [ ! -e "$page" ]

echo "publish with a damaged installer"
fresh
release build
echo damaged >>"$work/dist-release/beatcache_9.9.9_linux_amd64.deb"
release publish
check "publish fails" failed
check "nothing is uploaded or tagged" nothing_published

for step in windows-download pnpm-install cargo-test tauri-build codesign linux-check \
  linux-build-arm64 smoke-arm64 smoke-rpm-arm64 linux-build-amd64 smoke-amd64 smoke-rpm-amd64; do
  echo "$step fails"
  fresh
  FAIL=$step release build
  check "build fails" failed
  check "shows the log" says "stub: $step failed"
  check "no commit is recorded" not_recorded
  check "no leftover installer is taken" no_stale_installer
done

echo "the app contains a folder of the owner"
fresh
LEAK=$tmp release build
check "build fails" failed
check "says why" says "must not become public"
check "no commit is recorded" not_recorded

for arch in arm64 amd64; do
  echo "the $arch build writes no installers"
  fresh
  EMPTY=$arch release build
  check "build fails" failed
  check "no commit is recorded" not_recorded
  check "no leftover installer is taken" no_stale_installer
done

echo "GitHub built other files for Windows"
fresh
NO_WINDOWS=1 release build
check "build fails" failed
check "says why" says "no successful Windows build of these files"
check "no commit is recorded" not_recorded

echo "the build writes no .rpm"
fresh
NO_RPM=1 release build
check "build fails" failed
check "no commit is recorded" not_recorded
check "no leftover installer is taken" no_stale_installer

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

public=$state/public
installers="beatcache_9.9.9_linux_amd64.AppImage
beatcache_9.9.9_linux_amd64.deb
beatcache_9.9.9_linux_amd64.rpm
beatcache_9.9.9_linux_arm64.AppImage
beatcache_9.9.9_linux_arm64.deb
beatcache_9.9.9_linux_arm64.rpm
beatcache_9.9.9_macos_arm64.dmg
beatcache_9.9.9_windows_amd64.exe"
released() { [ -e "$public/release.json" ]; }
not_released() { ! released; }
nothing_public() { [ ! -e "$public/uploads" ] && [ ! -e "$public/README.md" ] && not_released; }
uploaded_once() { [ "$(sort "$public/uploads")" = "$(sort -u "$public/uploads")" ]; }
published() { # a version that is built and published in the private project
  fresh
  release build
  release publish
}
# This script's own tools; the ones above are for release.sh.
all_files=$(printf 'SHA256SUMS\n%s\n' "$installers" | LC_ALL=C sort)

echo "publish-downloads"
published
release publish-downloads
check "succeeds" succeeded
check "releases" released
check "uploads the installers and SHA256SUMS, nothing else, before the release" \
  [ "$(LC_ALL=C sort "$public/files-at-release")" = "$all_files" ]
check "links to each file" \
  [ "$(jq -r '.assets.links[] | select(.url == "https://gitlab.com/api/v4/projects/90696613/packages/generic/beatcache/9.9.9/" + .name) | .name' "$public/release.json" | LC_ALL=C sort)" = "$all_files" ]
check "sets the tag and the notes" \
  [ "$(jq -r '.tag_name, .ref, .description' "$public/release.json")" = "$(printf 'v9.9.9\nmain\nnotes')" ]
check "adds a README" grep -q "beatcache-downloads/-/releases" "$public/README.md"
check "says nothing about the private project" [ -z "$(grep -rl audio-organzer "$public")" ]
check "leaves no download behind" [ ! -e "$work/dist-release/download" ]
cp "$public/release.json" "$state/before"
release publish-downloads
check "a second run refuses" failed
check "says why" says "already released"
check "changes nothing" cmp -s "$state/before" "$public/release.json"

echo "publish-downloads would show the owner's email address"
published
EMAIL=me@example.com release publish-downloads
check "fails" failed
check "says why" says "email address would become public"
check "makes nothing public" nothing_public
published
FAIL=user release publish-downloads
check "fails when GitLab does not say" failed
check "makes nothing public" nothing_public

echo "publish-downloads into a project that has a README"
published
echo mine >"$public/README.md"
release publish-downloads
check "succeeds" succeeded
check "leaves the README alone" [ "$(cat "$public/README.md")" = mine ]

for step in "upload beatcache_9.9.9_linux_arm64.deb" "upload SHA256SUMS" branches readme release; do
  echo "publish-downloads fails in the middle: $step"
  published
  FAIL=$step release publish-downloads
  check "fails" failed
  check "releases nothing" not_released
  release publish-downloads
  check "the next run succeeds" succeeded
  check "releases all files" [ "$(LC_ALL=C sort "$public/files-at-release")" = "$all_files" ]
  check "uploads no file twice" uploaded_once
done

for file in beatcache_9.9.9_macos_arm64.dmg SHA256SUMS; do
  echo "a public download differs: $file"
  published
  DAMAGE=$file release publish-downloads
  check "fails" failed
  check "says which" says "$file"
  check "releases nothing" not_released
  release publish-downloads
  check "the next run stops there too" failed
  check "releases nothing" not_released
done

echo "GitLab cannot be reached, or gives an error"
for fail in curl "status " "status /releases/v9.9.9" \
  "status /packages/generic/beatcache/9.9.9/SHA256SUMS"; do
  published
  FAIL=$fail release publish-downloads
  check "fails ($fail)" failed
  check "releases nothing" not_released
  check "does not take it for a missing file" [ ! -e "$public/files/SHA256SUMS" ]
done

echo "the downloads project is not public"
published
VISIBILITY=private release publish-downloads
check "fails" failed
check "nothing is made public" nothing_public

echo "publish-downloads without a finished, published build"
fresh
release publish-downloads
check "refuses without a build" failed
check "nothing is made public" nothing_public
fresh
release build
release publish-downloads
check "refuses before the tag is on origin" failed
check "says why" says "v9.9.9 is not on origin"
check "nothing is made public" nothing_public
published
printf 'tag-object\trefs/tags/v9.9.9\nother\trefs/tags/v9.9.9^{}\n' >"$state/tag"
release publish-downloads
check "refuses when the tag is another commit" failed
check "nothing is made public" nothing_public
published
FAIL=ls-remote release publish-downloads
check "refuses when origin cannot be asked" failed
check "nothing is made public" nothing_public
published
echo damaged >>"$work/dist-release/beatcache_9.9.9_linux_amd64.deb"
release publish-downloads
check "refuses a damaged installer" failed
check "nothing is made public" nothing_public
published
sed '1d' "$work/dist-release/SHA256SUMS" >"$state/sums"
cp "$state/sums" "$work/dist-release/SHA256SUMS"
release publish-downloads
check "refuses an incomplete SHA256SUMS" failed
check "nothing is made public" nothing_public
published
echo " M docs/releases/v9.9.9.md" >"$state/dirty"
release publish-downloads
check "refuses uncommitted notes" failed
check "nothing is made public" nothing_public

echo "release notes that point to the private project"
published
while IFS= read -r line; do
  printf 'fine\n%s\n' "$line" >"$work/docs/releases/v9.9.9.md"
  release publish-downloads
  check "refuses: $line" failed
  check "shows the line" says "2:"
  check "nothing is made public" nothing_public
done <<'EOF'
See https://gitlab.com/void-realm-solutions/audio-organzer/-/issues/3
Fixed in Audio-Organzer
Fixes #12.
#12 is fixed
A crash (#7)
Merged in !45
Tracked as GL-9
See issue 12
See other/project#4
[Plan](https://gitlab.com/-/project/1/work_items/2)
Closes issue#12
issue no. 12
In MR!45
Part of &12
Built in /Users/someone/project
Since 0123456789abcdef0123456789abcdef01234567
Ask me@example.com
EOF
printf 'fine \377\nFixed in audio-organzer\n' >"$work/docs/releases/v9.9.9.md"
release publish-downloads
check "refuses a line after one that is not UTF-8" failed
check "nothing is made public" nothing_public
cat >"$work/docs/releases/v9.9.9.md" <<'EOF'
# Changes
Older versions: https://gitlab.com/void-realm-solutions/beatcache-downloads/-/releases
Finds samples in C#3 and F#1, up to 2,000 files! 3 of them at once &#38; more.
EOF
release publish-downloads
check "accepts notes without such a link" succeeded

# Two containers share the /work volume of one architecture. Here both are the
# real run.sh, with /work, /src and /out moved into directories of this test.
echo "two Linux runs share the work volume"
box=$tmp/box
mkdir -p "$box/bin" "$box/work" "$box/a/src" "$box/a/out" "$box/b/src" "$box/b/out"
for tool in bash cat cp find mkdir rm tr; do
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
*"--bundles deb,rpm" | *"--bundles appimage")
  for kind in $(tr , ' ' <<<"${!#}"); do
    mkdir -p "$CARGO_TARGET_DIR/release/bundle/$kind"
    extension=$kind
    [ "$kind" != appimage ] || extension=AppImage
    cat source >"$CARGO_TARGET_DIR/release/bundle/$kind/App.$extension"
  done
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
check "the first run builds its own source" \
  [ "$(cat "$box/a/out/App.deb" "$box/a/out/App.rpm")" = "$(printf 'from a\nfrom a')" ]

if [ "$failures" != 0 ]; then
  echo "test-release: $failures checks failed" >&2
  exit 1
fi
echo "test-release: all checks passed"
