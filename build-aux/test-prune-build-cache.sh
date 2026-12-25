#!/bin/sh
# Checks that prune-build-cache.sh removes every trace of the app, in both
# layouts Cargo has used for its build folder, and keeps the crates.
set -eu

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT HUP INT TERM
prune="$(dirname "$0")/prune-build-cache.sh"
release="$work/cache/cargo-target/release"

add() {
    for file in "$@"; do
        mkdir -p "$(dirname "$file")"
        : > "$file"
    done
}
add "$release/adventure-mods" "$release/adventure-mods.d" "$release/libadventure_mods.rlib" \
    "$release/.fingerprint/adventure-mods-1a/bin-adventure-mods" \
    "$release/deps/adventure_mods-1a" "$release/deps/libadventure_mods-1a.rlib" \
    "$release/build/adventure-mods-1a/output" \
    "$release/build/adventure-mods/1a/out/libadventure_mods-1a.rlib"
add "$release/.fingerprint/egui-1a/lib-egui" "$release/deps/libegui-1a.rlib" \
    "$release/build/aws-lc-sys/1a/out/libcrypto.a" "$work/cache/tools/1a/7zz" \
    "$work/cache/cargo-target/cargo-home/registry/cache/egui.crate"

sh "$prune" "$work/cache"

left=$(cd "$work/cache" && find . -type f | LC_ALL=C sort)
expected='./cargo-target/cargo-home/registry/cache/egui.crate
./cargo-target/release/.fingerprint/egui-1a/lib-egui
./cargo-target/release/build/aws-lc-sys/1a/out/libcrypto.a
./cargo-target/release/deps/libegui-1a.rlib
./tools/1a/7zz'
if [ "$left" != "$expected" ]; then
    echo "Wrong files left:" >&2
    echo "$left" >&2
    exit 1
fi
if find "$work/cache" | grep -q 'adventure[-_]mods'; then
    echo "The app is still in the cache" >&2
    exit 1
fi

# A cache with no build in it is a broken run, not something to save.
rm -rf "$release"
if sh "$prune" "$work/cache" 2> /dev/null; then
    echo "Pruned a cache with no build" >&2
    exit 1
fi
if sh "$prune" 2> /dev/null; then
    echo "Ran without a folder" >&2
    exit 1
fi
