#!/bin/sh
# Make a build cache ready to save: remove the app itself and keep only the
# crates it uses. Cargo decides whether the app changed from file times, and
# packagers rewrite those, so a kept app could ship in place of a newer one.
set -eu

if [ "$#" -ne 1 ]; then
    echo "Usage: $0 CACHE_DIR" >&2
    exit 2
fi

target="$1/cargo-target"
if [ ! -d "$target/release" ]; then
    echo "No release build in $target" >&2
    exit 1
fi
find "$target" -depth \
    \( -name 'adventure[-_]mods*' -o -name 'libadventure_mods*' \) \
    -exec rm -rf {} +
