#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
PROJECT_DIR="$(cd "$SCRIPT_DIR/../.." && pwd)"

cd "$PROJECT_DIR"

# An AppImage uses the host's glibc, so it only starts where that glibc is at
# least as new as the build system's. Ubuntu 22.04 is the oldest Ubuntu LTS in
# standard support, and the AppImage catalog tests on it. Its glibc 2.35 sets
# the minimum. CI builds it the same way.
engine="${CONTAINER_ENGINE:-$(command -v podman || command -v docker)}"

# CI hands in a folder that keeps compiled crates and tools between runs.
cache_args=()
if [ -n "${BUILD_CACHE:-}" ]; then
	cache_args=(-v "$BUILD_CACHE:/build-cache" -e CCACHE_DIR=/build-cache)
fi

"$engine" run --rm \
	"${cache_args[@]}" \
	-e DEBIAN_FRONTEND=noninteractive \
	-v "$PROJECT_DIR:/src" \
	-w /src \
	docker.io/library/ubuntu:22.04 \
	bash -c '
		set -euo pipefail
		apt-get update -qq
		apt-get install -y -qq \
			build-essential pkg-config ninja-build python3-pip gettext \
			libudev-dev desktop-file-utils appstream \
			libxkbcommon-x11-0 libxcursor1 libxi6 librsvg2-bin \
			wget unzip file libfuse2 curl git sudo zsync
		pip3 install --quiet --no-cache-dir -r build-aux/appimage/requirements.txt
		curl --proto "=https" --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --quiet --profile minimal
		export PATH="$HOME/.cargo/bin:$PATH"
		bash build-aux/appimage/build-appimage.sh
		# Hand the output to whoever owns the checkout. Under rootless podman
		# that is the container root, which already maps to the host user.
		owner="$(stat -c %u:%g /src)"
		chown -R "$owner" /src/appimage-build
		if [ -n "${CCACHE_DIR:-}" ]; then
			chown -R "$owner" "$CCACHE_DIR"
		fi
	'
