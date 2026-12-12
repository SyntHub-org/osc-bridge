#!/usr/bin/env bash
# Publishes server.json to the MCP registry for a deposited release: scripts/publish-registry.sh v<version>.
# .gitlab-ci.yml runs it on a version tag, after the npm publication. The registry accepts the name
# org.synthub/* from whoever holds the key whose public half is a TXT record of synthub.org, so the job
# reads that key in MCP_PRIVATE_KEY. It publishes once npm serves the version; a version the registry
# already holds is left as it is.
#   MCP_PRIVATE_KEY                      Ed25519 private key, in hexadecimal
#   OSC_BRIDGE_PUBLISH_WAIT_SECONDS      how long to wait for npm to serve the version (900)
#   OSC_BRIDGE_PUBLISH_RETRY_SECONDS     pause between two looks (15)
#   OSC_BRIDGE_REGISTRY_URL              base address of the MCP registry
#   OSC_BRIDGE_MCP_PUBLISHER_BASE        base address of the releases of mcp-publisher
#   OSC_BRIDGE_MCP_PUBLISHER_SHA256      expected SHA-256 of the downloaded archive
set -euo pipefail

PUBLISHER_VERSION=v1.8.26
PUBLISHER_ARCHIVE=mcp-publisher_linux_amd64.tar.gz
PUBLISHER_SHA256=0236fbded8db89b856ac1497158895350e29343e57d6106647ee30cd570af2e6

die() { echo "publish-registry: $*" >&2; exit 1; }

[ $# -eq 1 ] || die "usage: publish-registry.sh v<version>"
tag=$1
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
cd "$root"
name=$(node -p 'require("./server.json").name')
version=$(node -p 'require("./server.json").version')
package=$(node -p 'require("./npm/package.json").name')
[ "$tag" = "v$version" ] || die "tag $tag is not v$version, the version of server.json; nothing published"
[ -n "${MCP_PRIVATE_KEY:-}" ] || die "MCP_PRIVATE_KEY is not set; nothing published"

registry=${OSC_BRIDGE_REGISTRY_URL:-https://registry.modelcontextprotocol.io}
registry=${registry%/}
url="$registry/v0.1/servers/${name//\//%2F}/versions/$version"
status=$(curl -sS --max-time 30 -o /dev/null -w '%{http_code}' "$url") || die "no answer from $url; nothing published"
case $status in
  200) echo "publish-registry: $name $version is already on the registry; nothing to publish"; exit 0 ;;
  404) ;;
  *) die "$url answered $status; nothing published" ;;
esac

# The registry reads the package on npm, which may serve a new version some time after its publication.
wait=${OSC_BRIDGE_PUBLISH_WAIT_SECONDS:-900}
retry=${OSC_BRIDGE_PUBLISH_RETRY_SECONDS:-15}
SECONDS=0
until [ "$(npm view "$package@$version" version 2>/dev/null || true)" = "$version" ]; do
  [ "$SECONDS" -lt "$wait" ] || die "npm does not serve $package@$version after ${wait}s; nothing published"
  sleep "$retry"
done

tool=$(mktemp -d)
trap 'rm -rf "$tool"' EXIT
base=${OSC_BRIDGE_MCP_PUBLISHER_BASE:-https://github.com/modelcontextprotocol/registry/releases/download}
download="${base%/}/$PUBLISHER_VERSION/$PUBLISHER_ARCHIVE"
curl -fsSL --max-time 300 -o "$tool/$PUBLISHER_ARCHIVE" "$download" || die "cannot download $download; nothing published"
echo "${OSC_BRIDGE_MCP_PUBLISHER_SHA256:-$PUBLISHER_SHA256}  $tool/$PUBLISHER_ARCHIVE" | sha256sum -c --status \
  || die "$download does not have the expected SHA-256; nothing published"
tar -xzf "$tool/$PUBLISHER_ARCHIVE" -C "$tool" mcp-publisher

"$tool/mcp-publisher" login dns --domain synthub.org --private-key "$MCP_PRIVATE_KEY" --registry "$registry"
"$tool/mcp-publisher" publish server.json
