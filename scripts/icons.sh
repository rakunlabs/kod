#!/bin/sh
# Makes the icons from the shapes in assets/icon/kod.svg. Needs ImageMagick.
set -eu

cd "$(dirname "$0")/../assets/icon"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

# Drawn here because ImageMagick's own SVG support differs from system to system.
convert -size 1664x1664 xc:none +antialias \
    -draw 'scale 16,16 translate 0,2 fill #f5f5f5 polygon 80,10 96,10 56,50 96,90 80,90 40,50' \
    -draw 'scale 16,16 translate 0,2 fill #4b4b4b polygon 64,10 80,10 40,50 80,90 64,90 24,50' \
    -draw 'scale 16,16 translate 0,2 fill #252525 polygon 48,10 64,10 24,50 64,90 48,90 8,50' \
    "$tmp/big.png"
sizes=""
for size in 16 20 24 32 40 48 64 128 256; do
    convert "$tmp/big.png" -filter Box -resize "${size}x${size}" "PNG32:$tmp/$size.png"
    sizes="$sizes $tmp/$size.png"
done
# shellcheck disable=SC2086
convert $sizes -type TrueColorAlpha kod.ico
convert "$tmp/256.png" -strip PNG32:kod.png
