#!/usr/bin/env bash
# Checks and builds the app for Linux in Docker (Docker Desktop or OrbStack),
# instead of on paid GitLab runners.
#
#   scripts/linux.sh check          format, clippy, licences, all tests, frontend
#   scripts/linux.sh build          .deb, .rpm and .AppImage into dist-linux/
#   scripts/linux.sh smoke          installs that .deb on a bare Ubuntu, runs the
#                                   app, drags samples into another program and
#                                   uninstalls it
#   scripts/linux.sh smoke-rpm [IMAGE]  the same with the .rpm on a bare Fedora, or
#                                   on IMAGE, for example opensuse/tumbleweed
#   scripts/linux.sh load DIR       indexes DIR (read-only) in the packaged app,
#                                   then plays, seeks, searches and drags
#   ARCH=amd64 scripts/linux.sh ... for x86-64 PCs (emulated, slower on a Mac)
#
# ARCH defaults to this machine's own. JOBS (default 4) limits parallel rustc.
set -euo pipefail

cd "$(dirname "$0")/.."
mode=${1:-}
case "$mode" in check | build | smoke | smoke-rpm | load) ;; *) sed -n '2,16p' "$0"; exit 2 ;; esac

arch=${ARCH:-$(docker version --format '{{.Server.Arch}}')}
if [ "$mode" = smoke ]; then
  deb=$(cd dist-linux && ls -t ./*_"$arch".deb | head -1)
  exec docker run --rm --platform "linux/$arch" --shm-size 512m \
    -v "$PWD/dist-linux:/out" -v "$PWD/scripts/linux:/s:ro" \
    ubuntu:24.04 bash /s/smoke.sh "${deb#./}"
fi

if [ "$mode" = smoke-rpm ]; then
  case $arch in arm64) cpu=aarch64 ;; amd64) cpu=x86_64 ;; *) cpu=$arch ;; esac
  rpm=$(cd dist-linux && ls -t ./*."$cpu".rpm | head -1)
  exec docker run --rm --platform "linux/$arch" --shm-size 512m \
    -v "$PWD/dist-linux:/out" -v "$PWD/scripts/linux:/s:ro" \
    "${2:-fedora:45}" bash /s/smoke.sh "${rpm#./}"
fi

if [ "$mode" = load ]; then
  samples=$(cd "${2:?usage: scripts/linux.sh load DIR}" && pwd)
  deb=$(cd dist-linux && ls -t ./*_"$arch".deb | head -1)
  docker build -q --platform "linux/$arch" -t "sample-organizer-load:$arch" \
    -f scripts/linux/Dockerfile.load scripts/linux
  exec docker run --rm --init --platform "linux/$arch" --shm-size 1g \
    -v "$PWD/dist-linux:/out" -v "$PWD/scripts/linux:/s:ro" -v "$samples:/samples:ro" \
    "sample-organizer-load:$arch" bash /s/load.sh "${deb#./}"
fi

image=sample-organizer-linux:$arch
model=crates/engine/models/mn10_as.onnx
if [ "$(wc -c <"$model")" -lt 1000000 ]; then
  echo "$model is a git LFS pointer; run: git lfs pull" >&2
  exit 1
fi

docker build --platform "linux/$arch" -t "$image" scripts/linux
mkdir -p dist-linux
# Named volumes keep the build cache between runs and off the slow bind mount.
exec docker run --rm --platform "linux/$arch" \
  -v "$PWD:/src:ro" -v "$PWD/dist-linux:/out" \
  -v "sample-organizer-work-$arch:/work" \
  -v "sample-organizer-cargo-$arch:/usr/local/cargo/registry" \
  -e "CARGO_BUILD_JOBS=${JOBS:-4}" \
  "$image" bash /src/scripts/linux/run.sh "$mode"
