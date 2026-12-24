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
# The build cache remembers where ONNX Runtime was downloaded to, so keep the
# download beside it. In the container's own home it is gone by the next run,
# and that run fails to link.
export ORT_CACHE_DIR=/work/ort
# Cargo does not repeat the download when only its folder is missing or moved.
if [ ! -d "$ORT_CACHE_DIR" ]; then
  rm -rf "$CARGO_TARGET_DIR"/*/build/ort-sys-* "$CARGO_TARGET_DIR"/*/.fingerprint/ort-sys-*
fi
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
  # A failed build must not leave an older package for the smoke test to pass on.
  rm -f /out/*_"$(dpkg --print-architecture)".deb /out/*."$(uname -m)".rpm \
    /out/*_"$(uname -m)".AppImage /out/*_"$(dpkg --print-architecture)".AppImage
  rm -rf "$CARGO_TARGET_DIR/release/bundle"
  bundles=$CARGO_TARGET_DIR/release/bundle
  $app tauri build --bundles deb,rpm
  cp -v "$bundles"/deb/*.deb "$bundles"/rpm/*.rpm /out/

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
