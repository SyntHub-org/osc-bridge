#!/usr/bin/env bash
# Publishes the npm package of npm/ for a deposited release: scripts/publish-npm.sh v<version>.
# .gitlab-ci.yml runs it on a version tag; npm authenticates the job by its identity token (trusted
# publishing), so no npm token is read. The package is published only when the SHA256SUMS of that
# version lists the four programs; a version npm already holds is left as it is.
#   OSC_BRIDGE_DOWNLOAD_BASE            base address of the downloads, as npm/scripts/postinstall.js reads it
#   OSC_BRIDGE_PUBLISH_WAIT_SECONDS     how long to wait for a deposit not visible yet (900)
#   OSC_BRIDGE_PUBLISH_RETRY_SECONDS    pause between two looks (15)
set -euo pipefail

ASSETS=(osc-bridge-linux-x86_64 osc-bridge-windows-x86_64.exe osc-bridge-macos-arm64 osc-bridge-macos-x86_64)

die() { echo "publish-npm: $*" >&2; exit 1; }

[ $# -eq 1 ] || die "usage: publish-npm.sh v<version>"
tag=$1
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
cd "$root"
name=$(node -p 'require("./npm/package.json").name')
version=$(node -p 'require("./npm/package.json").version')
[ "$tag" = "v$version" ] || die "tag $tag is not v$version, the version of npm/package.json; nothing published"

base=${OSC_BRIDGE_DOWNLOAD_BASE:-https://synthub.org/downloads/osc-bridge}
url="${base%/}/v$version/SHA256SUMS"
wait=${OSC_BRIDGE_PUBLISH_WAIT_SECONDS:-900}
retry=${OSC_BRIDGE_PUBLISH_RETRY_SECONDS:-15}

SECONDS=0
until sums=$(curl -fsSL --max-time 30 "$url"); do
  [ "$SECONDS" -lt "$wait" ] || die "no SHA256SUMS at $url after ${wait}s; nothing published"
  sleep "$retry"
done
for asset in "${ASSETS[@]}"; do
  awk -v a="$asset" '$2 == a || $2 == "*" a { found = 1 } END { exit !found }' <<<"$sums" \
    || die "SHA256SUMS at $url does not list $asset; nothing published"
done

# An absent version is an E404 error or an empty answer, according to the npm version.
if [ "$(npm view "$name@$version" version 2>/dev/null || true)" = "$version" ]; then
  echo "publish-npm: $name@$version is already on npm; nothing to publish"
  exit 0
fi
npm publish ./npm --access public --provenance
