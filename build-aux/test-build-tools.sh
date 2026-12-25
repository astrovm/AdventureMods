#!/usr/bin/env bash
# Checks how build-tools.sh keeps and reuses the tools, with fake downloads
# and compilers, so nothing is built and no network is involved.
set -euo pipefail
script_dir="$(cd "$(dirname "$0")" && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
fail() { echo "FAIL $*" >&2; exit 1; }

mkdir -p "$work/bin"
cat >"$work/bin/curl" <<'SCRIPT'
#!/bin/sh
while [ "$1" != -o ]; do shift; done
echo fake >"$2"
SCRIPT
cat >"$work/bin/tar" <<'SCRIPT'
#!/bin/sh
while [ "$1" != -C ]; do shift; done
mkdir -p "$2/CPP/7zip/Bundles/Alone2/b/g"
SCRIPT
cat >"$work/bin/sha256sum" <<SCRIPT
#!/bin/sh
# Read the list like the real one: a closed pipe would fail the caller.
[ "\${1:-}" = -c ] && exec cat >/dev/null
exec $(command -v sha256sum) "\$@"
SCRIPT
cat >"$work/bin/make" <<'SCRIPT'
#!/bin/sh
echo "$2" >>"$CALLS"
case "$2" in
*/Alone2) echo "7zz $BUILD" >"$2/b/g/7zz" ;;
*) echo "hpatchz $BUILD" >"$2/hpatchz" ;;
esac
SCRIPT
cat >"$work/bin/gcc" <<'SCRIPT'
#!/bin/sh
echo "gcc ${GCC_VERSION:-1}"
SCRIPT
cat >"$work/bin/uname" <<'SCRIPT'
#!/bin/sh
echo "${MACHINE:-x86_64}"
SCRIPT
chmod +x "$work/bin"/*
cp "$script_dir/build-tools.sh" "$work/build-tools.sh"

# build NAME [VAR=value...]: run a build called NAME into a new folder.
build() {
	local name=$1
	shift
	: >"$work/calls"
	rm -rf "$work/dest"
	env -u CCACHE_DIR PATH="$work/bin:$PATH" CALLS="$work/calls" BUILD="$name" "$@" \
		bash "$work/build-tools.sh" "$work/dest" >"$work/output" || fail "build $name failed"
}
expect() {
	[ "$(cat "$work/dest/7zz")" = "7zz $1" ] || fail "7zz is not from build $1"
	[ "$(cat "$work/dest/hpatchz")" = "hpatchz $1" ] || fail "hpatchz is not from build $1"
	[ -x "$work/dest/7zz" ] && [ -x "$work/dest/hpatchz" ] || fail 'a tool is not executable'
}
cache="$work/cache"

# Without a cache folder, every run builds.
build one
expect one
build two CCACHE_DIR="$cache"
expect two
[ ! -e "$cache" ] || fail 'made a cache nobody asked for'

# With one, the second run reuses the tools and builds nothing.
mkdir -p "$cache/tools"
build three CCACHE_DIR="$cache"
expect three
build four CCACHE_DIR="$cache"
expect three
[ ! -s "$work/calls" ] || fail 'built tools it already had'

# Another compiler or machine, a changed script or a missing tool builds again.
build five CCACHE_DIR="$cache" GCC_VERSION=2
expect five
build arm CCACHE_DIR="$cache" MACHINE=aarch64
expect arm
echo '# changed' >>"$work/build-tools.sh"
build six CCACHE_DIR="$cache"
expect six
for tool in 7zz hpatchz; do
	rm "$cache"/tools/*/"$tool"
	build "without-$tool" CCACHE_DIR="$cache"
	expect "without-$tool"
done
echo 'PASS build tools'
