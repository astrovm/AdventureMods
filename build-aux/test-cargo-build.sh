#!/bin/sh
set -eu

tmp_dir=$(mktemp -d)
trap 'rm -rf "$tmp_dir"' EXIT HUP INT TERM

source_dir="$tmp_dir/source"
build_dir="$tmp_dir/build"
bin_dir="$tmp_dir/bin"
output_dir="$tmp_dir/output"
mkdir -p "$source_dir" "$bin_dir" "$output_dir"
: > "$source_dir/Cargo.toml"

# Records its arguments and leaves a binary where Cargo would.
cat > "$bin_dir/cargo" <<'SCRIPT'
#!/bin/sh
set -eu
printf '%s\n' "$@" > "$TEST_OUTPUT/args"
profile=debug
for arg in "$@"; do
    if [ "$arg" = --release ]; then
        profile=release
    fi
done
mkdir -p "$CARGO_TARGET_DIR/$profile"
echo "$profile" > "$CARGO_TARGET_DIR/$profile/adventure-mods"
SCRIPT
chmod +x "$bin_dir/cargo"

for buildtype in release plain debugoptimized minsize debug; do
    rm -rf "$build_dir" "$output_dir"/*
    mkdir -p "$build_dir"
    TEST_OUTPUT="$output_dir" PATH="$bin_dir:$PATH" \
        sh "$(dirname "$0")/cargo-build.sh" \
        "$build_dir" "$source_dir" "$output_dir/binary" "$buildtype" adventure-mods \
        > /dev/null
    if [ "$buildtype" = debug ]; then
        expected=debug
    else
        expected=release
    fi
    test "$(cat "$output_dir/binary")" = "$expected"
done

# config.rs is copied only when it changed, so the second run from
# meson install doesn't make Cargo rebuild the app.
rm -rf "$build_dir"
mkdir -p "$build_dir/src" "$source_dir/src"
build() {
    TEST_OUTPUT="$output_dir" PATH="$bin_dir:$PATH" \
        sh "$(dirname "$0")/cargo-build.sh" \
        "$build_dir" "$source_dir" "$output_dir/binary" release adventure-mods \
        > /dev/null
}
echo 'pub const PROFILE: &str = "default";' > "$build_dir/src/config.rs"
build
cmp "$build_dir/src/config.rs" "$source_dir/src/config.rs"
touch -d @0 "$source_dir/src/config.rs"
build
test "$(stat -c %Y "$source_dir/src/config.rs")" = 0
echo 'pub const PROFILE: &str = "development";' > "$build_dir/src/config.rs"
build
cmp "$build_dir/src/config.rs" "$source_dir/src/config.rs"

# With a cache folder, the crates stay there. Without one, or when CCACHE_DIR
# is only ccache's own folder, the build folder holds them.
cat > "$bin_dir/cargo" <<'SCRIPT'
#!/bin/sh
set -eu
echo "$CARGO_TARGET_DIR" > "$TEST_OUTPUT/target"
echo "$CARGO_HOME" > "$TEST_OUTPUT/home"
mkdir -p "$CARGO_TARGET_DIR/release"
echo built > "$CARGO_TARGET_DIR/release/adventure-mods"
SCRIPT
expect_target() {
    build
    test "$(cat "$output_dir/target")" = "$1"
    test "$(cat "$output_dir/home")" = "$1/cargo-home"
    test "$(cat "$output_dir/binary")" = built
}
cache_dir="$tmp_dir/cache"
(
    unset CARGO_HOME CCACHE_DIR
    expect_target "$build_dir/target"
    mkdir -p "$cache_dir"
    export CCACHE_DIR="$cache_dir"
    expect_target "$build_dir/target"
    mkdir -p "$cache_dir/cargo-target"
    expect_target "$cache_dir/cargo-target"
)
