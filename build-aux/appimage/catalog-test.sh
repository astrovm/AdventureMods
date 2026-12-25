#!/usr/bin/env bash
# Run the AppImage catalog's own test on a local AppImage: code/worker.sh from
# AppImage/appimage.github.io, set up as its .github/workflows/test.yml does.
# It runs the app in firejail, which loop-mounts the AppImage as root, so it
# needs a real host with sudo, such as a GitHub ubuntu-22.04 runner (the
# catalog uses one). A rootless container is not enough; for a quick local
# check, use test-window.sh.
#
# It also changes the host as root, as the catalog's runner does: it installs
# packages and copies firejail into /lib, /usr and /etc. So it runs only on
# GitHub Actions, or with ALLOW_HOST_CHANGES=1 on a throwaway machine.
#
# Usage: catalog-test.sh <AppImage> <catalog entry name>
#        catalog-test.sh --prepare
# --prepare only downloads and installs what the test needs, into $CATALOG_WORK,
# so that CI can do it while the AppImage builds. A later run with the same
# CATALOG_WORK uses it. Without CATALOG_WORK, one run does everything.
# It writes log.txt, findings.txt and the screenshot to $CATALOG_RESULT
# (default: appimage-catalog-result). It fails when the catalog test fails,
# makes no screenshot, or finds a warning or error that is not in $known.
set -euo pipefail

# The catalog changes its test often. Update this commit on purpose.
CATALOG_COMMIT="ba37bcf481d0e8429b4a5ef67d095c279dac7aa2"

# The findings this app is known to have. Any other warning or error fails,
# so that a fixed warning, such as the icon format, cannot come back.
# - No appdata file present: the catalog looks only for *appdata.xml, and its
#   old appstreamcli fails on the current file under that name.
# - The window is mostly dark: the app's blue design. The catalog ignores it
#   for its screenshot-ok label.
known='^WARNING: (No appdata file present|The window is mostly dark)'

if [ "${1:-}" = --prepare ]; then
	if [ -z "${CATALOG_WORK:-}" ]; then
		echo "Set CATALOG_WORK to the folder to prepare." >&2
		exit 2
	fi
elif [ ! -f "${1:-}" ] || [ -z "${2:-}" ]; then
	echo "Usage: $0 <AppImage> <catalog entry name> | --prepare" >&2
	exit 2
fi
if [ "${GITHUB_ACTIONS:-}" != true ] && [ "${ALLOW_HOST_CHANGES:-}" != 1 ]; then
	echo "This test changes the host as root. Run it on GitHub Actions, or set ALLOW_HOST_CHANGES=1 on a throwaway machine." >&2
	exit 2
fi
script_dir="$(cd "$(dirname "$0")" && pwd)"

# Downloads fail now and then, and the catalog's own do so without a message.
retry() {
	local delay
	for delay in 2 5 15 30 0; do
		"$@" >/dev/null && return
		echo "Failed (exit $?): $*" >&2
		sleep "$delay"
	done
	return 1
}

# The catalog's script skips every file that is there, even one that a failed
# download cut short, so each try starts without any. -x shows which one failed.
fetch_deps() {
	rm -rf deps && bash -x code/fetch-deps.sh
}

# Everything the test needs before it has an AppImage. $1 is the work folder.
prepare() {
	rm -rf "$1/catalog"
	mkdir -p "$1/catalog"
	local work
	work="$(readlink -f "$1")"
	cd "$work/catalog"
	# Only the test's own files: the rest of the catalog is thousands of
	# entries and screenshots, and takes half a minute to download.
	git init -q
	git sparse-checkout set --no-cone /code/ /.github/
	git remote add origin https://github.com/AppImage/appimage.github.io
	retry git fetch -q --depth 1 --filter=blob:none origin "$CATALOG_COMMIT"
	retry git checkout -q FETCH_HEAD
	mkdir -p data database apps

	echo "==> Installing the catalog's test packages"
	packages="$(sed -n 's/^ *packages: *//p' .github/workflows/test.yml)"
	if [ -z "$packages" ]; then
		echo "Found no package list in the catalog's test.yml" >&2
		exit 1
	fi
	# shellcheck disable=SC2086 # The list is space-separated.
	sh "$script_dir/../ci-apt-install.sh" $packages >/dev/null
	# worker.sh converts the desktop file with dv (dupervisor), as the catalog
	# workflow installs it. It skips asar, which only Electron apps need.
	retry sudo gem install dupervisor -v 1.0.5
	retry fetch_deps
	cp -a deps/. .
	# The catalog workflow stops when this fails, so this test stops too.
	sudo bash code/prep-dummy-soundcard.sh >/dev/null
	touch "$work/ready"
}

if [ "$1" = --prepare ]; then
	prepare "$CATALOG_WORK"
	exit 0
fi

appimage="$(readlink -f "$1")"
name="$2"
result="$(readlink -f "${CATALOG_RESULT:-appimage-catalog-result}")"
work="$(readlink -m "${CATALOG_WORK:-$(mktemp -d)}")"
serve="$work/serve"
catalog="$work/catalog"

pids=()
cleanup() {
	if [ "${#pids[@]}" -gt 0 ]; then
		kill "${pids[@]}" 2>/dev/null || true
	fi
	# worker.sh extracts firejail into the work folder as root.
	sudo rm -rf "$work"
}
trap cleanup EXIT

if [ ! -e "$work/ready" ]; then
	prepare "$work"
fi
rm -rf "$result"
mkdir -p "$result" "$serve"
cd "$catalog"

# The catalog downloads the AppImage from the link in data/<name>. Serve this
# one under its own file name, so that the name checks see the real name.
cp "$appimage" "$serve/"
# GitHub runners have Node.js.
node -e '
const http = require("http"), fs = require("fs"), path = require("path");
const dir = process.argv[1];
http.createServer((request, response) => {
    const file = path.join(dir, path.basename(decodeURIComponent(request.url.split("?")[0])));
    fs.stat(file, (error, stat) => {
        if (error || !stat.isFile()) { response.writeHead(404); return response.end(); }
        response.writeHead(200, { "Content-Length": stat.size });
        if (request.method === "HEAD") return response.end();
        fs.createReadStream(file).pipe(response);
    });
}).listen(8765, "127.0.0.1");
' "$serve" &
pids+=($!)
url="http://127.0.0.1:8765/$(basename "$appimage")"
for _ in $(seq 20); do
	curl -fsI "$url" >/dev/null 2>&1 && break
	sleep 0.5
done
echo "$url" >"data/$name"

mkdir -p "$HOME/.icewm"
cat >"$HOME/.icewm/preferences" <<'EOF'
ShowTaskBar = 0
TaskBarAutoHide = 1
TaskBarShowWorkspaces = 0
TaskBarShowAllWindows = 0
TaskBarShowClock = 0
TaskBarShowMailboxStatus = 0
TaskBarShowCPUStatus = 0
TaskBarShowWindowListMenu = 0
EOF
Xvfb :99 -screen 0 800x600x24 >/dev/null 2>&1 &
pids+=($!)
export DISPLAY=:99 IS_PULLREQUEST=true STRICT=true

echo "==> Running the catalog test"
set +e
timeout --kill-after=30 600 bash -e code/worker.sh "$catalog/data/$name" >log.txt 2>&1
status=$?
set -e
cp log.txt "$result/"
cp "database/$name/screenshot.png" "$result/" 2>/dev/null || true
cp failure-screens/*.png "$result/" 2>/dev/null || true
grep -hE '^(ERROR|WARNING|NOTE): ' log.txt | sort -u >"$result/findings.txt" || true
bash code/diagnose.sh log.txt >"$result/hints.md" 2>/dev/null || true

echo "==> Findings"
cat "$result/findings.txt"
if [ "$status" -ne 0 ]; then
	echo "The catalog test failed (exit $status). See $result/log.txt." >&2
	tail -n 40 log.txt >&2
	exit 1
fi
if [ ! -f "$result/screenshot.png" ]; then
	echo "The catalog test made no screenshot." >&2
	exit 1
fi
unknown="$(grep -E '^(WARNING|ERROR): ' "$result/findings.txt" | grep -Ev "$known" || true)"
if [ -n "$unknown" ]; then
	echo "The catalog test found new warnings or errors:" >&2
	echo "$unknown" >&2
	exit 1
fi
echo "The catalog test passed."
