#!/usr/bin/env bash
# Runs inside the container started by scripts/linux.sh.
set -euo pipefail

mkdir -p /work/src
# Every checkout on this machine shares the /work volume. Take turns, or one
# run's rsync swaps the sources under another's build. The lock is held until
# this script and everything it started have ended.
exec 9>/work/.lock
if ! flock -n 9; then
  echo "waiting: another Linux check or build is using the work volume"
  flock 9
fi
# By content, and without copying modification times: cargo rebuilds a file only
# when it is newer than the last build, and an edit made while that build was
# running is not.
rsync -rlp --checksum --delete --exclude /target --exclude /dist-linux --exclude /.git \
  --exclude /.claude --exclude node_modules --exclude dist /src/ /work/src/
cd /work/src
export CARGO_TARGET_DIR=/work/target
app="pnpm --dir apps/desktop"
$app install --frozen-lockfile

case "$1" in
check)
  cargo fmt --all -- --check
  cargo deny check licenses
  $app build
  $app test
  cargo clippy --workspace --all-targets --locked -- -D warnings
  cargo test --workspace --locked
  ;;
build)
  rm -rf "$CARGO_TARGET_DIR/release/bundle"
  bundles=$CARGO_TARGET_DIR/release/bundle
  $app tauri build --bundles deb
  cp -v "$bundles"/deb/*.deb /out/

  # The AppImage tools are AppImages themselves; containers have no FUSE.
  export APPIMAGE_EXTRACT_AND_RUN=1
  if ! $app tauri build --bundles appimage; then
    # Under emulation (x86-64 on an ARM Mac) the "AI" magic in an AppImage's
    # ELF header stops the kernel from recognising it. Clear it in the tools
    # the first attempt downloaded, and try again.
    find "$HOME/.cache/tauri" -name '*.AppImage' -exec \
      dd if=/dev/zero of={} bs=1 seek=8 count=3 conv=notrunc status=none \;
    $app tauri build --bundles appimage
  fi
  cp -v "$bundles"/appimage/*.AppImage /out/
  ;;
esac
