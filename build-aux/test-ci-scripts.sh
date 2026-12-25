#!/usr/bin/env bash
# Checks how CI prepares the Snap build, the AppImage container and the
# AppImage catalog test, with fake commands, so nothing is installed and no
# network or container is involved.
set -euo pipefail
script_dir="$(cd "$(dirname "$0")" && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
fail() { echo "FAIL $*" >&2; exit 1; }

bin="$work/bin"
inner_bin="$work/inner-bin"
mkdir -p "$bin" "$inner_bin" "$work/home" "$work/tmp"
# fake NAME [FOLDER]: read a fake command from standard input.
fake() {
	local file="${2:-$bin}/$1"
	{ echo '#!/bin/bash'; cat; } >"$file"
	chmod +x "$file"
}

# sudo only writes down what it was asked, and fails when that matches $FAIL.
# With $MEET, the first four installs wait for each other, which only works
# when they run at the same time.
fake sudo <<'SCRIPT'
echo "sudo $*" >>"$CALLS"
case "$*" in tee\ *) cat >/dev/null ;; esac
# shellcheck disable=SC2053 # $FAIL is a pattern.
if [[ -n "${FAIL:-}" && "$*" == $FAIL ]]; then exit 7; fi
case "$*" in sh\ *--profile*) [ -s "$2" ] || exit 9 ;; esac
case "$*" in
rm\ *) exec "$@" ;;
snap\ install* | *apt-get\ install* | sh\ *--profile*)
	if [ -n "${MEET:-}" ]; then
		touch "$MEET/$$"
		for _ in {1..100}; do
			[ "$(find "$MEET" -type f | wc -l)" -ge 4 ] && exit 0
			/bin/sleep 0.05
		done
		exit 8
	fi
	;;
esac
SCRIPT
fake curl <<'SCRIPT'
# shellcheck disable=SC2053 # $FAIL is a pattern.
if [[ -n "${FAIL:-}" && "curl $*" == $FAIL ]]; then exit 7; fi
while [ "$#" -gt 1 ]; do
	[ "$1" != -o ] || echo installer >"$2"
	shift
done
SCRIPT
for name in node Xvfb; do fake "$name" <<<'exec /bin/sleep 60'; done
fake sleep <<'SCRIPT'
echo "sleep $*" >>"$CALLS"
SCRIPT
for engine in docker podman; do
	fake "$engine" <<'SCRIPT'
echo "${0##*/}" >"$CALLS.engine"
printf '%s\n' "$@" >"$CALLS"
printf %s "${!#}" >"$CALLS.inner"
SCRIPT
done
# A checkout brings the catalog's own scripts.
fake git <<'SCRIPT'
echo "git $*" >>"$CALLS"
# shellcheck disable=SC2053 # $FAIL is a pattern.
if [[ -n "${FAIL:-}" && "git $*" == $FAIL ]]; then exit 7; fi
if [ "$1" = remote ]; then
	[ ! -e remote ] || exit 3
	touch remote
fi
[ "$1" = checkout ] || exit 0
mkdir -p code .github/workflows
echo "        packages: ${PACKAGES-xvfb icewm}" >.github/workflows/test.yml
cat >code/fetch-deps.sh <<'DEPS'
# Like the real one, it skips a file that is there, and fails $BUSY times
# without a message, leaving half a file.
echo fetch-deps >>"$CALLS"
mkdir -p deps
[ ! -s deps/tool ] || exit 0
echo depend >deps/tool
[ "$(grep -c fetch-deps "$CALLS")" -gt "${BUSY:-0}" ] || exit 8
echo dependency >deps/tool
DEPS
echo 'n=$(basename "$1"); mkdir -p "database/$n"; cat tool >"database/$n/screenshot.png"; echo "WARNING: No appdata file present"' >code/worker.sh
echo 'echo hint' >code/diagnose.sh
SCRIPT

# run STATUS SCRIPT [ARG...]: run a script with the fakes and expect STATUS.
# Its settings come from the variables set in front of it.
calls="$work/calls"
run() {
	local expected=$1 status=0
	shift
	: >"$calls"
	rm -f "$calls.engine" "$calls.inner"
	PATH="$bin:$PATH" CALLS="$calls" HOME="$work/home" TMPDIR="$work/tmp" \
		"$@" >"$work/output" 2>&1 || status=$?
	[ "$status" -eq "$expected" ] || {
		cat "$work/output" >&2
		fail "expected exit $expected, not $status: $*"
	}
}
called() { grep -Fq -- "$1" "$calls" || fail "did not call: $1"; }
not_called() { ! grep -Fq -- "$1" "$calls" || fail "called: $1"; }
unset CONTAINER_ENGINE BUILD_CACHE CCACHE_DIR CATALOG_WORK CATALOG_RESULT GITHUB_ACTIONS ALLOW_HOST_CHANGES

# The Snap's tools install at the same time, and any failure stops the build.
setup="$script_dir/snap/ci-setup.sh"
mkdir "$work/meet"
MEET="$work/meet" run 0 sh "$setup"
called 'sudo snap install snapcraft --classic'
called 'sudo snap install gnome-46-2404-sdk gnome-46-2404 mesa-2404 gtk-common-themes'
grep -Eq '^sudo sh /[^ ]+ -y --quiet --profile minimal$' "$calls" || fail 'did not install Rust'
packages="$(grep -F 'apt-get install' "$calls")"
for package in build-essential xz-utils libudev-dev appstream; do
	[[ " $packages " == *" $package "* ]] || fail "did not install $package"
done
for failure in 'snap install snapcraft*' 'snap install gnome*' '*apt-get install*' 'sh *--profile*' 'curl*sh.rustup.rs'; do
	FAIL="$failure" run 7 sh "$setup"
done

# The AppImage container gets the build cache only when there is one.
container="$script_dir/appimage/build-container.sh"
run 0 bash "$container"
[ "$(cat "$calls.engine")" = podman ] || fail 'Podman is not the default engine'
not_called build-cache
BUILD_CACHE="$work/cache" CONTAINER_ENGINE=docker run 0 bash "$container"
[ "$(cat "$calls.engine")" = docker ] || fail 'the build ignored CONTAINER_ENGINE'
called "$work/cache:/build-cache"
called 'CCACHE_DIR=/build-cache'

# Inside it, the output and the cache go to the owner of the checkout.
cp "$calls.inner" "$work/inner"
for name in apt-get pip3 bash chown; do
	fake "$name" "$inner_bin" <<'SCRIPT'
echo "${0##*/} $*" >>"$CALLS"
SCRIPT
done
fake stat "$inner_bin" <<<'echo 12:34'
bin="$inner_bin:$bin" run 0 "$BASH" -c "$(cat "$work/inner")"
called 'bash build-aux/appimage/build-appimage.sh'
[ "$(grep ^chown "$calls")" = 'chown -R 12:34 /src/appimage-build' ] || fail 'wrong owner without a cache'
CCACHE_DIR=/build-cache bin="$inner_bin:$bin" run 0 "$BASH" -c "$(cat "$work/inner")"
called 'chown -R 12:34 /src/appimage-build'
called 'chown -R 12:34 /build-cache'

touch "$work/App.AppImage"
run 0 bash "$script_dir/appimage/test-window.sh" "$work/App.AppImage"
[ "$(cat "$calls.engine")" = podman ] || fail 'Podman is not the default window test engine'
CONTAINER_ENGINE=docker run 0 bash "$script_dir/appimage/test-window.sh" "$work/App.AppImage"
[ "$(cat "$calls.engine")" = docker ] || fail 'the window test ignored CONTAINER_ENGINE'

# The catalog test refuses wrong arguments and machines that are not disposable.
catalog="$script_dir/appimage/catalog-test.sh"
prepared="$work/prepared"
export CATALOG_RESULT="$work/result"
GITHUB_ACTIONS=true run 2 bash "$catalog"
GITHUB_ACTIONS=true run 2 bash "$catalog" "$work/App.AppImage"
GITHUB_ACTIONS=true run 2 bash "$catalog" "$work/missing.AppImage" App
GITHUB_ACTIONS=true run 2 bash "$catalog" --prepare
CATALOG_WORK="$prepared" run 2 bash "$catalog" --prepare
CATALOG_WORK="$prepared" run 2 bash "$catalog" "$work/App.AppImage" App
[ ! -e "$prepared" ] && [ ! -s "$calls" ] || fail 'changed a machine that is not disposable'
export GITHUB_ACTIONS=true
rm -rf "$work/tmp"/*

passed() {
	[ "$(cat "$work/result/screenshot.png")" = dependency ] || fail 'the test ran without its dependencies'
	[ "$(cat "$work/result/findings.txt")" = 'WARNING: No appdata file present' ] || fail 'wrong findings'
	[ ! -e "$prepared" ] && [ -z "$(ls "$work/tmp")" ] || fail 'left its work folder behind'
	rm -r "$work/result"
}
# On its own, one run downloads everything and cleans up.
run 0 bash "$catalog" "$work/App.AppImage" App
called 'git fetch'
passed
# With --prepare, the download comes first and the test does not repeat it.
CATALOG_WORK="$prepared" run 0 bash "$catalog" --prepare
called 'git fetch'
called 'apt-get install -y -q --no-install-recommends xvfb icewm'
called 'gem install dupervisor'
called 'bash code/prep-dummy-soundcard.sh'
[ ! -e "$work/result" ] || fail 'the preparation ran the test'
CATALOG_WORK="$prepared" run 0 bash "$catalog" "$work/App.AppImage" App
not_called git
not_called apt-get
passed
# Without the preparation, the same folder still works.
CATALOG_WORK="$prepared" run 0 bash "$catalog" "$work/App.AppImage" App
called 'git fetch'
passed
# A busy server gets five tries, and each failure is reported.
BUSY=4 CATALOG_WORK="$prepared" run 0 bash "$catalog" --prepare
[ "$(grep -c '^Failed (exit 8): fetch_deps' "$work/output")" = 4 ] || fail 'did not report every failure'
[ "$(cat "$prepared/catalog/tool")" = dependency ] || fail 'kept half a download'
rm -r "$prepared"
BUSY=5 CATALOG_WORK="$prepared" run 1 bash "$catalog" --prepare
[ "$(grep ^sleep "$calls" | tr '\n' ' ')" = 'sleep 2 sleep 5 sleep 15 sleep 30 sleep 0 ' ] || fail 'wrong pauses between tries'
[ ! -e "$prepared/ready" ] || fail 'ready without the downloads'
# The next one starts over in the same folder.
CATALOG_WORK="$prepared" run 0 bash "$catalog" --prepare
rm -r "$prepared"
# A preparation that fails is not used.
while read -r status tries failure; do
	FAIL="$failure" CATALOG_WORK="$prepared" run "$status" bash "$catalog" --prepare
	[ "$(grep -c "$tries" "$calls")" = 5 ] || [ "$tries" = - ] || fail "not five tries: $failure"
	[ ! -e "$prepared/ready" ] || fail "ready in spite of a failure: $failure"
	rm -r "$prepared"
done <<'FAILURES'
1 git.fetch git fetch*
1 git.checkout git checkout*
1 gem.install gem install*
7 - *apt-get install*
7 - bash code/prep-dummy-soundcard.sh
FAILURES
PACKAGES='' CATALOG_WORK="$prepared" run 1 bash "$catalog" --prepare
[ ! -e "$prepared/ready" ] || fail 'ready without a package list'
echo 'PASS CI scripts'
