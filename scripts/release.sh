#!/usr/bin/env bash
# Makes a release from this Mac. Nothing runs on GitLab, because its runner
# minutes cost money. Only the Windows installer comes from elsewhere: GitHub
# builds it for free on the public mirror, see .github/workflows/windows.yml.
#
#   scripts/release.sh build     runs the checks and builds all installers into
#                                dist-release/; of these, only the Linux .deb
#                                and .rpm files are smoke-tested (installed on
#                                Ubuntu and Fedora, and started). Needs a
#                                successful Windows build of the same files
#   scripts/release.sh publish   uploads them, pushes the tag v<version> and
#                                makes the release page; if it fails after the
#                                tag was pushed, run it again
#   scripts/release.sh publish-downloads
#                                afterwards, puts the same files and the release
#                                notes into the public downloads project, where
#                                users and the app's update check find them; safe
#                                to run again after a failure
#
# The version comes from Cargo.toml. Before a release: raise it there and in
# apps/desktop/src-tauri/tauri.conf.json, write docs/releases/v<version>.md,
# and merge to main.
set -euo pipefail

cd "$(dirname "$0")/.."
project=86433557 # void-realm-solutions/audio-organzer, which is private
version=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' Cargo.toml)
tag=v$version
out=dist-release
name=beatcache_$version
installers=("${name}_macos_arm64.dmg" "${name}_windows_amd64.exe"
  "${name}_linux_amd64.deb" "${name}_linux_amd64.rpm" "${name}_linux_amd64.AppImage"
  "${name}_linux_arm64.deb" "${name}_linux_arm64.rpm" "${name}_linux_arm64.AppImage")
notes=docs/releases/$tag.md
# The public project, which holds installers and release notes and nothing else.
# The app asks it for new versions, see apps/desktop/src/lib/updates.ts.
downloads=90696613
downloads_path=void-realm-solutions/beatcache-downloads
downloads_api=https://gitlab.com/api/v4/projects/$downloads
github=AquaOctet/BeatCache

die() {
  echo "release: $*" >&2
  exit 1
}

preflight() {
  [ "$(uname -sm)" = "Darwin arm64" ] || die "the macOS app is built here, so this needs an Apple silicon Mac"
  [ "$(jq -r .version apps/desktop/src-tauri/tauri.conf.json)" = "$version" ] ||
    die "tauri.conf.json does not say $version"
  [ -s "$notes" ] || die "$notes is missing"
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
  # Rust puts the paths of source files into the program, and with them the name
  # of the owner's account.
  RUSTFLAGS="--remap-path-prefix=$HOME=/build" pnpm --dir apps/desktop tauri build --bundles app,dmg
  if grep -rqF -e "$HOME/" "$CARGO_TARGET_DIR"/release/bundle/macos/*.app; then
    die "the app contains paths in $HOME, which must not become public"
  fi
  codesign --verify --deep --strict "$CARGO_TARGET_DIR"/release/bundle/macos/*.app
  cp "$CARGO_TARGET_DIR"/release/bundle/dmg/*.dmg "$out/${name}_macos_arm64.dmg"
}

windows() {
  local tree runs run sha found=
  # The commits on GitHub have other IDs, as they show another email address.
  # What they hold is the same.
  tree=$(git rev-parse 'HEAD^{tree}')
  runs=$(gh run list --repo "$github" --workflow windows.yml --status success --limit 20 \
    --json databaseId,headSha --jq '.[] | "\(.databaseId) \(.headSha)"')
  while read -r run sha; do
    [ -n "$run" ] || continue
    if [ "$(gh api "repos/$github/git/commits/$sha" --jq .tree.sha </dev/null)" = "$tree" ]; then
      found=$run
      break
    fi
  done <<<"$runs"
  [ -n "$found" ] || die "GitHub has no successful Windows build of these files; push the \
copy without your email address to a branch windows-$version on $github, and wait for its build"
  gh run download "$found" --repo "$github" --name windows-installer --dir "$out/windows"
  cp "$out/windows/BeatCache_${version}_x64-setup.exe" "$out/${name}_windows_amd64.exe"
  rm -r "$out/windows"
}

linux() { # Docker's name for the processor, then the AppImage's and the .rpm's
  # An earlier build of this version must not stand in for this one.
  rm -f dist-linux/*_"$version"_"$1".deb dist-linux/*_"$version"_"$2".AppImage \
    dist-linux/*-"$version"-1."$3".rpm
  ARCH=$1 JOBS=3 scripts/linux.sh build
  ARCH=$1 scripts/linux.sh smoke
  ARCH=$1 scripts/linux.sh smoke-rpm
  cp dist-linux/*_"$version"_"$1".deb "$out/${name}_linux_$1.deb"
  cp dist-linux/*-"$version"-1."$3".rpm "$out/${name}_linux_$1.rpm"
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
  # First, because it fails at once when there is no such build.
  step windows windows
  step macos macos
  step linux-check env ARCH=arm64 scripts/linux.sh check
  step linux-arm64 linux arm64 aarch64 aarch64
  step linux-amd64 linux amd64 amd64 x86_64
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

upload() { # project, file
  echo "uploading $2"
  glab api --method PUT --input "$2" --header "Content-Type: application/octet-stream" \
    "projects/$1/packages/generic/beatcache/$version/$(basename "$2")" >/dev/null
}

tag_commit() { # the commit of the tag on origin; prints nothing without a tag
  local tagged
  tagged=$(git ls-remote --tags origin "refs/tags/$tag" "refs/tags/$tag^{}") ||
    die "could not ask origin for $tag"
  # The last line has the commit; the one before it is the tag's own object.
  tagged=${tagged##*$'\n'}
  echo "${tagged%%$'\t'*}"
}

check_build() { # stops unless $out/ holds every installer, undamaged
  local file
  [ "$(wc -l <"$out/SHA256SUMS")" -eq ${#installers[@]} ] ||
    die "SHA256SUMS does not list ${#installers[@]} files"
  for file in "${installers[@]}"; do
    grep -q "^[0-9a-f]\{64\}  $file\$" "$out/SHA256SUMS" || die "SHA256SUMS does not list $file"
  done
  (cd "$out" && shasum -a 256 --check SHA256SUMS)
}

release_page() { # project; one request, so that tag, notes and links appear together
  printf '%s\n' "${installers[@]}" SHA256SUMS | jq -nR --arg tag "$tag" --arg name "BeatCache $version" \
    --rawfile description "$notes" \
    --arg url "https://gitlab.com/api/v4/projects/$1/packages/generic/beatcache/$version" \
    '{tag_name: $tag, ref: "main", $name, $description,
      assets: {links: [inputs | {name: ., url: "\($url)/\(.)", link_type: "package"}]}}' |
    glab api --method POST --input - --header "Content-Type: application/json" \
      "projects/$1/releases" >/dev/null
}

upload_and_tag() {
  preflight
  [ "$(cat "$out/commit")" = "$(git rev-parse HEAD)" ] ||
    die "$out/ was not built from this commit; run: scripts/release.sh build"
  [ "$(glab api "projects/$project/packages?package_name=beatcache&package_version=$version" | jq length)" = 0 ] ||
    die "package $version was already uploaded; delete it in GitLab to start over"
  local file
  for file in "${installers[@]}" SHA256SUMS; do
    upload "$project" "$out/$file"
  done
  git tag -a "$tag" -m "BeatCache $version"
  git push origin "refs/tags/$tag"
  echo "tag $tag pushed"
}

publish() {
  local commit tagged file
  commit=$(cat "$out/commit" 2>/dev/null) || die "$out/ holds no finished build of $version"
  check_build
  tagged=$(tag_commit)
  if [ -z "$tagged" ]; then
    upload_and_tag
  else
    [ "$tagged" = "$commit" ] || die "$out/ was built from $commit, but $tag is $tagged"
    echo "$tag is already on origin; only the release page is left"
  fi
  # What GitLab has now, not what was sent.
  for file in "${installers[@]}" SHA256SUMS; do
    glab api "projects/$project/packages/generic/beatcache/$version/$file" >"$out/download" ||
      die "could not download $file again to check it; run this again"
    cmp -s "$out/$file" "$out/download" || die "the uploaded $file is not the one in $out/"
  done
  rm "$out/download"
  release_page "$project" || die "could not make the release page of $tag; run this again, unless it is already there"
  echo "released $tag in the private project; next: scripts/release.sh publish-downloads"
}

fetch_public() { # path in the downloads project, target; prints the HTTP status
  # What anyone gets, without signing in. -q: not even with a sign-in from ~/.curlrc.
  curl -q --silent --show-error --location --proto =https --retry 3 \
    --output "$2" --write-out '%{http_code}' "$downloads_api$1" ||
    die "could not reach $downloads_api$1"
}

is_public() { # file: whether anyone can download it; stops if that is not our file
  local code
  code=$(fetch_public "/packages/generic/beatcache/$version/$1" "$out/download") || exit 1
  case $code in
  200)
    cmp -s "$out/$1" "$out/download" ||
      die "the public $1 is not the one in $out/; delete package $version in $downloads_path to start over"
    rm "$out/download"
    ;;
  404) return 1 ;;
  *) die "GitLab answered $code for the public $1; try again later" ;;
  esac
}

check_notes() {
  local changes text found status=0
  [ -s "$notes" ] || die "$notes is missing"
  changes=$(git status --porcelain -- "$notes")
  [ -z "$changes" ] || die "$notes has uncommitted changes"
  # Any GitLab address but that of the downloads project, everything GitLab
  # reads as an issue or merge request, folders, commits and email addresses. "C#3" is a note, not an issue.
  text=$(LC_ALL=C sed "s#https://gitlab.com/$downloads_path##g" "$notes") || die "could not read $notes"
  found=$(LC_ALL=C grep -naiE \
    -e 'audio-organzer|gitlab\.com|void-realm-solutions|work_items|merge_requests' \
    -e '(^|[^[:alnum:]_&])([#!&]|gl-)[0-9]' \
    -e '/[[:alnum:]_.-]+[#!][0-9]' \
    -e '(^|[^[:alnum:]])(issues?|merge requests?|mrs?)[^[:alnum:]]*(no[. ]+)?[0-9]' \
    -e '/(users|home)/' \
    -e '(^|[^[:alnum:]])[0-9a-f]{40}([^[:alnum:]]|$)' \
    -e '[[:alnum:]._+-]+@[[:alnum:]-]+\.[[:alnum:]]' <<<"$text") || status=$?
  case $status in
  0) die "$notes would be public, but points to the private project or its issues:
$found" ;;
  1) ;;
  *) die "could not check $notes" ;;
  esac
}

readme() {
  cat <<EOF
# BeatCache

A desktop app for Mac and Linux that finds audio samples by what they sound
like. Preview them and drag them into your DAW. Your files are only read, never
moved or changed.

**[Download the newest version](https://gitlab.com/$downloads_path/-/releases)**

Each release says which file is for which system. This project only holds the
downloads.
EOF
}

publish_downloads() {
  local commit tagged code branches file

  commit=$(cat "$out/commit" 2>/dev/null) || die "$out/ holds no finished build of $version"
  tagged=$(tag_commit)
  [ -n "$tagged" ] || die "$tag is not on origin; run: scripts/release.sh publish"
  [ "$tagged" = "$commit" ] || die "$out/ was built from $commit, but $tag is $tagged"
  check_build
  check_notes

  code=$(fetch_public "" "$out/download")
  [ "$code" = 200 ] && jq -e --arg path "$downloads_path" \
    '.path_with_namespace == $path and .visibility == "public"' "$out/download" >/dev/null ||
    die "project $downloads is not the public $downloads_path (HTTP status $code)"
  code=$(fetch_public "/releases/$tag" "$out/download")
  case $code in
  404) ;;
  200) die "$tag is already released in $downloads_path, and a finished release is not changed" ;;
  *) die "GitLab answered $code when asked for the release $tag; try again later" ;;
  esac

  # GitLab signs the README's commit with this address, for anyone to read.
  glab api user | jq -e '.commit_email // "" | endswith("@users.noreply.gitlab.com")' >/dev/null ||
    die "your real email address would become public. In GitLab, under Edit profile, set \
\"Commit email\" to \"Use a private email\", then run this again"

  for file in "${installers[@]}" SHA256SUMS; do
    if is_public "$file"; then
      echo "already there: $file"
      continue
    fi
    upload "$downloads" "$out/$file"
    is_public "$file" || die "$file was uploaded, but cannot be downloaded without signing in"
  done
  rm -f "$out/download"

  # The tag needs a commit to point to.
  branches=$(glab api "projects/$downloads/repository/branches")
  if [ "$(jq length <<<"$branches")" = 0 ]; then
    echo "adding a README.md to the empty project"
    jq -n --arg content "$(readme)" '{branch: "main", commit_message: "Add a README", $content}' |
      glab api --method POST --input - --header "Content-Type: application/json" \
        "projects/$downloads/repository/files/README.md" >/dev/null
  fi

  # Last, when everything it links to is there.
  release_page "$downloads"
  code=$(fetch_public "/releases/$tag" "$out/download")
  rm -f "$out/download"
  [ "$code" = 200 ] || die "$tag was released, but cannot be seen without signing in (HTTP status $code)"
  echo "released: https://gitlab.com/$downloads_path/-/releases/$tag"
}

case "${1:-}" in
build) build ;;
publish) publish ;;
publish-downloads) publish_downloads ;;
*)
  sed -n '2,22p' "$0"
  exit 2
  ;;
esac
