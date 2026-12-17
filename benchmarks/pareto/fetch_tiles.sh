#!/bin/sh
# Download 12 OpenStreetMap tiles (a few KB each) into ./tiles.
# Respect https://operations.osmfoundation.org/policies/tiles/ : this is a
# small, sequential, one-off fetch. Do not use it for bulk downloads.
set -eu
mkdir -p tiles
for t in 4/8/5 5/3/15 6/10/22 10/511/340 12/963/1584 13/2412/3078 14/8512/5700 \
         15/16370/10893 16/19293/24640 16/33187/22615 17/65536/43690 17/116408/51630; do
  curl -fsS -A "pnjet-benchmark" -o "tiles/$(echo "$t" | tr / _).png" \
    "https://tile.openstreetmap.org/$t.png"
  sleep 1
done
