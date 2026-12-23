#!/usr/bin/env bash
# Runs inside the container started by scripts/linux.sh.
set -euo pipefail

mkdir -p /work/src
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
  # linuxdeploy is itself an AppImage and containers have no FUSE.
  APPIMAGE_EXTRACT_AND_RUN=1 $app tauri build
  cp -v "$CARGO_TARGET_DIR"/release/bundle/deb/*.deb \
    "$CARGO_TARGET_DIR"/release/bundle/appimage/*.AppImage /out/
  ;;
esac
