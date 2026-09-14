#!/usr/bin/env bash
# Regenerates the committed format-parity fixtures (clip.*) from the synthetic
# one-second clip defined in mod.rs (`parity_clip`).
#
# clip.wav is written by the ignored test `regenerate_parity_clip_wav`; the
# other containers are encoded with macOS `afconvert` (no MP3 encoder ships
# with macOS, and neither ffmpeg nor lame was available, so clip.mp3 is absent;
# the test skips formats whose file is missing).
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
cargo test -p engine --test descriptors regenerate_parity_clip_wav -- --ignored
afconvert -f AIFF -d BEI16 "$here/clip.wav" "$here/clip.aiff"
afconvert -f flac -d flac "$here/clip.wav" "$here/clip.flac"
afconvert -f m4af -d alac "$here/clip.wav" "$here/clip.m4a"
afconvert -f caff -d LEI16 "$here/clip.wav" "$here/clip.caf"
if command -v ffmpeg >/dev/null 2>&1; then
  ffmpeg -y -loglevel error -i "$here/clip.wav" -codec:a libmp3lame -q:a 2 "$here/clip.mp3"
elif command -v lame >/dev/null 2>&1; then
  lame --quiet -V2 "$here/clip.wav" "$here/clip.mp3"
else
  echo "no MP3 encoder found; clip.mp3 not generated" >&2
fi
ls -la "$here"/clip.*
