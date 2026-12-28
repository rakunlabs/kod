#!/bin/sh
# Makes the icons from the shapes in assets/icon/kod.svg. Needs ImageMagick.
set -eu

cd "$(dirname "$0")/../assets/icon"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

# Drawn here because ImageMagick's own SVG support differs from system to system.
convert -size 1472x1472 'xc:#ededed' -fill '#252525' +antialias \
    -draw 'scale 8,8 translate 20.5,32 polygon 12,12 54,12 54,108 12,108 12,94 40,94 40,26 12,26' \
    -draw 'scale 8,8 translate 20.5,32 polygon 111,12 131,12 82,60 131,108 111,108 62,60' \
    "$tmp/big.png"
sizes=""
for size in 16 20 24 32 40 48 64 128 256; do
    convert "$tmp/big.png" -filter Box -resize "${size}x${size}" "PNG32:$tmp/$size.png"
    sizes="$sizes $tmp/$size.png"
done
# shellcheck disable=SC2086
convert $sizes -type TrueColorAlpha kod.ico
convert "$tmp/256.png" -strip PNG32:kod.png
