#!/usr/bin/env bash
# Builds the two macOS programs of a release, on a Mac: scripts/build-macos.sh <folder>.
# It leaves in <folder> osc-bridge-macos-arm64, osc-bridge-macos-x86_64, `commit`, `version` and
# `SHA256SUMS` (the two programs), which scripts/release.sh reads through OSC_BRIDGE_MACOS_BINARIES.
# The tree must be clean. Each program is checked by `lipo -archs`, and started when this machine can
# execute it. SHA256SUMS is written last and the former files are removed first: after any failure,
# release.sh refuses the folder. CARGO_TARGET_DIR is honoured. macOS 11 has neither `timeout` nor
# `sha256sum`: perl's alarm and `shasum` stand for them.
set -euo pipefail

die() { echo "build-macos: $*" >&2; exit 1; }

[ $# -eq 1 ] && [ -n "$1" ] || die "usage: build-macos.sh <folder>"
out=$1
[[ "$out" == /* ]] || out="$PWD/$out"
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
cd "$root"
tdir=${CARGO_TARGET_DIR:-$root/target}
export CARGO_TARGET_DIR=$tdir
export MACOSX_DEPLOYMENT_TARGET=11.0

assets=(osc-bridge-macos-arm64 osc-bridge-macos-x86_64)
rm -f "$out/SHA256SUMS" "$out/commit" "$out/version" "$out/${assets[0]}" "$out/${assets[1]}"

system=$(uname -s) || die "uname failed; nothing built"
[ "$system" = "Darwin" ] || die "this script runs on macOS only, not on $system; nothing built"
changes=$(git status --porcelain --untracked-files=all) || die "git status failed; nothing built"
[ -z "$changes" ] || die "the tree has uncommitted or untracked files; nothing built:
$changes"
commit=$(git rev-parse HEAD) || die "no commit to build; nothing built"
version=$(python3 -I -c 'import json; print(json.load(open("npm/package.json"))["version"])') \
  || die "npm/package.json cannot be read; nothing built"

stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT

for triple in aarch64-apple-darwin x86_64-apple-darwin; do
  case "$triple" in aarch64-*) arch=arm64 ;; *) arch=x86_64 ;; esac
  cargo build --release --target "$triple" -p osc-bridge || die "the $arch build failed"
  cp "$tdir/$triple/release/osc-bridge" "$stage/osc-bridge-macos-$arch"
done

# Runs a command with a time limit of 120 seconds.
limited() { perl -e 'alarm 120; exec @ARGV or exit 127' "$@"; }

host=$(uname -m) || die "uname failed"
init='{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"release-check","version":"0"}}}'
for arch in arm64 x86_64; do
  bin="$stage/osc-bridge-macos-$arch"
  got=$(lipo -archs "$bin") || die "lipo cannot read the $arch program"
  [ "$got" = "$arch" ] || die "osc-bridge-macos-$arch holds the architecture $got, not $arch"
  if [ "$arch" != "$host" ] && ! arch "-$arch" /usr/bin/true >/dev/null 2>&1; then
    echo "build-macos: the $arch program was not launched: this $host machine cannot execute it (only its architecture was checked)"
    continue
  fi
  answer=$(limited "$bin" --version </dev/null 2>/dev/null) || die "the $arch program does not start (--version failed)"
  case "$answer" in *osc-bridge*) ;; *) die "the $arch program does not answer the version request" ;; esac
  answer=$(printf '%s\n' "$init" | limited "$bin" mcp --offline 2>/dev/null) || die "the $arch program does not run an MCP session"
  case "$answer" in *'"result"'*serverInfo*) ;; *) die "the $arch program does not answer the MCP initialize" ;; esac
done

mkdir -p "$out"
for a in "${assets[@]}"; do cp "$stage/$a" "$out/$a"; done
printf '%s\n' "$commit" > "$out/commit"
printf '%s\n' "$version" > "$out/version"
(cd "$stage" && shasum -a 256 "${assets[@]}") > "$out/SHA256SUMS"
echo "build-macos: $version ($commit) is in $out"
