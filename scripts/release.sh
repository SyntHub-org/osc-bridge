#!/usr/bin/env bash
# Builds the release and deposits it: scripts/release.sh <version>.
# Two binaries: Linux x86_64 (gnu) and Windows x86_64 (gnu, cross-built). Any failed build stops the
# script before anything is deposited. The deposit target and keys come from the environment
# (see .github/workflows/deposit-release.sh). CARGO_TARGET_DIR is honoured.
set -euo pipefail

die() { echo "release: $*" >&2; exit 1; }

[ $# -eq 1 ] || die "usage: release.sh <version>"
version=$1
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
cd "$root"
tdir=${CARGO_TARGET_DIR:-$root/target}
export CARGO_TARGET_DIR=$tdir

linux=x86_64-unknown-linux-gnu
windows=x86_64-pc-windows-gnu

bins=$(mktemp -d)
trap 'rm -rf "$bins"' EXIT

cargo build --release --target "$linux" -p osc-bridge || die "the Linux build failed; nothing deposited"
cargo build --release --target "$windows" -p osc-bridge || die "the Windows build failed; nothing deposited"
cp "$tdir/$linux/release/osc-bridge" "$bins/osc-bridge-linux-x86_64"
cp "$tdir/$windows/release/osc-bridge.exe" "$bins/osc-bridge-windows-x86_64.exe"

bash "$root/.github/workflows/deposit-release.sh" "$version" "$bins"
