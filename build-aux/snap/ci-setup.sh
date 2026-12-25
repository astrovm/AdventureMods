#!/bin/sh
# Install what the Snap build needs on a CI runner. snapcraft installs the same
# things one after the other, and each one mostly waits on the network, so get
# them at the same time. snapcraft then finds them in place, and still installs
# anything missing here.
set -eu

cd "$(dirname "$0")/../.."
sh build-aux/ci-apt-install.sh

logs="$(mktemp -d)"
{ sudo snap install snapcraft --classic; } >"$logs/snapcraft" 2>&1 &
snapcraft=$!
# The gnome extension's SDK, and the snaps the app gets its libraries from,
# which snapcraft installs to leave those libraries out. 1.7 GB in all.
{
    sudo snap install gnome-46-2404-sdk gnome-46-2404 mesa-2404 gtk-common-themes
} >"$logs/snaps" 2>&1 &
snaps=$!
# shellcheck disable=SC2046 # One package per word.
sh build-aux/ci-apt-install.sh $(yq '.parts[]["build-packages"][]' build-aux/snap/snapcraft.yaml) \
    >"$logs/packages" 2>&1 &
packages=$!
# snapcraft builds as root, so root gets the toolchain. Not in a pipe, which
# would hide a failed download.
installer="$(mktemp)"
{
    curl --proto "=https" --tlsv1.2 -sSf -o "$installer" https://sh.rustup.rs &&
        sudo sh "$installer" -y --quiet --profile minimal
} >"$logs/rust" 2>&1 &
rust=$!

status=0
wait "$snapcraft" || status=$?
wait "$snaps" || status=$?
wait "$packages" || status=$?
wait "$rust" || status=$?
tail -n 5 "$logs"/*
exit "$status"
