#!/usr/bin/env bash
# Builds the release and deposits it: scripts/release.sh <version>.
# Four programs: Linux x86_64 (gnu) and Windows x86_64 (gnu, cross-built), built here, and the two
# macOS ones, built before on a Mac by scripts/build-macos.sh, whose folder OSC_BRIDGE_MACOS_BINARIES
# names; it must come from the same commit and version. Any failed check or build stops the script
# before anything is deposited. The deposit target and keys come from the environment
# (see .github/workflows/deposit-release.sh). CARGO_TARGET_DIR is honoured.
# The version must be that of npm/package.json and of its mirrors, and the tree clean. After the
# deposit, the tag v<version> goes on the built commit to the repository OSC_BRIDGE_RELEASE_REMOTE
# names, which publishes the npm package (.gitlab-ci.yml).
set -euo pipefail

die() { echo "release: $*" >&2; exit 1; }

[ $# -eq 1 ] || die "usage: release.sh <version>"
version=$1
macos=${OSC_BRIDGE_MACOS_BINARIES:-}
[ -z "$macos" ] || [[ "$macos" == /* ]] || macos="$PWD/$macos"
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
cd "$root"
tdir=${CARGO_TARGET_DIR:-$root/target}
export CARGO_TARGET_DIR=$tdir

linux=x86_64-unknown-linux-gnu
windows=x86_64-pc-windows-gnu

npm_version=$(python3 -I -c 'import json; print(json.load(open("npm/package.json"))["version"])') \
  || die "npm/package.json cannot be read; nothing built"
[ "$version" = "$npm_version" ] || die "version $version is not $npm_version, the version of npm/package.json; nothing built"
python3 scripts/sync_version.py --check || die "the version mirrors differ; nothing built"
changes=$(git status --porcelain --untracked-files=all) || die "git status failed; nothing built"
[ -z "$changes" ] || die "the tree has uncommitted or untracked files; nothing built:
$changes"
commit=$(git rev-parse HEAD) || die "no commit to build; nothing built"

bins=$(mktemp -d)
trap 'rm -rf "$bins"' EXIT

# The macOS programs are copied first and checked as copies: what is verified is what is deposited.
[ -n "$macos" ] || die "OSC_BRIDGE_MACOS_BINARIES is not set: give the folder scripts/build-macos.sh left; nothing built"
for f in osc-bridge-macos-arm64 osc-bridge-macos-x86_64 commit version SHA256SUMS; do
  [ -f "$macos/$f" ] || die "$f is missing from $macos; nothing built"
  cp "$macos/$f" "$bins/$f"
done
[ "$(cat "$bins/commit")" = "$commit" ] || die "the macOS programs come from another commit than $commit; nothing built"
[ "$(cat "$bins/version")" = "$version" ] || die "the macOS programs are of another version than $version; nothing built"
for f in osc-bridge-macos-arm64 osc-bridge-macos-x86_64; do
  listed=$(awk -v a="$f" '$2 == a || $2 == "*" a { print $1 }' "$bins/SHA256SUMS")
  [ -n "$listed" ] || die "the SHA256SUMS of $macos does not list $f; nothing built"
  actual=$(sha256sum < "$bins/$f") || die "sha256sum failed; nothing built"
  [ "$listed" = "${actual%% *}" ] || die "$f does not have the sum the SHA256SUMS of $macos lists; nothing built"
done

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

refspec="$commit:refs/tags/v$version"
remote=${OSC_BRIDGE_RELEASE_REMOTE:-}
if [ -z "$remote" ]; then
  echo "release: OSC_BRIDGE_RELEASE_REMOTE is not set; no tag pushed, so npm is not published. To publish, run:"
  echo "  git push git@gitlab.com:Roomi-Fields/osc-bridge.git $refspec"
  exit 0
fi
if ! git push "$remote" "$refspec"; then
  echo "release: the push of v$version failed; the deposit is done. To push the tag again, run:" >&2
  printf '  git push %q %s\n' "$remote" "$refspec" >&2
  exit 1
fi
