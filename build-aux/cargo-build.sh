#!/bin/sh
# Meson↔Cargo integration script

export MESON_BUILD_ROOT="$1"
export MESON_SOURCE_ROOT="$2"
export CARGO_TARGET_DIR="$MESON_BUILD_ROOT"/target
export OUTPUT="$3"
export BUILDTYPE="$4"
export APP_BIN="$5"

# CI can keep compiled crates between runs in $CCACHE_DIR/cargo-target. Inside
# a Flatpak build, CCACHE_DIR is the folder flatpak-builder --ccache keeps.
# Without that folder, the build starts clean.
if [ -n "${CCACHE_DIR:-}" ] && [ -d "$CCACHE_DIR/cargo-target" ]; then
    export CARGO_TARGET_DIR="$CCACHE_DIR/cargo-target"
fi

# If CARGO_HOME is not already set (e.g. by Flatpak), use a local one
if [ -z "${CARGO_HOME:-}" ]; then
    export CARGO_HOME="$CARGO_TARGET_DIR"/cargo-home
fi

# Copy Meson-generated config.rs so Cargo uses the correct build-time constants.
# Only when it changed: meson install runs this again, and a newer timestamp
# would make Cargo rebuild the app.
if [ -f "$MESON_BUILD_ROOT/src/config.rs" ] &&
    ! cmp -s "$MESON_BUILD_ROOT/src/config.rs" "$MESON_SOURCE_ROOT/src/config.rs"; then
    cp "$MESON_BUILD_ROOT/src/config.rs" "$MESON_SOURCE_ROOT/src/config.rs"
fi

# Only an explicit debug build skips optimizations. flatpak-builder asks for
# other build types (such as plain), and those ship to users.
if [ "$BUILDTYPE" = "debug" ]; then
    echo "DEBUG MODE"
    cargo build --locked --manifest-path "$MESON_SOURCE_ROOT"/Cargo.toml && \
        cp "$CARGO_TARGET_DIR"/debug/"$APP_BIN" "$OUTPUT"
else
    echo "RELEASE MODE"
    cargo build --locked --manifest-path "$MESON_SOURCE_ROOT"/Cargo.toml --release && \
        cp "$CARGO_TARGET_DIR"/release/"$APP_BIN" "$OUTPUT"
fi
