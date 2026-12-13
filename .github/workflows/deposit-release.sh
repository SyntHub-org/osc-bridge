#!/usr/bin/env bash
# Deposits a release on the service's downloads: deposit-release.sh <version> <binaries folder>.
# The target comes from the environment, never from the repository:
#   OSC_BRIDGE_DEPOSIT_TARGET  a local folder, or a remote one (user@host:path) reached by rsync over IPv4
#   OSC_BRIDGE_DEPOSIT_KEY     the ssh key for a remote target
#   OSC_BRIDGE_DEPOSIT_KNOWN_HOSTS  the file of the server's known host keys (a remote target); the
#                              real host key lives on the release machine, never in the repository
# A remote target gets v<version>.tmp/ (the 4 binaries and SHA256SUMS), then an empty v<version>.pret
# last; the server checks and publishes. A local target gets v<version>/ in one move.
# File names are those npm/scripts/postinstall.js downloads.
set -euo pipefail

ASSETS=(osc-bridge-linux-x86_64 osc-bridge-windows-x86_64.exe osc-bridge-macos-arm64 osc-bridge-macos-x86_64)

die() { echo "deposit-release: $*" >&2; exit 1; }

[ $# -eq 2 ] || die "usage: deposit-release.sh <version> <binaries folder>"
version=$1
bins=$2
target=${OSC_BRIDGE_DEPOSIT_TARGET:-}
[ -n "$target" ] || die "OSC_BRIDGE_DEPOSIT_TARGET is not set; nothing deposited"
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+([-.+][0-9A-Za-z.-]+)?$ ]] || die "version \"$version\" is not X.Y.Z"
for a in "${ASSETS[@]}"; do
  [ -f "$bins/$a" ] || die "binary $a is missing from $bins; nothing deposited"
done

stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
mkdir "$stage/v$version.tmp"
for a in "${ASSETS[@]}"; do cp "$bins/$a" "$stage/v$version.tmp/$a"; done
(cd "$stage/v$version.tmp" && sha256sum "${ASSETS[@]}" > SHA256SUMS)

if [[ "$target" == /* || "$target" == .* || "$target" != *:* ]]; then
  [ -d "$target" ] || die "target folder $target does not exist"
  [ ! -e "$target/v$version" ] || die "$target/v$version already exists"
  mv "$stage/v$version.tmp" "$target/v$version.tmp"
  mv "$target/v$version.tmp" "$target/v$version"
else
  key=${OSC_BRIDGE_DEPOSIT_KEY:-}
  [ -n "$key" ] || die "OSC_BRIDGE_DEPOSIT_KEY is not set; nothing deposited"
  known=${OSC_BRIDGE_DEPOSIT_KNOWN_HOSTS:-}
  [ -n "$known" ] || die "OSC_BRIDGE_DEPOSIT_KNOWN_HOSTS is not set; nothing deposited"
  [ -f "$known" ] || die "known hosts file $known does not exist; nothing deposited"
  ssh_cmd="ssh -4 -i $key -o UserKnownHostsFile=$known -o StrictHostKeyChecking=yes"
  : > "$stage/v$version.pret"
  rsync -rt --chmod=Du=rwx,Fu=rw -e "$ssh_cmd" "$stage/v$version.tmp" "$target/"
  rsync -t --chmod=Fu=rw -e "$ssh_cmd" "$stage/v$version.pret" "$target/"
fi
echo "deposited v$version"
