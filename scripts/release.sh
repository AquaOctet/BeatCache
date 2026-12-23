#!/usr/bin/env bash
# Makes a release from this Mac. Everything heavy runs here, because GitLab
# runner minutes cost money; the pushed tag only starts one small GitLab job
# that turns the uploaded files into a release page.
#
#   scripts/release.sh build     runs the checks and builds all installers into
#                                dist-release/; of these, only the Linux .deb
#                                files are smoke-tested (installed and started)
#   scripts/release.sh publish   uploads them and pushes the tag v<version>
#
# The version comes from Cargo.toml. Before a release: raise it there and in
# apps/desktop/src-tauri/tauri.conf.json, write docs/releases/v<version>.md,
# and merge to main.
set -euo pipefail

cd "$(dirname "$0")/.."
project=void-realm-solutions%2Faudio-organzer
version=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' Cargo.toml)
tag=v$version
out=dist-release
name=sample-organizer_$version

die() {
  echo "release: $*" >&2
  exit 1
}

preflight() {
  [ "$(uname -sm)" = "Darwin arm64" ] || die "the macOS app is built here, so this needs an Apple silicon Mac"
  [ "$(jq -r .version apps/desktop/src-tauri/tauri.conf.json)" = "$version" ] ||
    die "tauri.conf.json does not say $version"
  [ -s "docs/releases/$tag.md" ] || die "docs/releases/$tag.md is missing"
  local changes existing
  changes=$(git status --porcelain)
  [ -z "$changes" ] || die "there are uncommitted changes"
  git fetch -q origin main --tags
  [ "$(git rev-parse HEAD)" = "$(git rev-parse origin/main)" ] || die "HEAD is not origin/main"
  # On a line of its own: a failure here must not read as "no such tag".
  existing=$(git ls-remote --tags origin "refs/tags/$tag") ||
    die "could not ask origin whether $tag exists"
  [ -z "$existing" ] || die "$tag already exists"
}

macos() {
  # A target directory of its own: bundling replaces the .app, which may be open.
  export CARGO_TARGET_DIR=$PWD/target/dist-release CI=true
  # Ad-hoc signature. Without any, macOS calls a downloaded app damaged.
  export APPLE_SIGNING_IDENTITY=-
  rm -rf "$CARGO_TARGET_DIR/release/bundle"
  pnpm --dir apps/desktop install --frozen-lockfile
  cargo test --workspace --locked
  pnpm --dir apps/desktop tauri build --bundles app,dmg
  codesign --verify --deep --strict "$CARGO_TARGET_DIR"/release/bundle/macos/*.app
  cp "$CARGO_TARGET_DIR"/release/bundle/dmg/*.dmg "$out/${name}_macos_arm64.dmg"
}

linux() { # Docker's name, then the AppImage's name for the processor
  # An earlier build of this version must not stand in for this one.
  rm -f dist-linux/*_"$version"_"$1".deb dist-linux/*_"$version"_"$2".AppImage
  ARCH=$1 JOBS=3 scripts/linux.sh build
  ARCH=$1 scripts/linux.sh smoke
  cp dist-linux/*_"$version"_"$1".deb "$out/${name}_linux_$1.deb"
  cp dist-linux/*_"$version"_"$2".AppImage "$out/${name}_linux_$1.AppImage"
}

step() { # name, command...
  local log=$out/$1.log status
  shift
  # Not "if (...)": bash ignores set -e in everything run as a condition, so a
  # function would go on after a failed command.
  set +e
  # Lines starting "waiting: " also reach the screen, so a queued step does not
  # look hung.
  (
    set -e
    "$@"
  ) 2>&1 | tee "$log" | grep --line-buffered '^waiting: ' >&2
  status=${PIPESTATUS[0]}
  set -e
  if [ "$status" != 0 ]; then
    tail -30 "$log" >&2
    die "failed, see $log"
  fi
  echo "ok: $log"
}

build() {
  preflight
  local commit changes touched
  commit=$(git rev-parse HEAD)
  rm -rf "$out"
  mkdir "$out"
  : >"$out/started"
  step macos macos
  step linux-check env ARCH=arm64 scripts/linux.sh check
  step linux-arm64 linux arm64 aarch64
  step linux-amd64 linux amd64 amd64
  (cd "$out" && shasum -a 256 "$name"_* >SHA256SUMS && cat SHA256SUMS)
  # Every step reads the checkout as it is then. publish only accepts a build
  # that has a recorded commit, so record it only if the checkout held still.
  changes=$(git status --porcelain)
  # A file changed and put back leaves no trace there, only a newer time.
  touched=$(git ls-files -z | xargs -0 sh -c 'find "$@" -prune -newer "$0"' "$out/started")
  if [ "$(git rev-parse HEAD)" != "$commit" ] || [ -n "$changes$touched" ]; then
    [ -z "$touched" ] || printf 'written during the build:\n%s\n' "$touched" >&2
    die "the checkout changed during the build; run: scripts/release.sh build"
  fi
  echo "$commit" >"$out/commit"
}

publish() {
  preflight
  [ "$(cat "$out/commit" 2>/dev/null)" = "$(git rev-parse HEAD)" ] ||
    die "$out/ was not built from this commit; run: scripts/release.sh build"
  (cd "$out" && shasum -a 256 --check SHA256SUMS)
  [ "$(glab api "projects/$project/packages?package_name=sample-organizer&package_version=$version" | jq length)" = 0 ] ||
    die "package $version was already uploaded; delete it in GitLab to start over"
  local file
  for file in "$out/$name"_* "$out/SHA256SUMS"; do
    echo "uploading $file"
    glab api --method PUT --input "$file" --header "Content-Type: application/octet-stream" \
      "projects/$project/packages/generic/sample-organizer/$version/$(basename "$file")" >/dev/null
  done
  git tag -a "$tag" -m "Sample Organizer $version"
  # Not with ci.skip: this pipeline is the point of the tag.
  git push origin "refs/tags/$tag"
  echo "tag $tag pushed; its pipeline publishes the release"
}

case "${1:-}" in
build) build ;;
publish) publish ;;
*)
  sed -n '2,14p' "$0"
  exit 2
  ;;
esac
