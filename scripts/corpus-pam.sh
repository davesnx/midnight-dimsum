#!/usr/bin/env bash
# Decode corpus/images to RGBA PAM files (first frame, longest side at most
# MAX_SIDE, default 480 like the bench) in corpus/pam/, so the JS and
# Rust benchmarks read the same pixels. Needs ffmpeg.
set -euo pipefail
cd "$(dirname "$0")/.."
max=${MAX_SIDE:-480}
out=${1:-corpus/pam}
mkdir -p "$out"
for f in corpus/images/*; do
  name=$(basename "${f%.*}")
  ffmpeg -v error -y -i "$f" -frames:v 1 \
    -vf "scale='min($max,iw)':'min($max,ih)':force_original_aspect_ratio=decrease" \
    -pix_fmt rgba -f image2 -c:v pam "$out/$name.pam" || echo "skip $f" >&2
done
ls "$out" | wc -l
