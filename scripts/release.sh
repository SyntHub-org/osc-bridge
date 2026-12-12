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

# The Windows binary is started before anything leaves: under Wine, it answers the version request and
# a minimal MCP session (initialize, offline). A binary that does not start blocks the release.
exe="$tdir/$windows/release/osc-bridge.exe"
export WINEDEBUG=${WINEDEBUG:--all}
out=$(wine "$exe" --version </dev/null 2>/dev/null) || die "the Windows binary does not start under Wine (--version failed); nothing deposited"
case "$out" in *osc-bridge*) ;; *) die "the Windows binary does not answer the version request under Wine; nothing deposited" ;; esac
init='{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"release-check","version":"0"}}}'
out=$(printf '%s\n' "$init" | timeout 120 wine "$exe" mcp --offline 2>/dev/null) || die "the Windows binary does not run an MCP session under Wine; nothing deposited"
case "$out" in *'"result"'*serverInfo*) ;; *) die "the Windows binary does not answer the MCP initialize under Wine; nothing deposited" ;; esac

bash "$root/.github/workflows/deposit-release.sh" "$version" "$bins"
